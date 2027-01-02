//! Reading a Zarr store: the walk from its root to every group and array in it,
//! and a region read that fetches exactly the chunks it covers (#658).
//!
//! A Zarr store is not a file a reader parses. It is a layout — chunks under
//! keys, and the documents that say what the keys hold — so this is IO, and it
//! sits where the NetCDF readers do: behind
//! [`ArraySource`], reading through the
//! [`ObjectSource`] seam a host fills. A directory, a bucket and a browser's
//! map of fetched objects are the same store to it.
//!
//! # What opening costs
//!
//! One prefetch batch of the root documents, and then one of two walks:
//!
//! * **Consolidated.** v2's `.zmetadata` and v3's `consolidated_metadata` hold
//!   every document in the store, so opening is one read. zarr-python and
//!   xarray write it by default, and walking a store one document at a time is
//!   what it exists to avoid.
//! * **Not consolidated.** The store is listed once, its metadata keys are
//!   prefetched in one batch, and each is read. Listing a remote store is the
//!   expensive step either way, which is why a consolidated store is the one a
//!   host should expect.
//!
//! # What a read costs
//!
//! [`ArraySource::read_region`] resolves the chunks the region covers from the
//! grid, spells their keys from core, prefetches exactly those in one batch,
//! and then reads them. An absent chunk is the fill value, or missing when the
//! array states none of its type or is a v2 `bool` array (below), as a
//! sparse array is a normal one, and a chunk at a ragged edge is stored
//! full-size, so only the part inside the region is copied out.
//!
//! # Where CF comes from
//!
//! Nowhere here: the region read is raw, and
//! [`ArraySource::read_region_physical`] applies core's one CF rule from the
//! array's attributes. Two things xarray does to those attributes are undone
//! on the way in, so that rule sees what xarray means:
//!
//! * **Zarr v2 keeps `_FillValue` as the array's `fill_value`**, not as an
//!   attribute. A v2 array's numeric fill value is presented as a `_FillValue`
//!   attribute when the store states none, which is how xarray reads it — and
//!   is also why v3 is left alone, where `fill_value` is only what an absent
//!   chunk holds and a stored zero that packs to 200 K is data. The store says
//!   which `_FillValue` it presented
//!   ([`ArraySource::presents_attribute`]), so CF placement can leave a
//!   coordinate unmasked by it: zarr-python writes a `fill_value` of 0 by
//!   default, and 0° is a real longitude (#1305). An array that states a
//!   `_FillValue` of its own keeps it, and its `fill_value` is then only
//!   what an absent chunk holds, as netCDF-C reads such a store; where the
//!   two differ xarray masks the `fill_value` instead, and the store lists
//!   a `zarr.attributes.fill-value` finding (#2692). The fill value is the one
//!   an absent chunk reads as, a value of the data type: a `float32`'s is
//!   the nearest `float32` to the number stated (#2620), and one that is no
//!   value of the type, such as 40000 on an `int16`, is no fill value, so an
//!   absent chunk reads as missing and the store lists a finding (#2619).
//!   A v2 `bool` array's fill is not presented (#2699): a flag has two
//!   values, and zarr-python 2 writes a fill of `false` for a `bool` array
//!   by default, so as xarray reads it half of a land/sea mask is missing.
//!   Its stored `false` and `true` always read as 0 and 1. A chunk the
//!   store never wrote reads as missing, by the owner's decision on #2699;
//!   the v2 spec makes `fill_value` the default value for "uninitialized
//!   portions of the array", and zarr-python reads such a chunk as the
//!   fill.
//! * **Zarr v3 float `_FillValue`s are base64.** xarray writes the bytes of a
//!   little-endian float, because JSON has no NaN. They are decoded to the
//!   number, or a `-9999` sentinel would never match a stored `-9999`.
//!
//! # What fails, and how far
//!
//! An array whose codec this crate does not decode is listed like any other,
//! and reading it fails. [`ArraySource::undecodable`] names it, with that
//! failure and the codec, from its metadata (#1136). An array whose document does not parse is left
//! out of the tree and named in [`ArraySource::left_out`] — one bad array is
//! not a reason to refuse the store, which is the failure #550 fixed for HDF5.
//!
//! A dimension is shared by name across its group, so every array on it must
//! give it one length. A one-dimensional array named after its one dimension,
//! a coordinate, gives it its length. With none, the first array to name it
//! does, by path compared byte by byte, of those whose names all fit, as an
//! array whose names do not gives no dimension a length. An array that gives a dimension
//! another length, or one dimension two lengths, is listed all the same, on
//! anonymous `phony_dim_N` axes of its own lengths, all of them, and
//! [`ArraySource::attributes_not_read`] says why: `attribute
//! "_ARRAY_DIMENSIONS" not read: its dimension "x" has 3 values but this axis
//! has 5, so its axes are unnamed.`, or `"dimension_names"` in v3. The
//! NetCDF-4 reader does the same with a dimension scale of another length
//! (#2412, #2459). xarray and netCDF-C refuse such a store whole. Such an
//! array's anonymous axes are numbered after every other array's of its
//! group, as NetCDF-4 numbers such a variable last, so the others keep the
//! `phony_dim_N` they have without it. No anonymous axis takes a name an
//! array of the group gives a dimension.
//!
//! A kerchunk reference is read otherwise (#2694), as the objects it is
//! opened over say: `fieldglass-fetchplan`'s `KerchunkObjects`. Its store is
//! most often a NetCDF-4 file's, and kerchunk states each variable at the
//! extent of its own HDF5 dataset, so a variable written to fewer records
//! than its unlimited dimension has a shorter axis than another on it.
//! netCDF-C gives the dimension the length of the longest, and reads the
//! records past a variable's dataset as its fill. So over a reference, a
//! dimension is as long as its longest axis among the arrays whose names
//! fit, and an array with a shorter axis is read at the
//! dimension's length, missing past its own shape, with a
//! `zarr.dimension.length` finding. Its
//! [`chunk_grid`](fieldglass_core::array::ArrayDescription::chunk_grid) is
//! still its own, the chunks it stores, and [`ZarrStore::chunk_keys`] and the
//! other plans take a region of the longer shape and name only those chunks.
//! A coordinate is read so too, as netCDF-C reads a coordinate written to
//! fewer records than its unlimited dimension, so a dimension takes its
//! longest axis whether it has a coordinate or not (#2746). Only one
//! dimension named for two axes of different lengths is a clash there.
//!
//! kerchunk names an axis of an HDF5 dataset with no dimension scale after
//! its position, `phony_dim_0` for the first, and keeps nothing that says
//! the axis has no scale. So over a reference, axis `N` named
//! `phony_dim_N` is read as unnamed, and named by extent as the other
//! anonymous axes are, as a direct read of the file names it in the root
//! group: two such axes share a dimension only when they have one length
//! (#2746). A file may name a real dimension so, as netCDF-C, nccopy and
//! xarray do when they convert such a file. Its group proves the name real
//! when an array of it states the name on another axis than `N`, which
//! kerchunk never writes, and an axis `N` of any length then keeps it. An
//! array named after the dimension, as a dimension scale is, proves it at
//! its own length only, unless its chunk is longer than it, which libhdf5
//! allows only on an unlimited dimension.
//!
//! kerchunk names an axis with a dimension scale after the scale's HDF5
//! path, so over a reference a name with a `/` is that path, `g/y` the
//! dimension `y` of the group `g`, and a name alone is the dimension of the
//! nearest group that declares it, the array's own first, as netCDF-4
//! scopes a dimension (#2751). An array of `g` on the root's `t` is on the
//! root's dimension, which takes its longest axis wherever it is.
//!
//! kerchunk names every axis of a dimension scale after the scale's own
//! path, so a NetCDF-4 coordinate `lat(lat, lon)` states `["lat", "lat"]`
//! (#2802). Over a reference, an array whose every axis states its own
//! path keeps the name on its first axis, and each later axis is put on
//! the one dimension of its group of that length that its other axes are
//! not on. With none, or more than one, an axis of the first axis's length
//! keeps the name, and another is named by extent. Each axis has a
//! `zarr.reference.scale-axis` finding, as a real `t(t, t)` reads the same
//! in the reference, except one that keeps the name where no dimension
//! has its length.
//!
//! The tree is at most 128 groups deep, a reader limit, as Zarr sets none
//! (#2473). Each walk of it, here and in a host, goes one call deeper per
//! level, so one key nested thousands of segments deep would overflow the
//! stack, which aborts the host rather than failing the open. A node whose
//! path, without empty segments, has more than 128 is not in the tree: an
//! array that deep is left out and named in [`ArraySource::left_out`], as
//! [`LeftOutCause::Unsupported`], and a group is ignored, with a
//! `fieldglass.zarr.depth-limit` finding for each of its documents. A walk
//! of a store with no consolidated metadata lists nothing below such a
//! group, whose finding says so, as every node there would be deeper
//! still (#2479).
//!
//! A node whose attributes are not a JSON object is listed without them, and
//! [`ArraySource::attributes_not_read`] and
//! [`ArraySource::global_attributes_not_read`] say so (#1970). A key with a
//! leading `/` or an empty segment names its node without them, and the
//! node's chunks are read from the prefix its documents are stored under,
//! whether the store was walked or its `.zmetadata` lists it (#2402). A v3
//! consolidated path is a node's path, so its chunks are where the path puts
//! them.
//!
//! # Which of the keys that name one node is read
//!
//! `t/`, `/t/` and `t//` all name `t`. One of them is read. The others are
//! ignored whole: none of their documents or chunks is read. Only the keys
//! and which documents a directory holds decide it, never what a document
//! says, so a `t/.zarray` that is not JSON leaves `t` out even beside a good
//! `/t/.zarray`.
//!
//! 1. A directory holding a node's document (`.zarray`, `.zgroup` or
//!    `zarr.json`, JSON or not) beats one holding only a `.zattrs`.
//! 2. Then a plain prefix, with no empty segment, beats a renamed one.
//! 3. Then the first wins. In a walked v3 store that is the first the walk
//!    meets, level by level, so `/t/` before `//t/`. In a v2 store, walked or
//!    consolidated, it is the first stored directory name, without its last
//!    `/`, compared byte by byte, so `//t/` before `/t/`.
//!
//! In v3 `consolidated_metadata` every entry is a node's document, so the
//! first step does not arise. A path written `v` beats `/v`, as `v` is what
//! zarr-python writes there; `/v`, the spec's spelling, is read without a
//! repair when no `v` is listed. Only that one leading `/` is the spec's, so
//! either beats a path that needs a repair (`/a/b` before `a//b`, `/v` before
//! `//v`). Of two paths that need one, the first compared byte by byte is
//! read, in whatever order the metadata holds them.
//!
//! Each ignored document is a `zarr.key.path` finding with the action
//! `ignored`. Its object is the store key, or in v3 consolidated metadata the
//! path as written. A renamed directory that is read has a `repaired` finding
//! for each document, except for the one leading `/` of a v3 consolidated
//! path. Past [`FINDINGS_PER_RULE`](fieldglass_core::FINDINGS_PER_RULE),
//! findings are counted and not listed.
//!
//! In a walked store, two kinds of key are outside this rule. The walk never
//! lists inside an array's directory (in v2, one holding a `.zarray`, JSON or
//! not) or one whose v3 `zarr.json` is not JSON, so a `t//.zarray` under the
//! array `t/` is not read and has no finding. A renamed directory whose name is
//! below such a node, `/t/u/` beside the array `t/`, is ignored with its own
//! `zarr.key.path` finding (#2415).
//!
//! Consolidated metadata lists every node, so nothing in it is out of sight
//! the way a directory inside an array is. An array has no children there
//! either: a node it lists whose name is below an array's, such as `t/u`
//! or `/t/u` beside the array `t`, or that sits below a root array, is
//! ignored with a `zarr.key.path` finding (#2469).

#[cfg(feature = "codecs")]
use fieldglass_core::error::counted;
use fieldglass_core::quoted;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ops::Range;

use fieldglass_core::FieldglassError;
use fieldglass_core::array::{
    ArrayDescription, ArraySource, Attribute, AttributeValue, Dimension, ElementType, Group,
    LeftOut, LeftOutCause, PhonyDimensions, UnreadAttributeNames, without_non_coord_prefix,
};
use fieldglass_core::bytes::ObjectSource;
use serde_json::{Map, Value};

use crate::dtype::{DType, ScalarKind};
use crate::metadata::{
    ArrayMetadata, check_edition, describes_an_array, stated_edition, stated_version, untyped_array,
};
use crate::rules::{
    ATTRIBUTES, CONSOLIDATED_FORMAT, DEPTH_LIMIT, DocKey, EDITION_LIMIT, Found, KEY_PATH,
    MAX_NODE_DEPTH, NON_FINITE_JSON, V2_CONSOLIDATED, V3_ROOT, ZARR_FORMAT,
};
use fieldglass_core::ReaderAction;

/// The most elements one region read — or one chunk it decodes — will hold.
///
/// An alias of [`fieldglass_core::MAX_FIELD_POINTS`], which is where the number
/// and the reasoning live: an array's shape and chunk shape are numbers out of a
/// document somebody else wrote, so they are allocation instructions an attacker
/// controls, and one field of them is what a reader materializes. The name stays
/// because it is public API. `u64` because the products compared against it are.
pub const MAX_REGION_ELEMENTS: u64 = fieldglass_core::MAX_FIELD_POINTS as u64;

/// The documents a store's root may hold, prefetched as one batch before the
/// first is read, so finding out which edition and layout a store has costs one
/// round trip rather than one per guess.
const ROOT_KEYS: [&str; 5] = ["zarr.json", ".zmetadata", ".zgroup", ".zarray", ".zattrs"];

/// The v2 metadata documents one directory may hold, in the order
/// [`v2_gather`] wants them.
const V2_DOCS: [&str; 3] = [".zgroup", ".zarray", ".zattrs"];

/// How many directories an unconsolidated walk will list before giving up.
///
/// The walk descends into a directory only when it is not an array, nor a
/// group past the depth limit ([`walk_stops_at`]), so a well-formed store
/// costs one listing per *group* — a handful. A store whose
/// arrays are missing their `.zarray`, or that nests groups without end, would
/// otherwise cost one listing per directory it holds, and a listing is a
/// request. The number is a store's groups, not its arrays or its chunks, and
/// a hierarchy anywhere near it should be carrying consolidated metadata.
const MAX_LISTED_DIRECTORIES: usize = 4096;

/// A Zarr store, opened.
///
/// Holds the [`ObjectSource`] it reads from, the tree it found, and for each
/// readable array the metadata a region read needs. Read it through
/// [`ArraySource`], which is how a caller that also reads NetCDF holds either.
///
/// ```
/// use fieldglass_core::bytes::MemoryObjects;
/// use fieldglass_zarr::{ArraySource, ZarrStore};
///
/// let store = MemoryObjects::from_iter([
///     (".zgroup", br#"{"zarr_format": 2}"#.to_vec()),
///     ("t/.zarray", br#"{"zarr_format": 2, "shape": [2, 2], "chunks": [2, 2],
///         "dtype": "<i2", "fill_value": 0, "compressor": null,
///         "filters": null, "order": "C"}"#.to_vec()),
///     ("t/0.0", [1i16, 2, 3, 4].iter().flat_map(|v| v.to_le_bytes()).collect()),
/// ]);
/// let zarr = ZarrStore::open(&store)?;
/// assert_eq!(zarr.group().arrays_qualified()[0].0, "t");
/// assert_eq!(
///     zarr.read_region("t", &[0..2, 1..2])?,
///     vec![Some(2.0), Some(4.0)]
/// );
/// # Ok::<(), fieldglass_zarr::FieldglassError>(())
/// ```
#[derive(Debug)]
pub struct ZarrStore<O> {
    objects: O,
    root: Group,
    arrays: BTreeMap<String, StoredArray>,
    problems: Vec<LeftOut>,
    /// What the walk repaired or could not read in documents of arrays and
    /// groups it still lists, and the decoder for kerchunk's `grib` codec.
    /// Boxed and absent for a store with nothing to say and no such codec,
    /// which is nearly every one, so an open store's size is measured to the
    /// byte (#743) and pays one word.
    notes: Option<Box<Notes>>,
    /// [`ArraySource::undecodable`], found on its first call and kept: the
    /// arrays and their metadata do not change under an open store, and a
    /// session asks on every listing and placement (#1136).
    undecodable: std::sync::OnceLock<Vec<LeftOut>>,
    /// [`ArraySource::array`] over `root`, which a listing asks of every
    /// array many times (#2495).
    index: fieldglass_core::ArrayIndex,
}

/// What a store holds to decode kerchunk's `grib` codec with.
#[cfg(feature = "codecs")]
type Grib = Option<std::sync::Arc<dyn crate::GribDecode>>;
/// Without `codecs` no chunk is decoded, so there is nothing to hold: the
/// type is always `None`.
#[cfg(not(feature = "codecs"))]
type Grib = Option<std::convert::Infallible>;

/// A region as an array's own shape holds it ([`ZarrStore::held`]): the
/// caller's, or a copy cut to the array's own shape.
type HeldRegion<'r> = std::borrow::Cow<'r, [Range<u64>]>;

/// The decoder a read borrows from the store.
#[cfg(feature = "codecs")]
type GribRef<'a> = Option<&'a dyn crate::GribDecode>;
/// Without `codecs`, never one.
#[cfg(not(feature = "codecs"))]
type GribRef<'a> = Option<&'a std::convert::Infallible>;

/// What the walk found wrong in documents it still opened, rather than an
/// array it left out (#1970), and the store's rarest setting.
#[derive(Debug, Default)]
struct Notes {
    /// What decodes a chunk of kerchunk's `grib` codec (#2065), when the
    /// caller gave one (`ZarrStore::with_grib_decoder`) and an array uses the
    /// codec. Here rather than on the store, which would grow every open
    /// store by two words for a codec nearly none of them use.
    grib: Grib,
    /// Why an array's attributes, or its list of dimension names, were not
    /// read, by the name [`Group::arrays_qualified`] gives it, and whether
    /// its attributes were.
    unread: BTreeMap<String, (String, bool)>,
    /// The same for the root group, which is what
    /// [`ArraySource::global_attributes_not_read`] is about.
    global: Option<String>,
    /// What the walk repaired or read past, each with its rule (#2338),
    /// which [`ArraySource::findings`] returns.
    found: Found,
    /// The shape an array is read at when it is not its own: each axis as
    /// long as its dimension, which another array of its group gives a
    /// longer length (#2694). Past its own shape it reads as a chunk the
    /// store never wrote.
    presented: BTreeMap<String, Box<[u64]>>,
    /// The integers a 64-bit integer array's sentinels and `fill_value`
    /// state more exactly than the `f64` the description holds them as, by
    /// the array's name (#2772). Only an array with one past 2^53 that no
    /// `f64` is has an entry.
    exact: BTreeMap<String, ExactStated>,
}

/// What a 64-bit integer array states more exactly than its description
/// holds it (#2772): a JSON integer such as 9223372036854775807, which the
/// description's `f64` holds as 2^63, the value of 9223372036854775806
/// too. Only an integer no `f64` is, past 2^53, is kept; any other is the
/// `f64` it is held as.
#[derive(Debug, Default)]
struct ExactStated {
    /// The `fill_value`, when it is such an integer.
    fill_value: Option<i128>,
    /// Each `_FillValue` or `missing_value` entry that is such an integer,
    /// by its attribute's name and its position in it, the presented
    /// `_FillValue` of a v2 array among them. Sorted by name and position,
    /// each once, so [`Self::entry`] is a search: it is asked of every entry
    /// of an attribute that may hold a million (#2789).
    entries: Vec<(&'static str, usize, i128)>,
}

impl ExactStated {
    /// What `document`, whose attributes are `attributes`, states more
    /// exactly than an `f64` of an array of the 64-bit integer type its
    /// `meta` gives, when there is anything, and `presented_fill` when its
    /// `fill_value` is presented as its `_FillValue`. `None` for any other
    /// type.
    fn of(
        document: &Value,
        attributes: &Map<String, Value>,
        meta: &ArrayMetadata,
        presented_fill: bool,
    ) -> Option<Self> {
        let dtype = meta.dtype();
        if dtype.size != 8 || !matches!(dtype.kind, ScalarKind::Int | ScalarKind::Uint) {
            return None;
        }
        // An integer no `f64` is, whose nearest `f64` is another number.
        let inexact = |w: i128| (w as f64) as i128 != w;
        let fill_value =
            crate::metadata::exact_integer_fill(document, dtype).filter(|&w| inexact(w));
        let mut entries = Vec::new();
        for name in ["_FillValue", "missing_value"] {
            // As the description reads them: a number, or a list of
            // numbers only (`attributes_of`), a bare NaN or infinity among
            // them (#2800), which is no integer.
            let items = match attributes.get(name) {
                Some(number @ Value::Number(_)) => std::slice::from_ref(number),
                Some(Value::Array(items))
                    if items
                        .iter()
                        .all(|v| v.is_number() || crate::json::non_finite(v).is_some()) =>
                {
                    items
                }
                _ => &[],
            };
            for (at, item) in items.iter().enumerate() {
                let whole = item
                    .as_i64()
                    .map(i128::from)
                    .or_else(|| item.as_u64().map(i128::from));
                if let Some(whole) = whole.filter(|&w| inexact(w)) {
                    entries.push((name, at, whole));
                }
            }
        }
        if presented_fill && let Some(whole) = fill_value {
            entries.push(("_FillValue", 0, whole));
        }
        // The presented `_FillValue` stands for an attribute the array does
        // not state, so no two entries share a place.
        entries.sort_unstable_by_key(|&(name, at, _)| (name, at));
        (fill_value.is_some() || !entries.is_empty()).then_some(Self {
            fill_value,
            entries,
        })
    }

    /// The integer entry `at` of the attribute `name` states, when it is one
    /// no `f64` is.
    fn entry(&self, name: &str, at: usize) -> Option<i128> {
        self.entries
            .binary_search_by(|&(n, i, _)| (n, i).cmp(&(name, at)))
            .ok()
            .map(|found| self.entries[found].2)
    }
}

#[cfg(feature = "codecs")]
mod sharded;
#[cfg(feature = "codecs")]
pub use sharded::{InnerChunkRange, ShardIndexRange};

/// What a region read needs of one array, beyond its description.
// Without `codecs` there is no region read to need it, but the walk still
// builds it, so a build with the feature and one without list the same arrays.
#[cfg_attr(not(feature = "codecs"), allow(dead_code))]
#[derive(Debug)]
struct StoredArray {
    /// The key prefix its chunks sit under: `temp/`, or empty for an array at
    /// the store root. A boxed `str`, not a `String`, so the flag below fits
    /// in the word a `String`'s capacity took: the map holds one of these per
    /// array, and a store's open cost is measured to the byte (#743).
    prefix: Box<str>,
    meta: ArrayMetadata,
    /// Whether its `_FillValue` attribute is the v2 `fill_value`, presented
    /// because the array states none (see [`ArraySource::presents_attribute`]).
    presented_fill: bool,
    /// Whether its metadata was read from the store's consolidated
    /// metadata, which a [`LeftOutCause::UnreadableDocument`] then names
    /// ([`array_document`], #2469, #2511). A flag, so it fits beside the one
    /// above.
    consolidated: bool,
}

/// The document an array of `edition` was read from, for a
/// [`LeftOutCause::UnreadableDocument`] (#2389, #2469): a v2 array's own
/// `.zarray`, or the `.zmetadata` that holds it when it was read from the
/// store's `consolidated` metadata, and a v3 array's own `zarr.json`, or
/// `consolidated_metadata` when it was read from the root `zarr.json`'s
/// (#2511). A host can tell the two v3 cases apart so, where the root's
/// file name alone would name both.
fn array_document(edition: u8, consolidated: bool) -> &'static str {
    match (edition, consolidated) {
        (3, true) => "consolidated_metadata",
        (3, false) => "zarr.json",
        (_, true) => ".zmetadata",
        _ => ".zarray",
    }
}

/// One node of the hierarchy as its documents state it, before the tree is
/// built from them.
#[derive(Debug)]
enum Node {
    Group {
        attributes: Map<String, Value>,
        /// Why `attributes` is empty when the document held something that
        /// is not an attributes object.
        unread: Option<String>,
        /// Why the node is also listed as an array left out: a v3 document
        /// with an unknown `node_type` that holds an array's keys, read as a
        /// group so the arrays under it are listed (#2338).
        array_like: Option<String>,
    },
    Array {
        document: Value,
        attributes: Map<String, Value>,
        unread: Option<String>,
        edition: u8,
    },
    /// A node whose `.zarray` or `zarr.json` is not JSON, left out with
    /// `reason` (#2415). Nothing under it is read: a `.zarray` names an
    /// array, and a `zarr.json` that cannot be read may be one. `document`
    /// is the file's name, which the code names (#2389).
    Unreadable {
        reason: String,
        document: &'static str,
    },
}

/// A metadata document the store holds, parsed, or why it is not JSON.
type Doc = Result<Value, String>;

/// `bytes`, the document stored under `key`, read as JSON, or why they are
/// not: serde's words, which both readers give for the same bytes. An
/// array document's `fill_value` the parser's double is not is kept as
/// written (#2693).
fn parse_doc(key: &str, bytes: &[u8]) -> Doc {
    crate::json::document(bytes, crate::json::Holds::of(key)).map_err(|e| e.to_string())
}

/// Not advertised API: shared with fieldglass-fetchplan, so its walk reads a
/// document as a store's walk does.
///
/// `bytes`, the Zarr metadata document stored under `key`, read as JSON, or
/// why they are not, in the words a store's walk gives. The `fill_value` of
/// an array document the key names (a `.zarray`, a `zarr.json` and its
/// consolidated entries, a `.zmetadata`'s `.zarray` entries) that the
/// parser's double is not, such as 1e-400, is kept as written, for the
/// array's metadata to read it so (#2693).
#[doc(hidden)]
pub fn read_document(key: &str, bytes: &[u8]) -> Result<Value, String> {
    parse_doc(key, bytes)
}

/// What [`open_named`](ZarrStore::open_named) read before building the tree.
struct Walked {
    nodes: BTreeMap<String, Node>,
    /// The key prefix a node's documents and chunks sit under, for a node
    /// whose name is not that prefix: one found under `/t/` or `a//` is
    /// named `t` or `a` (#2402). Empty for nearly every store.
    prefixes: BTreeMap<String, String>,
    found: Found,
    /// Whether the nodes below the root were read from the store's
    /// consolidated metadata, a `.zmetadata` or a v3 root's
    /// `consolidated_metadata`, rather than from documents of their own.
    consolidated: bool,
}

impl<O: ObjectSource> ZarrStore<O> {
    /// Walk the store `objects` holds, either edition, consolidated or not.
    ///
    /// # Errors
    ///
    /// A root that holds none of `zarr.json`, `.zmetadata`, `.zgroup` or
    /// `.zarray`, a root document that is not JSON, or a failure of the
    /// source. A root document is one the walk reads at the store's root: a
    /// `zarr.json`, a `.zmetadata`, and in a v2 store with no `.zmetadata`
    /// its `.zgroup`, `.zarray` and `.zattrs`. A `.zmetadata` whose
    /// `zarr_consolidated_format` is not 1 is refused as
    /// [`FieldglassError::Parse`] when no version defines it (0, or not a
    /// whole number) and [`FieldglassError::UnsupportedSection`] when it may
    /// be a newer one.
    ///
    /// What is not an error: a malformed *array* is left out and named in
    /// [`ArraySource::left_out`]. So is a node below the root whose `.zarray`
    /// or `zarr.json` is not JSON, as [`LeftOutCause::UnreadableDocument`]
    /// naming the file, with the reason, and nothing under it is read (#2415).
    /// So is an array whose path has more than 128 segments, as
    /// [`LeftOutCause::Unsupported`], and a group that deep is not read,
    /// which [`ArraySource::findings`] says (#2473). A walk lists nothing
    /// below such a group (#2479). One whose
    /// `.zgroup` or `.zattrs` is not JSON is listed without its attributes,
    /// and [`ArraySource::findings`] says so. A walked directory whose name
    /// has an empty segment is read under the name without it, and is not
    /// read at all when that name is below an array, such as `/t/u/` beside
    /// the array `t/`; each is a finding too. Consolidated metadata is read
    /// by the same rule, since an array has no children: a node it lists
    /// below an array, or below a root array, is not read, with a finding
    /// (#2469). A group, the root's included, whose
    /// `.zgroup` or `zarr.json` states a `zarr_format` this crate does not
    /// read for it is listed without its attributes, and the arrays under it
    /// are read, since each states its own (#2338). A v3 root read so also
    /// has its `consolidated_metadata` left unread, and the store is walked.
    /// A `.zarray`, `.zgroup` or `zarr.json` that states no `zarr_format` is
    /// read as the edition its file name fixes, and a `.zmetadata` that
    /// states no `zarr_consolidated_format` as 1. Each of these is listed in
    /// [`ArraySource::findings`].
    pub fn open(objects: O) -> Result<Self, FieldglassError> {
        Self::open_named(objects, "")
    }

    /// [`Self::open`], naming an array that sits at the store's root.
    ///
    /// Such an array has no name inside the store, so it is listed under the
    /// empty string, which a picker cannot show and an error message cannot
    /// quote. A host that knows what the store is called, such as the folder it
    /// was opened from, passes that as `root_name` and the array takes it
    /// (#1468). Reads, listings and [`ArraySource::left_out`] all use the one name. An
    /// empty `root_name`, and a store whose root is a group, is as `open`.
    ///
    /// # Errors
    ///
    /// As [`Self::open`].
    pub fn open_named(objects: O, root_name: &str) -> Result<Self, FieldglassError> {
        objects.prefetch(&ROOT_KEYS)?;
        let walked = if let Some(root) = document(&objects, "zarr.json")? {
            v3_nodes(&objects, root)?
        } else if let Some(consolidated) = document(&objects, ".zmetadata")? {
            v2_consolidated_nodes(consolidated)?
        } else if objects.get(".zgroup")?.is_some() || objects.get(".zarray")?.is_some() {
            v2_listed_nodes(&objects)?
        } else {
            return Err(FieldglassError::WrongLayout(
                "this store holds no zarr.json, .zmetadata, .zgroup or .zarray at its root, \
                 so it is not a Zarr store"
                    .to_string(),
            ));
        };
        let ranged = std::cell::OnceCell::new();
        let in_part = |prefix: &str, first: Option<&str>| {
            reads_part_of_a_file(&objects, prefix, first, &ranged)
        };
        let (root, arrays, problems, notes) =
            build(walked, root_name, objects.is_kerchunk_reference(), &in_part);
        Ok(Self {
            objects,
            root,
            arrays,
            problems,
            notes,
            undecodable: std::sync::OnceLock::new(),
            index: fieldglass_core::ArrayIndex::new(),
        })
    }

    /// This store, reading the chunks of kerchunk's `grib` codec through
    /// `decoder` (#2065).
    ///
    /// Such a chunk is a whole GRIB message, which this crate does not
    /// decode. Without a decoder an array that uses the codec stays listed,
    /// and [`ArraySource::undecodable`] names it with
    /// [`LeftOutCause::UnsupportedCodec`] `grib`. The `fieldglass` umbrella's
    /// `Session::open_store` gives one when it is built with a GRIB reader.
    ///
    /// A store none of whose arrays names the codec keeps nothing; ask
    /// [`needs_grib_decoder`](Self::needs_grib_decoder) first to skip
    /// building one for it.
    #[cfg(feature = "codecs")]
    #[must_use]
    pub fn with_grib_decoder(mut self, decoder: std::sync::Arc<dyn crate::GribDecode>) -> Self {
        if self.needs_grib_decoder() {
            self.notes.get_or_insert_with(Box::default).grib = Some(decoder);
            // Asked before the decoder was given, the answer would be stale.
            self.undecodable = std::sync::OnceLock::new();
        }
        self
    }

    /// Whether any array of this store names kerchunk's `grib` codec, so
    /// its chunks need a [`GribDecode`](crate::GribDecode) to be read
    /// (#2065). Read from the metadata alone: nothing is built or allocated.
    #[cfg(feature = "codecs")]
    #[must_use]
    pub fn needs_grib_decoder(&self) -> bool {
        self.arrays
            .values()
            .any(|stored| crate::grib::names_grib(stored.meta.codecs()))
    }

    /// The decoder for kerchunk's `grib` codec, if the store holds one.
    fn grib(&self) -> GribRef<'_> {
        let held = self.notes.as_ref().and_then(|notes| notes.grib.as_ref());
        #[cfg(feature = "codecs")]
        let held = held.map(|decoder| &**decoder);
        held
    }

    /// The source the store reads from.
    pub fn objects(&self) -> &O {
        &self.objects
    }

    /// The objects a region read of `array` fetches: each chunk's index on the
    /// chunk grid and the key it is stored under, from the store's root, in
    /// row-major order (#1083).
    ///
    /// The same keys [`ArraySource::read_region`] asks the source for, spelled
    /// by the same code, so a host that fetches exactly these and nothing else
    /// holds every object the read will want. A chunk the store never wrote is
    /// still listed: only fetching it can tell that it is absent, and an absent
    /// chunk is the fill value, not an error. For a sharded array the objects
    /// are its shards.
    ///
    /// Metadata only, so it answers without the `codecs` feature.
    ///
    /// # Errors
    ///
    /// An array this store does not hold
    /// ([`FieldglassError::NoSuchArray`], or
    /// [`LeftOut::refusal`](fieldglass_core::array::LeftOut::refusal) for one
    /// it left out), a region with a range that starts after it ends, on any
    /// axis ([`FieldglassError::InvalidRequest`], #2748), a region of the
    /// wrong rank or past the array's shape, and a region touching more
    /// chunks than one plan may hold. A range that starts where it ends is
    /// empty, and so is the list.
    pub fn chunk_keys(
        &self,
        array: &str,
        region: &[Range<u64>],
    ) -> Result<Vec<(Vec<u64>, String)>, FieldglassError> {
        let (stored, region) = self.held(array, region)?;
        let covering = stored.meta.grid().chunks_covering(&region)?;
        let keys = keys_of(stored, &covering)?;
        Ok(covering.into_iter().zip(keys).collect())
    }

    /// The [`UNSIGNED_SENTINEL`](fieldglass_core::array::UNSIGNED_SENTINEL)
    /// findings of the arrays' stated attributes, which
    /// [`ArraySource::findings`] lists before the
    /// [`out_of_type_findings`](Self::out_of_type_findings) (#2718): each
    /// `_FillValue` or `missing_value` entry of an `_Unsigned` array that
    /// core's rule reads as the stored value it stands for. Built from the
    /// listing, so it reads nothing.
    fn unsigned_sentinel_findings(&self) -> Vec<fieldglass_core::Finding> {
        use fieldglass_core::array::CfUnpacking;
        let mut each = Vec::new();
        for (name, stored) in &self.arrays {
            let Some(array) = ArraySource::array(self, name) else {
                continue;
            };
            let type_name = stored.meta.dtype().v3_name();
            // A presented `fill_value` is never one: it is presented only
            // when it is a value of the data type (#2619).
            for entry in CfUnpacking::unsigned_sentinels(&array.element_type, &array.attributes) {
                each.push((name.as_str(), type_name, entry));
            }
        }
        fieldglass_core::listed(
            &each,
            |_| {
                (
                    &fieldglass_core::array::UNSIGNED_SENTINEL,
                    ReaderAction::Repaired,
                )
            },
            |(name, type_name, entry)| entry.finding(name, type_name),
        )
    }

    /// The shape `array` is read at, when it is not its own (#2694).
    fn presented(&self, array: &str) -> Option<&[u64]> {
        self.notes
            .as_ref()?
            .presented
            .get(array)
            .map(|shape| &**shape)
    }

    /// The array a read or a plan asks for, and the part of `region` its
    /// own shape holds: all of it, unless the array is read at a longer
    /// shape than its own ([`presented`](Self::presented)). Then `region`
    /// is checked against that shape, as the chunk grid checks it against
    /// the array's own (axis by axis, up to the first empty one), and cut
    /// to the array's own, which may leave it empty. An empty axis stays
    /// empty when cut, so the grid then plans nothing, as for any array.
    ///
    /// Every read and plan of a region comes through here, so this is where
    /// a range that starts after it ends, on any axis, is refused as the
    /// caller's request (#2748), before the rank or the bounds are looked at.
    fn held<'r>(
        &self,
        array: &str,
        region: &'r [Range<u64>],
    ) -> Result<(&StoredArray, HeldRegion<'r>), FieldglassError> {
        use fieldglass_core::array::ArrayError;
        let stored = self.stored(array)?;
        fieldglass_core::array::check_region_runs_forward(region)?;
        let Some(presented) = self.presented(array) else {
            return Ok((stored, std::borrow::Cow::Borrowed(region)));
        };
        if region.len() != presented.len() {
            return Err(ArrayError::WrongRank {
                expected: presented.len(),
                found: region.len(),
            }
            .into());
        }
        // In axis order, and no further than the first empty axis, which
        // makes the region empty: as the chunk grid checks a region against
        // the array's own shape, so an array read longer answers as any
        // other does.
        for (axis, (range, &extent)) in region.iter().zip(presented).enumerate() {
            if range.end > extent {
                return Err(ArrayError::PointOutOfRange {
                    axis,
                    index: range.end,
                    extent,
                }
                .into());
            }
            if range.start >= range.end {
                break;
            }
        }
        let own = stored.meta.grid().shape();
        let held = region
            .iter()
            .zip(own)
            .map(|(r, &n)| r.start.min(n)..r.end.min(n))
            .collect();
        Ok((stored, std::borrow::Cow::Owned(held)))
    }

    /// The [`VALUE_OF_TYPE`](fieldglass_core::array::VALUE_OF_TYPE) and
    /// [`PACKING_TYPE`](fieldglass_core::array::PACKING_TYPE)
    /// findings of the arrays' stated attributes, which
    /// [`ArraySource::findings`] lists last (#2570). Built from the listing,
    /// so it reads nothing.
    fn out_of_type_findings(&self) -> Vec<fieldglass_core::Finding> {
        use fieldglass_core::array::{CfUnpacking, OutOfTypeEntry, TextStatedEntry};
        /// One array's entry, of either kind, so the two are capped as one
        /// rule's.
        enum Entry {
            Text(TextStatedEntry),
            Value(OutOfTypeEntry),
        }
        let mut each = Vec::new();
        for (name, stored) in &self.arrays {
            let Some(array) = ArraySource::array(self, name) else {
                continue;
            };
            let type_name = stored.meta.dtype().v3_name();
            // A text first: the numbers it is read as are then checked
            // (#2719).
            let text = CfUnpacking::stated_as_text(&array.element_type, &array.attributes);
            let value = CfUnpacking::out_of_type(&array.element_type, &array.attributes);
            // Then a 64-bit integer's sentinel whose JSON integer is past
            // its type, though the `f64` it is held as is not (#2772).
            let past = self
                .exact_sentinels(name)
                .map(|(sentinels, _)| sentinels.out_of_type().to_vec())
                .unwrap_or_default();
            let entries = text
                .into_iter()
                .map(Entry::Text)
                .chain(value.into_iter().chain(past).map(Entry::Value));
            for entry in entries {
                // The presented `fill_value` is no attribute the array
                // states.
                if let Entry::Value(entry) = &entry
                    && stored.presented_fill
                    && entry.attribute() == "_FillValue"
                {
                    continue;
                }
                each.push((name.as_str(), type_name, entry));
            }
        }
        fieldglass_core::listed(
            &each,
            |(_, _, entry)| match entry {
                Entry::Text(entry) => (entry.rule(), ReaderAction::Ignored),
                Entry::Value(_) => (
                    &fieldglass_core::array::VALUE_OF_TYPE,
                    ReaderAction::Ignored,
                ),
            },
            |(name, type_name, entry)| match entry {
                Entry::Text(entry) => entry.finding(name, type_name, None),
                Entry::Value(entry) => entry.finding(name, type_name, None),
            },
        )
    }

    /// The array a read or a plan asks for, or why the store holds no readable
    /// one by that name.
    fn stored(&self, array: &str) -> Result<&StoredArray, FieldglassError> {
        self.arrays.get(array).ok_or_else(|| {
            // An array the store left out is refused for its cause, as every
            // container refuses one (`LeftOut::refusal`); a name it holds
            // nothing under is the caller's request (#2697).
            match self.problems.iter().find(|l| l.name == array) {
                Some(left_out) => left_out.refusal(),
                None => FieldglassError::no_such_array(array),
            }
        })
    }
}

/// Not advertised API: shared with fieldglass-fetchplan.
///
/// What a walk says of the node in the directory under `prefix` (`a/b/`, or
/// `""` at the root), read as edition `zarr_format` (2 or 3), from the
/// documents `document` returns by store key: the directory's `zarr.json`,
/// or its `.zgroup`, `.zarray` and `.zattrs`, each `Err` with serde's words
/// when it is held but is not JSON. A directory whose prefix has an empty
/// segment, such as `/t/` or `a//`, is renamed as a walk renames it
/// (`zarr.key.path`), and one a walk does not read ([`Passed`]) is listed as
/// a walk lists it: each document a finding, and nothing else said.
#[doc(hidden)]
pub fn node_findings(
    prefix: &str,
    zarr_format: u8,
    passed: Passed<'_>,
    document: impl Fn(&str) -> Option<Result<Value, String>>,
) -> Vec<fieldglass_core::Finding> {
    node_findings_past(
        prefix,
        zarr_format,
        passed,
        document,
        &[],
        false,
        HeldIn::Store,
    )
    .0
}

/// Not advertised API: shared with fieldglass-fetchplan.
///
/// [`node_findings`], for a caller that keeps at most
/// [`FINDINGS_PER_RULE`](fieldglass_core::FINDINGS_PER_RULE) of a rule
/// across many nodes and already holds that many of each rule in `full`:
/// the findings of those are counted rather than listed, most of them
/// without being built, and how many of each such rule is returned beside
/// the findings (#2419). The rest are as [`node_findings`] lists them, but
/// for a group past the depth limit in a store that is `walked`, not read
/// from consolidated metadata: a walk lists nothing below it, and its
/// finding says so (#2479).
///
/// `held` says where the node's documents were read from. From a v3
/// root's `consolidated_metadata`, the node's findings name the root's
/// `zarr.json` as their object, and the entry in their message (#2511);
/// from a v2 `.zmetadata`, they name the `.zmetadata`, and the entry's
/// store key in their message (#2577); as a walk names them.
#[doc(hidden)]
pub fn node_findings_past(
    prefix: &str,
    zarr_format: u8,
    passed: Passed<'_>,
    document: impl Fn(&str) -> Option<Result<Value, String>>,
    full: &[&'static fieldglass_core::Rule],
    walked: bool,
    held: HeldIn<'_>,
) -> (
    Vec<fieldglass_core::Finding>,
    Vec<(&'static fieldglass_core::Rule, u64)>,
) {
    let mut found = Found::past(full);
    let key = |file: &str| format!("{prefix}{file}");
    let named = |file: &str| held.key(prefix, file);
    let files: &[&str] = match zarr_format {
        2 => &V2_DOCS,
        3 => &["zarr.json"],
        _ => return (Vec::new(), Vec::new()),
    };
    let mut documents = [None, None, None];
    for (slot, file) in documents.iter_mut().zip(files) {
        *slot = document(&key(file));
    }
    let present = || {
        files
            .iter()
            .zip(&documents)
            .filter_map(|(f, h)| h.as_ref().map(|_| *f))
    };
    // A group past the depth limit is ignored whole, as the walk ignores it.
    let group = match zarr_format {
        2 => documents[1].is_none(),
        _ => matches!(&documents[0], Some(Ok(document)) if !is_v3_array(document)),
    };
    let name = node_name(prefix);
    if passed.ignore(prefix, present(), held, &mut found) {
        // What the walk says of a directory it does not read is all.
    } else if group && too_deep(&name) {
        for file in present() {
            deep_group(|| named(file), &name, walked, &mut found);
        }
    } else {
        // Read as an array's, as the walk reads it: a v2 directory with a
        // `.zarray`, JSON or not, and a v3 `zarr.json` of an array.
        let array = match zarr_format {
            2 => documents[1].is_some(),
            _ => matches!(&documents[0], Some(Ok(document)) if is_v3_array(document)),
        };
        rename(prefix, held, present(), array, &mut found);
        let [first, second, third] = documents;
        if zarr_format == 2 {
            v2_dir_node(prefix, held, first, second, third.as_ref(), &mut found);
        } else if let Some(Ok(stored)) = first {
            let key = || named("zarr.json");
            let stored = stated_v3(stored, &name, key, &mut found);
            v3_node(stored, &name, key, &mut found);
        }
    }
    (found.findings(), found.unkept())
}

/// Not advertised API: shared with fieldglass-fetchplan.
///
/// The documents a walk reads from a store's consolidated metadata, by the
/// store key each stands for, and what the walk says of that metadata
/// itself, in the walk's order: a `.zmetadata`, given as `root` with
/// `zarr_format` 2, or a root `zarr.json`'s `consolidated_metadata`, with 3.
/// A v2 key is a store key and is given as it is, for [`node_findings`] and
/// [`ignored_prefixes`] to rename; a v3 path is given as the walk reads it,
/// and one it ignores is left out. `None` when the walk does not read `root` as consolidated
/// metadata: not JSON, refused, or holding none.
///
/// The third member holds, for a v3 node whose path is written otherwise
/// than its name, the path as written, by its name: `//v` for `v`. It is
/// the path [`node_findings_past`] takes in [`HeldIn::Consolidated`]
/// (#2511). Empty for v2.
#[doc(hidden)]
pub fn consolidated_documents(zarr_format: u8, root: &[u8]) -> Option<ConsolidatedDocuments> {
    let holds = match zarr_format {
        2 => crate::json::Holds::Zmetadata,
        _ => crate::json::Holds::V3,
    };
    let root: Value = crate::json::document(root, holds).ok()?;
    let mut found = Found::default();
    let (documents, written) = match zarr_format {
        2 => (
            v2_consolidated_entries(root, &mut found).ok()?,
            BTreeMap::new(),
        ),
        3 => {
            let root = stated_v3(
                root,
                "",
                || DocKey::Stored(String::new()),
                &mut Found::default(),
            );
            let (nodes, written) = v3_consolidated_entries(&root, &mut found)?;
            let documents = nodes
                .into_iter()
                .map(|(path, value)| (key_in(&path, "zarr.json"), value))
                .collect();
            (documents, written)
        }
        _ => return None,
    };
    Some((documents, found.findings(), written))
}

/// What [`consolidated_documents`] returns: each document by its store key,
/// the findings, and the paths written otherwise than a v3 node's name.
#[doc(hidden)]
pub type ConsolidatedDocuments = (
    BTreeMap<String, Value>,
    Vec<fieldglass_core::Finding>,
    BTreeMap<String, String>,
);

/// The keys `covering`'s chunks are stored under, from the store's root.
///
/// The one spelling both [`ZarrStore::chunk_keys`] and the region read use, so
/// a plan and the read it plans for cannot name different objects.
fn keys_of(array: &StoredArray, covering: &[Vec<u64>]) -> Result<Vec<String>, FieldglassError> {
    covering
        .iter()
        .map(|index| Ok(format!("{}{}", array.prefix, array.meta.chunk_key(index)?)))
        .collect()
}

impl<O: ObjectSource> ArraySource for ZarrStore<O> {
    fn group(&self) -> &Group {
        &self.root
    }

    /// Through an index of the tree, kept once a lookup has built it.
    fn array(&self, name: &str) -> Option<&fieldglass_core::ArrayDescription> {
        self.index.array(&self.root, name)
    }

    /// The arrays left out of [`ArraySource::group`], each with why: a
    /// document that does not parse, a type this crate does not read, or a
    /// path deeper than the tree goes (#2473). One shape for every container
    /// (#709). An array that gives a dimension another length is not left
    /// out: it is listed on anonymous axes (#2459), so
    /// [`LeftOutCause::DimensionClash`] is not among these.
    fn left_out(&self) -> Vec<LeftOut> {
        self.problems.clone()
    }

    /// The arrays in [`ArraySource::group`] whose chunks this build cannot
    /// decode, each with the error a read of it returns (#1136), in name
    /// order. They stay listed, so a build without the `codecs` feature
    /// lists the same arrays as one with it, and `left_out` still means "not
    /// in the group".
    ///
    /// Found from each array's metadata, by building the decode side a read
    /// builds, without fetching a chunk: a codec this crate does not decode
    /// is [`LeftOutCause::UnsupportedCodec`] naming it, as the document
    /// spells it; a codec configuration that does not parse is
    /// [`LeftOutCause::UnreadableDocument`] naming the array's document;
    /// anything else the chain refuses,
    /// such as `fixedscaleoffset` as the compressor, is
    /// [`LeftOutCause::Unsupported`]. Without the `codecs` feature no chunk
    /// is decoded, so every array is named, as `Unsupported`.
    ///
    /// Found on the first call, not at the open, so an open costs what it
    /// did, and kept: a later call builds no decoder, and allocates nothing
    /// for a store that names no array.
    fn undecodable(&self) -> Vec<LeftOut> {
        self.undecodable
            .get_or_init(|| {
                self.arrays
                    .iter()
                    .filter_map(|(name, stored)| {
                        let refusal = decode_refusal(&stored.meta, self.grib())?;
                        Some(LeftOut {
                            name: name.clone(),
                            reason: refusal.to_string(),
                            cause: refusal_cause(&refusal, stored),
                        })
                    })
                    .collect()
            })
            .clone()
    }

    /// What the walk repaired or read past in the store's metadata, each with
    /// the rule it broke (ADR-0022, #2338), after what the source itself
    /// repaired ([`ObjectSource::findings`], such as a ZIP archive's names):
    /// a `.zarray`, `.zgroup` or `zarr.json` that states no `zarr_format`,
    /// read as the edition its file name fixes; a `.zmetadata` that states no
    /// `zarr_consolidated_format`, read as 1; a key with a leading `/`
    /// (except the one a v3 consolidated path begins with, which the spec
    /// writes) or an empty segment, read without them, and a key ignored
    /// because it names no node, one another key gave, or one below an
    /// array (#2415, #2469); attributes that are
    /// not an object, not read; a group whose stated version is refused, listed without its
    /// attributes; a group whose path has more than 128 segments, not read
    /// (a reader limit, #2473); and a v3 node with no `node_type`, or one v3
    /// does not have, read as a group. Each walk finding names, as its
    /// `object`, the store key of the document the walk read, or of the
    /// document whose key it is about. One about an entry of a v2
    /// `.zmetadata`, or its key, names the `.zmetadata`, where the entry is,
    /// and the entry's key in its message (#2577): when a store holds a
    /// `.zmetadata`, the walk reads every v2 document from there, the root's
    /// included, and not from the store's own keys. One about an entry of a
    /// v3 root's `consolidated_metadata`, or its path, names the root's
    /// `zarr.json`, where the entry is, and the path as written there in its
    /// message (#2511). One about a document the walk reads as an array's (a v2
    /// directory's `.zarray` or `.zattrs` beside a `.zarray`, a v3
    /// `zarr.json` whose `node_type` is `array`, or the store key it is
    /// under, in a `.zmetadata` too, or its path in a v3 root's
    /// `consolidated_metadata`) is located at that array, by the name the
    /// store lists or leaves it out under, as its `variable` (#2476, #2499).
    /// One about the root's document, a group's, or a key the walk ignores
    /// is at no variable, nor is one about an array at the root, which has
    /// no name in the store. A source's finding names the store key of the
    /// object it is about: for a ZIP archive, the first entry read with `/`
    /// for `\`, which may be a chunk.
    ///
    /// At most [`FINDINGS_PER_RULE`](fieldglass_core::FINDINGS_PER_RULE) of a
    /// rule from the walk, the last counting the rest. Empty for a store
    /// whose metadata breaks none of these. Among them, a
    /// `zarr.metadata.fill-value` finding for each array whose `fill_value`
    /// is no value of its data type, such as 40000 on an `int16`, which an
    /// absent chunk reads as missing in place of (#2619), or a float's bit
    /// pattern of another width. After the walk's own, in path order, a
    /// `zarr.attributes.fill-value` finding for each v2 array with a
    /// `fill_value` of its type that states a `_FillValue` attribute the CF
    /// rule uses as one or more values of the type, none of them that
    /// `fill_value`, naming both (#2692); and over a kerchunk reference a
    /// `zarr.reference.fill-value` finding for each v2 array of at least
    /// one cell, a coordinate included, whose `fill_value`, stated as 0 and
    /// not as a number that rounds to it, is read as its `_FillValue`, and
    /// any chunk of which the reference reads out of part of another
    /// object, or all of whose chunks it holds inline, or none, while it
    /// reads some other key so (#2777, #2785, #2803). What this crate does
    /// not yet check, such as a required key of an array's document left
    /// out, is not listed.
    ///
    /// After those, one
    /// [`UNSIGNED_SENTINEL`](fieldglass_core::array::UNSIGNED_SENTINEL)
    /// repair for each `_FillValue` or `missing_value` entry, on an array
    /// of up to 32 bits that states `_Unsigned = "true"`, that is stated as
    /// the unsigned value of a stored one, such as 65535 on an `int16`, and
    /// is read as that stored value, -1, as
    /// [`CfUnpacking::unsigned_sentinels`](fieldglass_core::array::CfUnpacking::unsigned_sentinels)
    /// lists them (#2718), as a NetCDF reader reports it. Located and
    /// capped as the next.
    ///
    /// After those, the [`VALUE_OF_TYPE`](fieldglass_core::array::VALUE_OF_TYPE)
    /// findings of each array in turn: first one for each `_FillValue`,
    /// `missing_value`, `valid_min`, `valid_max` or `valid_range` a numeric
    /// array states as a JSON string, as
    /// [`CfUnpacking::stated_as_text`](fieldglass_core::array::CfUnpacking::stated_as_text)
    /// lists them (#2719): a repair when the rule uses a number the text
    /// holds, and ignored otherwise, when the finding says why; a number of
    /// an ignored text is no entry of the next kind as well. Each of these
    /// stated as a JSON value that is neither numbers nor one string, such
    /// as a list of strings, is ignored too (#2783). After them, a
    /// [`PACKING_TYPE`](fieldglass_core::array::PACKING_TYPE) finding for
    /// a `scale_factor` and then an `add_offset` stated as anything but
    /// numbers, when neither of the pair is used and the array is not
    /// unpacked (#2783). Then
    /// one for each `_FillValue`, `missing_value`, `valid_min`,
    /// `valid_max` or `valid_range` entry an array's attributes state that
    /// is no value of its data type, as
    /// [`CfUnpacking::out_of_type`](fieldglass_core::array::CfUnpacking::out_of_type)
    /// lists them (#2570): a bound so is not used, and a sentinel matches no
    /// stored value, but for one on a `float32` inside its range, such as a
    /// `missing_value` of 0.1, which is read as the nearest `float32` and is
    /// a repair (#2620). Then one for each `_FillValue` or `missing_value`
    /// entry of an `int64` or `uint64` array that is a JSON integer past its
    /// type whose nearest `f64` is in it, such as 9223372036854775808 on an
    /// `int64`, which masks no stored value (#2772), as
    /// [`ExactSentinels::out_of_type`](fieldglass_core::array::ExactSentinels::out_of_type)
    /// lists them. Located at the array, by the name the store lists it
    /// under, with `attribute "_FillValue"` and the rest as its object; one
    /// about an array at the root is at no variable. The `_FillValue` a v2
    /// array's `fill_value` is presented as is not one of these: it is not
    /// an attribute the array states. At most
    /// [`FINDINGS_PER_RULE`](fieldglass_core::FINDINGS_PER_RULE), the last
    /// counting the rest.
    fn findings(&self) -> Vec<fieldglass_core::Finding> {
        let mut out = self.objects.findings();
        if let Some(notes) = &self.notes {
            out.extend(notes.found.findings());
        }
        out.extend(self.unsigned_sentinel_findings());
        out.extend(self.out_of_type_findings());
        out
    }

    /// Why an array opened without its attributes: its `.zattrs` or its
    /// `zarr.json` `attributes` holds something that is not an object, which
    /// both editions require (#1970). The array is kept, since its data is
    /// still readable, and these are what is missing from its description.
    ///
    /// Or why its axes are unnamed: its `_ARRAY_DIMENSIONS`, or in v3 its
    /// `dimension_names`, gives a dimension of its group another length, or
    /// one dimension two lengths, as the module doc describes (#2459). Over
    /// a kerchunk reference only a length longer than the dimension's
    /// coordinate is another (#2694). With
    /// both, the first comes first, then `; ` and the second.
    fn attributes_not_read(&self, array: &str) -> Option<String> {
        self.notes
            .as_ref()?
            .unread
            .get(array)
            .map(|(note, _)| note.clone())
    }

    /// The same for the root group. Another group's is in
    /// [`findings`](ArraySource::findings).
    fn global_attributes_not_read(&self) -> Option<String> {
        self.notes.as_ref()?.global.clone()
    }

    /// Which attributes were lost is not known, since the document that held
    /// them was not an object, but that some were is: `Some` exactly when
    /// [`attributes_not_read`](Self::attributes_not_read) is, with one
    /// unnamed loss when the attributes were lost, so a time axis is not
    /// dated on what is left of it. An array whose only note is about its
    /// dimension names lost no attribute: a v2 `_ARRAY_DIMENSIONS` is still
    /// among its attributes, and a v3 `dimension_names` is none. It names
    /// nothing and counts none.
    fn unread_attribute_names(&self, array: &str) -> Option<UnreadAttributeNames> {
        let (_, lost) = self.notes.as_ref()?.unread.get(array)?;
        Some(UnreadAttributeNames::new(
            Vec::new(),
            Vec::new(),
            usize::from(*lost),
        ))
    }

    /// A v2 array's `_FillValue` when the store presents its `fill_value` as
    /// one, which the module doc describes: zarr-python writes a `fill_value`
    /// for every array, so it is no statement that a coordinate's value is
    /// missing (#1305).
    fn presents_attribute(&self, array: &str, name: &str) -> bool {
        name == "_FillValue" && self.arrays.get(array).is_some_and(|a| a.presented_fill)
    }

    fn read_region(
        &self,
        array: &str,
        region: &[Range<u64>],
    ) -> Result<Vec<Option<f64>>, FieldglassError> {
        self.read_masked(array, region, None)
    }

    /// [`read_region`](ArraySource::read_region) with the array's CF
    /// mask-and-scale applied, as the trait's default applies it, but for
    /// an `int64` or `uint64` array (#2772). Its `_FillValue` and
    /// `missing_value` entries are compared with each stored value as the
    /// integers they state, before the value is widened to `f64`, and the
    /// rule is then applied without them
    /// ([`CfUnpacking::exact_sentinels`](fieldglass_core::array::CfUnpacking::exact_sentinels)).
    /// In `f64`, `i64::MAX` and the value below it are one number, so the
    /// rule alone would mask both for a sentinel of either. A numeric
    /// attribute is read as the JSON integer it states, and a `fill_value`
    /// as well, so a chunk the store never wrote is masked when its
    /// `fill_value` is a sentinel, and read as that value otherwise. The
    /// rule [`unpacking`](ArraySource::unpacking) gives still holds the
    /// sentinels: a caller that applies it to `read_region` itself compares
    /// them in `f64`.
    fn read_region_physical(
        &self,
        array: &str,
        region: &[Range<u64>],
    ) -> Result<Vec<Option<f64>>, FieldglassError> {
        let exact = self.exact_sentinels(array);
        // With no sentinel to compare, the chunks are read as any other
        // array's, without the copy a masked read holds (#743); the rule is
        // still applied without its sentinels, which are past the type.
        let masking = exact
            .as_ref()
            .filter(|(sentinels, _)| !sentinels.is_empty())
            .map(|(sentinels, fill)| Exact {
                sentinels,
                fill: *fill,
            });
        let raw = self.read_masked(array, region, masking)?;
        let rule = self
            .unpacking(array, region)
            .ok_or_else(|| FieldglassError::no_such_array(array))?;
        let rule = if exact.is_some() {
            rule.without_sentinels()
        } else {
            rule
        };
        Ok(rule.apply_owned(raw))
    }
}

impl<O: ObjectSource> ZarrStore<O> {
    /// A read of `region` of `array`, with each stored value `exact` holds
    /// masked, compared as it is stored, when it is given.
    fn read_masked(
        &self,
        array: &str,
        region: &[Range<u64>],
        exact: Option<Exact<'_>>,
    ) -> Result<Vec<Option<f64>>, FieldglassError> {
        let (stored, held) = self.held(array, region)?;
        if self.presented(array).is_none() {
            return read(&self.objects, stored, region, self.grib(), exact);
        }
        read_presented(&self.objects, stored, region, &held, self.grib(), exact)
    }

    /// The sentinels of `array` compared exactly, when it is an `int64` or
    /// `uint64` array of the store's (#2772), and whether a chunk the store
    /// never wrote is one of them: whether its `fill_value`, read as the
    /// integer it states, is one. `None` for any other array.
    fn exact_sentinels(
        &self,
        array: &str,
    ) -> Option<(fieldglass_core::array::ExactSentinels, bool)> {
        use fieldglass_core::array::CfUnpacking;
        let stored = self.arrays.get(array)?;
        let dtype = stored.meta.dtype();
        if dtype.size != 8 || !matches!(dtype.kind, ScalarKind::Int | ScalarKind::Uint) {
            return None;
        }
        let description = self.array(array)?;
        let stated = self.notes.as_ref().and_then(|notes| notes.exact.get(array));
        let sentinels = CfUnpacking::exact_sentinels(
            &description.element_type,
            &description.attributes,
            |name, at| stated?.entry(name, at),
        );
        // A `fill_value` an `f64` holds exactly is not kept as stated.
        let fill = stated.and_then(|s| s.fill_value).or_else(|| {
            stored
                .meta
                .fill_value()
                .filter(|v| v.fract() == 0.0)
                .map(|v| v as i128)
        });
        let fill = fill.is_some_and(|whole| sentinels.contains(whole));
        Some((sentinels, fill))
    }
}

/// What a physical read of an `int64` or `uint64` array masks as it decodes
/// each chunk (#2772): each stored value that is one of `sentinels`,
/// compared as the integer it is stored as, and with `fill`, every element
/// of a chunk the store never wrote, whose `fill_value` is one.
#[derive(Clone, Copy)]
#[cfg_attr(
    not(feature = "codecs"),
    expect(dead_code, reason = "without `codecs` no chunk is decoded to mask")
)]
struct Exact<'a> {
    sentinels: &'a fieldglass_core::array::ExactSentinels,
    fill: bool,
}

/// The elements of one decoded chunk, `bytes`, of `dtype`: each with
/// `exact` masked when it is given ([`DType::read_masked`]).
#[cfg(feature = "codecs")]
pub(super) fn element_values(
    dtype: DType,
    bytes: &[u8],
    exact: Option<&fieldglass_core::array::ExactSentinels>,
) -> Result<Vec<Option<f64>>, FieldglassError> {
    match exact {
        Some(sentinels) => dtype.read_masked(bytes, sentinels),
        None => Ok(dtype.read_values(bytes)?.into_iter().map(Some).collect()),
    }
}

/// One document below the root, or `None` when the store does not hold the
/// key. One that is not JSON is the node's to answer for, not the store's
/// (#2415): only a failure of the source is an error.
fn node_document<O: ObjectSource>(objects: &O, key: &str) -> Result<Option<Doc>, FieldglassError> {
    Ok(objects.get(key)?.map(|bytes| parse_doc(key, &bytes)))
}

/// The reason a node whose `file` is not JSON, `why`, is left out.
fn unreadable(file: &'static str, why: &str) -> Node {
    Node::Unreadable {
        document: file,
        reason: format!(
            "its {file} is not JSON ({why}), so the node and anything under it were not read"
        ),
    }
}

/// Read and parse one JSON document, or `None` when the store does not hold
/// the key. One that is not JSON is an error: this is for the root's.
fn document<O: ObjectSource>(objects: &O, key: &str) -> Result<Option<Value>, FieldglassError> {
    objects
        .get(key)?
        .map(|bytes| {
            crate::json::document(&bytes, crate::json::Holds::of(key)).map_err(|e| {
                FieldglassError::Parse(format!("{key} is not JSON: {e}", key = quoted(key)))
            })
        })
        .transpose()
}

/// The attributes a document holds, and why none were read when it holds
/// something that is not an object.
///
/// Both editions require an object (v3 `attributes`, v2 `.zattrs`). An absent
/// document is a node with no attributes, which is valid. Anything else is
/// not, and is not read as empty without a word, because the attributes carry
/// the dimension names and the CF rule (`scale_factor`, `_FillValue`), so a
/// node that silently lost them would show packed values unscaled (#1970).
/// `what` names where the value sat, for the reason.
fn object(value: Option<&Value>, what: &str) -> (Map<String, Value>, Option<String>) {
    match value {
        None => (Map::new(), None),
        Some(Value::Object(map)) => (map.clone(), None),
        Some(other) => {
            let kind = kind_of(other);
            (
                Map::new(),
                Some(format!(
                    "{what} holds {kind}, not an object, so none of the attributes in it were read"
                )),
            )
        }
    }
}

/// What a JSON value is, in words, for a finding about one that should have
/// been an object.
fn kind_of(value: &Value) -> &'static str {
    match value {
        // Python's bare NaN or infinity (#2800).
        Value::String(_) if crate::json::non_finite(value).is_some() => "a number",
        Value::Null => "null",
        Value::Bool(_) => "a boolean",
        Value::Number(_) => "a number",
        Value::String(_) => "a string",
        Value::Array(_) => "a list",
        Value::Object(_) => "an object",
    }
}

/// The finding for attributes in the document `key` that are `value`, not
/// an object, and were not read (#1970, #2338), at `array` when they are that array's
/// ([`finding_in`](crate::rules::finding_in)). Its `found` is the value
/// bare, or its kind when it is a list (#2408).
fn attributes_unread(found: &mut Found, key: &DocKey, array: Option<&str>, value: Option<&Value>) {
    let kind = value.map_or("absent", kind_of);
    found.push(
        crate::rules::finding_in(
            &ATTRIBUTES,
            ReaderAction::Ignored,
            key.object(),
            array,
            format!(
                "the attributes in {} are {kind}, not an object, so none of them were read",
                key.shown()
            ),
        )
        .with_found(value.map_or_else(|| kind.to_string(), crate::rules::bare))
        .with_expected("an object"),
    );
}

/// The attributes of the v2 `.zattrs` under `prefix`, and why none were
/// read, with what is wrong in it pushed to `found`, at the node's name
/// when it `is_array`. One that is not JSON is read as none, as one that
/// is not an object is (#2415).
fn zattrs_of(
    prefix: &str,
    held: HeldIn<'_>,
    is_array: bool,
    zattrs: Option<&Doc>,
    found: &mut Found,
) -> (Map<String, Value>, Option<String>) {
    let key = || held.key(prefix, ".zattrs");
    let name = || node_name(prefix);
    match zattrs {
        None => (Map::new(), None),
        Some(Ok(value)) => {
            let (attributes, unread) = object(Some(value), "its .zattrs");
            if unread.is_some() {
                let name = name();
                let array = crate::rules::array_named(&name, is_array);
                attributes_unread(found, &key(), array, Some(value));
            }
            (attributes, unread)
        }
        Some(Err(why)) => {
            let key = key();
            let name = name();
            found.push(
                crate::rules::finding_in(
                    &ATTRIBUTES,
                    ReaderAction::Ignored,
                    key.object(),
                    crate::rules::array_named(&name, is_array),
                    format!(
                        "the attributes in {} are not JSON ({why}), so none of them were read",
                        key.shown()
                    ),
                )
                .with_found("not JSON")
                .with_expected("an object"),
            );
            (
                Map::new(),
                Some(format!(
                    "its .zattrs is not JSON ({why}), so none of the attributes in it were read"
                )),
            )
        }
    }
}

/// `file` under the node `dir`: `dir/file`, or `file` at the root.
fn key_in(dir: &str, file: &str) -> String {
    let dir = dir.trim_end_matches('/');
    if dir.is_empty() {
        file.to_string()
    } else {
        format!("{dir}/{file}")
    }
}

/// One v3 node's `zarr.json`, as a [`Node`]. `name` is the node's, and `key`
/// names the document for a finding, and is called only when there is one.
fn v3_node(document: Value, name: &str, key: impl Fn() -> DocKey, found: &mut Found) -> Node {
    let node_type = document.get("node_type");
    let is_array = node_type.and_then(Value::as_str) == Some("array");
    // A root's consolidated entries are documents of their own (#2800).
    non_finite_found(
        &document,
        Some("consolidated_metadata"),
        &key,
        || name.to_string(),
        is_array,
        found,
    );
    let mut array_like = None;
    if !is_array {
        if let Err(why) = check_edition(&document, 3, V3_ROOT) {
            // Worded again for the document `key` names, which is built only
            // for a refusal: an entry has no `zarr.json` of its own (#2579).
            let key = key();
            let why = check_edition(&document, 3, key.this()).err().unwrap_or(why);
            return refused_group(&why, &key, found);
        }
        // A node that says nothing, or names a type v3 does not have, is not
        // a valid document. Reading it as an empty group lists the arrays
        // under it rather than refusing them for their parent's sake, and
        // the finding says so (#2338).
        if !matches!(node_type.and_then(Value::as_str), Some("group")) {
            found.push(crate::rules::read_as_group(&key(), node_type));
            // Read as a group, an array's description would be lost without
            // a word in a list a host shows today, so it is left out too.
            if describes_an_array(&document) {
                array_like = Some(untyped_array(node_type, &key().its()));
            }
        }
    }
    // The note is worded only for attributes it cannot read.
    let held = document.get("attributes");
    let what = match held {
        Some(value) if !value.is_object() => format!("the `attributes` of {}", key().its()),
        _ => String::new(),
    };
    let (attributes, unread) = object(held, &what);
    if unread.is_some() {
        let array = crate::rules::array_named(name, is_array);
        attributes_unread(found, &key(), array, document.get("attributes"));
    }
    if is_array {
        fill_finding(&document, 3, name, &key, false, found);
        Node::Array {
            document,
            attributes,
            unread,
            edition: 3,
        }
    } else {
        Node::Group {
            attributes,
            unread,
            array_like,
        }
    }
}

/// A v3 node's `document`, read as `zarr_format` 3 when it states none
/// (#2291): the key it sits under is `zarr.json`, which only v3 writes, so
/// the edition is not in doubt. The repair is a finding naming `key`, and
/// the node keeps its attributes, and an array its data. A `zarr_format`
/// that is present and wrong is not repaired. zarr-python 3.3.0 reads such
/// a group without a word.
///
/// `name` is the node's, which the finding is at when it is an array
/// ([`finding_in`](crate::rules::finding_in)).
fn stated_v3(
    mut document: Value,
    name: &str,
    key: impl FnOnce() -> DocKey,
    found: &mut Found,
) -> Value {
    let array = crate::rules::array_named(name, is_v3_array(&document));
    if let Some(finding) = stated_edition(&mut document, 3, array, key) {
        found.push(finding);
    }
    document
}

/// A group whose document, `key`, is refused for the
/// `zarr_format` it states, `why` (#2291, #2338). Its attributes are not
/// read, and a finding says so. An array states its own `zarr_format` and
/// is held to it, so the arrays under the group are read or left out on
/// their own. The root's group is read the same way, and its note is the
/// global one.
fn refused_group(why: &FieldglassError, key: &DocKey, found: &mut Found) -> Node {
    // A version this reader does not read breaks no Zarr rule; every other
    // refusal is a document at odds with its edition (ADR-0022 §2, §5).
    let rule = if matches!(why, FieldglassError::UnsupportedSection(_)) {
        &EDITION_LIMIT
    } else {
        &ZARR_FORMAT
    };
    // The reader's words, without the lead its kind's text puts first
    // (#2408).
    let why = why.finding_message();
    found.push(crate::rules::finding(
        rule,
        ReaderAction::Ignored,
        key.object(),
        format!(
            "{} is not read ({why}), so the group is listed without its attributes",
            key.shown()
        ),
    ));
    Node::Group {
        attributes: Map::new(),
        unread: Some(format!(
            "{} is not read ({why}), so none of its attributes were read",
            key.its()
        )),
        array_like: None,
    }
}

/// Every node of a v3 store: from the root's `consolidated_metadata` when it
/// has one, and by descending the store when it does not.
fn v3_nodes<O: ObjectSource>(objects: &O, root: Value) -> Result<Walked, FieldglassError> {
    let mut nodes = BTreeMap::new();
    let mut prefixes = BTreeMap::new();
    let mut found = Found::default();
    let root = stated_v3(root, "", || DocKey::Stored(V3_ROOT.to_string()), &mut found);
    let mut listed = Found::default();
    let consolidated = v3_consolidated_entries(&root, &mut listed);
    let root_key = || DocKey::Stored(V3_ROOT.to_string());
    nodes.insert(String::new(), v3_node(root, "", root_key, &mut found));

    if let Some((entries, written)) = consolidated {
        // The root's findings come first, then what was said of the
        // consolidated metadata's keys, then each node's, by name. A node's
        // document is the entry the root's `zarr.json` holds under its path
        // as written (#2511).
        for finding in listed.findings() {
            found.push(finding);
        }
        for (path, document) in entries {
            let entry = written.get(&path).unwrap_or(&path);
            let key = || DocKey::Entry(entry.clone());
            if !is_v3_array(&document) && too_deep(&path) {
                deep_group(key, &path, false, &mut found);
                continue;
            }
            let document = stated_v3(document, &path, key, &mut found);
            let node = v3_node(document, &path, key, &mut found);
            nodes.insert(path, node);
        }
        return Ok(Walked {
            nodes,
            prefixes,
            found,
            consolidated: true,
        });
    }

    // Unconsolidated: descend, rather than listing the store. See `Walk`.
    // Nearly every store spells each directory plainly, and its nodes are
    // read as they are met, holding nothing more. A directory with an empty
    // segment, `/t/` or `a//`, is named without it (#2402), and then which
    // nodes are read depends on directories met after it: one renamed below
    // an array is not (#2415). So on meeting one the walk starts again, from
    // the root's findings, and holds every document before reading any.
    let root_array = matches!(nodes.get(""), Some(Node::Array { .. }));
    let mark = found.mark();
    let plain = v3_descend(objects, root_array, |dir, key, document| {
        let Some(path) = dir.strip_suffix('/').filter(|path| is_plain(path)) else {
            return false;
        };
        if v3_leaf(&document).is_none() && too_deep(path) {
            deep_group(|| DocKey::Stored(key.clone()), path, true, &mut found);
            return true;
        }
        let node = match document {
            Ok(document) => {
                let key = || DocKey::Stored(key.clone());
                let document = stated_v3(document, path, key, &mut found);
                v3_node(document, path, key, &mut found)
            }
            Err(why) => unreadable("zarr.json", &why),
        };
        nodes.insert(path.to_string(), node);
        true
    })?;
    if !plain {
        nodes.retain(|path, _| path.is_empty());
        found.truncate(mark);
        let mut met: Vec<(String, String, Doc)> = Vec::new();
        v3_descend(objects, root_array, |dir, key, document| {
            met.push((dir.clone(), key.clone(), document));
            true
        })?;
        v3_read_met(met, &mut nodes, &mut prefixes, &mut found);
    }
    Ok(Walked {
        nodes,
        prefixes,
        found,
        consolidated: false,
    })
}

/// Descend a v3 store below its root, level by level, handing `met` each
/// directory's prefix, its `zarr.json` key and the document, in the order
/// met, until it says to stop. A directory that is an array, or whose
/// `zarr.json` is not JSON, is not descended into, nor is the root when
/// `root_array`, nor a group past the depth limit ([`walk_stops_at`]).
/// `Ok(false)` when `met` stopped it.
fn v3_descend<O: ObjectSource>(
    objects: &O,
    root_array: bool,
    mut met: impl FnMut(&String, &String, Doc) -> bool,
) -> Result<bool, FieldglassError> {
    // The prefixes of the directories not descended into.
    let mut arrays = BTreeSet::new();
    if root_array {
        arrays.insert(String::new());
    }
    let mut walk = Walk::new();
    while let Some(dirs) = walk.next_level(objects, &arrays)? {
        let keys: Vec<String> = dirs.iter().map(|dir| format!("{dir}zarr.json")).collect();
        prefetch_keys(objects, &keys)?;
        for (dir, key) in dirs.iter().zip(&keys) {
            let Some(document) = node_document(objects, key)? else {
                continue;
            };
            if walk_stops_at(dir, v3_leaf(&document)) {
                arrays.insert(dir.clone());
            }
            if !met(dir, key, document) {
                return Ok(false);
            }
        }
    }
    Ok(true)
}

/// The nodes of the documents a v3 walk `met`, in the order met, when a
/// directory among them has an empty segment: see [`v3_nodes`].
fn v3_read_met(
    met: Vec<(String, String, Doc)>,
    nodes: &mut BTreeMap<String, Node>,
    prefixes: &mut BTreeMap<String, String>,
    found: &mut Found,
) {
    // A plain name is always met at a shallower level than one that repairs
    // to it, so of those that name one node the first met is the one kept,
    // the root's included.
    let mut named: BTreeSet<String> = BTreeSet::from([String::new()]);
    let taken: Vec<bool> = met
        .iter()
        .map(|(dir, ..)| !named.insert(node_name(dir).into_owned()))
        .collect();
    let below = below_leaves(
        met.iter()
            .zip(&taken)
            .filter(|(_, taken)| !**taken)
            .map(|((dir, _, document), _)| (dir.as_str(), v3_leaf(document))),
    );
    for ((dir, key, document), taken) in met.into_iter().zip(taken) {
        let passed = match below.get(&dir) {
            _ if taken => Passed::Taken,
            Some((node, unread)) => Passed::Below(node, *unread),
            None => Passed::Read,
        };
        if passed.ignore(&dir, ["zarr.json"], HeldIn::Store, found) {
            continue;
        }
        let path = node_name(&dir).into_owned();
        if v3_leaf(&document).is_none() && too_deep(&path) {
            deep_group(|| DocKey::Stored(key.clone()), &path, true, found);
            continue;
        }
        if !is_plain_prefix(&dir) {
            let array = v3_leaf(&document) == Some(false);
            rename(&dir, HeldIn::Store, ["zarr.json"], array, found);
            prefixes.insert(path.clone(), dir.clone());
        }
        let node = match document {
            Ok(document) => {
                let key = || DocKey::Stored(key.clone());
                let document = stated_v3(document, &path, key, found);
                v3_node(document, &path, key, found)
            }
            Err(why) => unreadable("zarr.json", &why),
        };
        nodes.insert(path, node);
    }
}

/// Whether a walk reads nothing below the v3 node whose `zarr.json` is
/// `document`: `Some(false)` for an array, `Some(true)` for one that is not
/// JSON, which may be one (#2415), and `None` for any other node.
fn v3_leaf(document: &Doc) -> Option<bool> {
    match document {
        Ok(document) => is_v3_array(document).then_some(false),
        Err(_) => Some(true),
    }
}

/// The nodes a v3 `root`'s `consolidated_metadata` lists, by name, with what
/// is said of their paths pushed to `found`, and the path each is written
/// under there when that is not its name (`/v` or `//v` for `v`). `None`
/// when the walk does not read it: there is none, or the root is a group
/// whose version is refused. Each finding names the root's `zarr.json`,
/// which holds the paths, as its object, and the path in its message
/// (#2511).
///
/// The v3 core spec writes a node's path with a leading `/`, so `/v` is the
/// spec's own spelling of `v`, and is read as it without a word (#1970). Only
/// that one `/` is the spec's: a path with an empty segment past it, `//v` or
/// `a//b`, is read as `v` or `a/b` with a repair (#2467), placed at the array
/// when the document is an array's (#2499). Of paths that name one node, a
/// plain one is read, then the spec's spelling, then of those that need a
/// repair the first by path, compared byte by byte; the others are ignored.
///
/// "An array may not have child nodes" (v3 core, *Concepts and
/// terminology*), and consolidated metadata, which the spec keeps only "for
/// historical reasons", sets no other rule. So a node whose name is below an
/// array's, or below a root array, is ignored with a finding, as a walk
/// ignores a directory renamed below one (#2415). Only an array listed here
/// counts, not one stored beside the metadata.
fn v3_consolidated_entries(root: &Value, found: &mut Found) -> Option<V3Entries> {
    // A root group whose version is refused is read as any group is: listed
    // without its attributes (#2338). Its `consolidated_metadata` is the same
    // document's, so it is not read either, and the store is walked. A root
    // array is held to its version as any array is, and left out.
    let refused = root.get("node_type").and_then(Value::as_str) != Some("array")
        && check_edition(root, 3, "zarr.json").is_err();
    if refused {
        return None;
    }
    let entries = root
        .get("consolidated_metadata")
        .and_then(|c| c.get("metadata"))
        .and_then(Value::as_object)?;
    let mut nodes = BTreeMap::new();
    // Those that are not plain are held back until the plain ones are in,
    // so that a plain path wins a collision, and nothing is gathered for a
    // store that has none (the perf gate counts it, #743).
    let mut held = Vec::new();
    for (path, document) in entries {
        if !path.is_empty() && is_plain(path) {
            nodes.insert(path.clone(), document.clone());
        } else {
            held.push((path, document));
        }
    }
    // The spec's own spelling, one `/` and a plain path, before those that
    // need a repair, so that it wins a collision with one (`/v` before
    // `//v`). Then by path, not as the map holds them: `serde_json`'s
    // `preserve_order`, which any crate in a build can turn on, keeps them
    // as written.
    let spelled = |path: &str| path.strip_prefix('/').is_some_and(is_plain);
    held.sort_unstable_by_key(|(path, _)| (!spelled(path), *path));
    // What each held path is read as. Its finding waits until it is known
    // whether the node is below an array, which takes every name.
    let mut read = Vec::with_capacity(held.len());
    let mut written = BTreeMap::new();
    for (path, document) in held {
        // Only the one `/` the spec writes is its; any other is a repair.
        let bare = path.strip_prefix('/').unwrap_or(path);
        let name = node_name(&format!("{bare}/")).into_owned();
        let kept = !name.is_empty() && !nodes.contains_key(&name);
        if kept {
            nodes.insert(name.clone(), document.clone());
            written.insert(name.clone(), path.clone());
        }
        read.push((path, name, kept));
    }
    // The array each node is below, the shallowest, by the node's name.
    let root_array = is_v3_array(root);
    let below: BTreeMap<&str, &str> = nodes
        .keys()
        .filter_map(|name| {
            let array = if root_array {
                ""
            } else {
                array_above(name, |above| nodes.get(above).is_some_and(is_v3_array))?
            };
            Some((name.as_str(), array))
        })
        .collect();
    // A plain path is its name. Past the cap a finding is counted, not
    // built, so a root array over thousands of nodes formats a hundred.
    // Each finding names the root's `zarr.json`, which holds the paths.
    let root_key = |finding: fieldglass_core::Finding| finding.with_object(V3_ROOT);
    for (name, array) in &below {
        if entries.contains_key(*name) && found.wants(&KEY_PATH) {
            found.push(root_key(key_below(
                "consolidated_metadata",
                name,
                name,
                array,
                false,
            )));
        }
    }
    for (path, name, kept) in &read {
        if name.is_empty() {
            found.push(
                crate::rules::finding(
                    &KEY_PATH,
                    ReaderAction::Ignored,
                    V3_ROOT,
                    format!(
                        "ignored the consolidated_metadata key {key}: it names no node of its own",
                        key = quoted(path)
                    ),
                )
                .with_found(fieldglass_core::bare_text(path)),
            );
        } else if !kept {
            found.push(root_key(key_taken("consolidated_metadata", path, name)));
        } else if let Some(array) = below.get(name.as_str()) {
            if found.wants(&KEY_PATH) {
                found.push(root_key(key_below(
                    "consolidated_metadata",
                    path,
                    name,
                    array,
                    false,
                )));
            }
        } else if name != path.strip_prefix('/').unwrap_or(path) {
            // Without the spec's `/`, a path that is not its name has an
            // empty segment: `//v`, `a//b` or `v/`. It is the array's when
            // its document is (#2499).
            let array = nodes
                .get(name)
                .filter(|d| is_v3_array(d))
                .map(|_| name.as_str());
            found.push(root_key(key_renamed(
                "consolidated_metadata",
                path,
                name,
                NO_EMPTY_SEGMENT,
                array,
            )));
        }
    }
    let below: Vec<String> = below.into_keys().map(str::to_string).collect();
    for name in below {
        nodes.remove(&name);
    }
    Some((nodes, written))
}

/// What [`v3_consolidated_entries`] reads: each node's document by its
/// name, and the path it is written under where that is not its name.
type V3Entries = (BTreeMap<String, Value>, BTreeMap<String, String>);

/// The shallowest proper ancestor of the node `name` for which `is_array`
/// holds, of the first [`MAX_NODE_DEPTH`]: a node deeper than that is left
/// out of the tree whatever is above it (#2473), so no more are looked up,
/// and a crafted path of many segments costs no more than its length. The
/// root is not among them.
fn array_above(name: &str, is_array: impl Fn(&str) -> bool) -> Option<&str> {
    name.match_indices('/')
        .take(MAX_NODE_DEPTH)
        .map(|(at, _)| &name[..at])
        .find(|above| is_array(above))
}

/// The node a directory of the store names: its prefix (`a/b/`, or `""` at
/// the root) without empty segments, so `/t/` names `t` and `a//` names `a`
/// (#2402). Borrowed when there are none, which is nearly every directory.
pub(crate) fn node_name(prefix: &str) -> std::borrow::Cow<'_, str> {
    let dir = prefix.strip_suffix('/').unwrap_or(prefix);
    if prefix.is_empty() || (prefix.ends_with('/') && is_plain(dir)) {
        return std::borrow::Cow::Borrowed(dir);
    }
    let segments: Vec<&str> = dir.split('/').filter(|s| !s.is_empty()).collect();
    std::borrow::Cow::Owned(segments.join("/"))
}

/// Whether the path `dir` has no empty segment: no leading, trailing or
/// doubled `/`. The root, `""`, has one.
fn is_plain(dir: &str) -> bool {
    dir.split('/').all(|segment| !segment.is_empty())
}

/// How many segments the node name `name` has: two for `a/b`, none for the
/// root.
fn depth(name: &str) -> usize {
    if name.is_empty() {
        0
    } else {
        name.bytes().filter(|&b| b == b'/').count() + 1
    }
}

/// Whether the node named `name` is too deep to be in the tree: its path has
/// more than [`MAX_NODE_DEPTH`] segments (#2473).
fn too_deep(name: &str) -> bool {
    depth(name) > MAX_NODE_DEPTH
}

/// Not advertised API: shared with fieldglass-fetchplan.
///
/// Whether an unconsolidated walk lists nothing below the directory under
/// `prefix` that holds a node's documents, given whether it is a leaf as
/// [`below_leaves`] takes it: a leaf, or a group whose name has more than
/// 128 segments (#2479). The group is not read ([`too_deep`]), and every
/// node below it would be deeper still, so the walk stops there rather
/// than descending through levels it would only ignore. A directory that
/// holds no node's documents is descended into as before.
#[doc(hidden)]
pub fn walk_stops_at(prefix: &str, leaf: Option<bool>) -> bool {
    leaf.is_some() || too_deep(&node_name(prefix))
}

/// Whether a v3 node's `document` is an array's.
fn is_v3_array(document: &Value) -> bool {
    document.get("node_type").and_then(Value::as_str) == Some("array")
}

/// The finding for the document `key` of the group `name`, ignored because
/// it is too deep ([`too_deep`]). A walk lists nothing below such a group
/// (#2479), so when the store was `walked` the finding says nothing below
/// it is read. Consolidated metadata lists the nodes below it, and each has
/// its own finding or is left out. `key` is called only when the finding
/// is kept, so one past the rule's cap builds no name.
fn deep_group(key: impl FnOnce() -> DocKey, name: &str, walked: bool, found: &mut Found) {
    if !found.wants(&DEPTH_LIMIT) {
        return;
    }
    let key = key();
    let below = if walked {
        ", so nothing below it is read"
    } else {
        ""
    };
    found.push(crate::rules::finding(
        &DEPTH_LIMIT,
        ReaderAction::Ignored,
        key.object(),
        format!(
            "ignored {key}: the group's path has {n} segments, more than the \
             {MAX_NODE_DEPTH} this reader reads{below}",
            key = key.shown(),
            n = depth(name),
        ),
    ));
}

/// What is wrong with a path that has an empty segment past its start.
const NO_EMPTY_SEGMENT: &str = "a store path has no empty segment";

/// What is wrong with a store path that has an empty segment.
fn path_fault(path: &str) -> &'static str {
    let bare = path.trim_start_matches('/');
    let leading = bare.len() < path.len();
    let empty = bare.split('/').any(str::is_empty);
    match (leading, empty) {
        (true, false) => "a store path does not begin with `/`",
        (false, _) => NO_EMPTY_SEGMENT,
        (true, true) => "a store path does not begin with `/` or hold an empty segment",
    }
}

/// The repair of the `from` key `key`, read as `used` because of `fault`,
/// from [`path_fault`], at `array` when the key is that array's document
/// ([`finding_in`](crate::rules::finding_in)).
fn key_renamed(
    from: &str,
    key: &str,
    used: &str,
    fault: &str,
    array: Option<&str>,
) -> fieldglass_core::Finding {
    crate::rules::finding_in(
        &KEY_PATH,
        ReaderAction::Repaired,
        key,
        array,
        format!(
            "read the {from} key {key} as {used}: {fault}",
            key = quoted(key),
            used = quoted(used),
        ),
    )
    .with_found(fieldglass_core::bare_text(key))
    .with_used(fieldglass_core::bare_text(used))
}

/// The `from` key `key`, ignored because `used`, which it would be read as,
/// is a node another key already gave.
fn key_taken(from: &str, key: &str, used: &str) -> fieldglass_core::Finding {
    crate::rules::finding(
        &KEY_PATH,
        ReaderAction::Ignored,
        key,
        format!(
            "ignored the {from} key {key}: read as {used}, it names a node another key \
             already gave",
            key = quoted(key),
            used = quoted(used)
        ),
    )
    .with_found(fieldglass_core::bare_text(key))
}

/// A repair in `found` for each of `files` under `prefix`, when the node
/// whose documents sit there is named otherwise ([`node_name`], #2402), at
/// that name when the node `is_array`, each naming the key as `held` says.
/// The walk and [`node_findings`] both list a node's repairs so.
fn rename<'f>(
    prefix: &str,
    held: HeldIn<'_>,
    files: impl IntoIterator<Item = &'f str>,
    is_array: bool,
    found: &mut Found,
) {
    let std::borrow::Cow::Owned(name) = node_name(prefix) else {
        return;
    };
    for file in files {
        if !found.wants(&KEY_PATH) {
            continue;
        }
        let key = format!("{prefix}{file}");
        let fault = path_fault(&key);
        let array = crate::rules::array_named(&name, is_array);
        let renamed = key_renamed(held.from(), &key, &key_in(&name, file), fault, array);
        found.push(held.about(renamed));
    }
}

/// One level of an unconsolidated walk at a time.
///
/// The shape both editions share: start at the root, and descend into a
/// directory only when what was found there is *not* an array, nor a group
/// past the depth limit ([`walk_stops_at`]). That is what
/// keeps a chunk key out of every listing — an array's directory is never
/// listed at all, so neither its chunks nor its chunk rows are ever named — and
/// it is why the walk gets each level's documents in one batch rather than one
/// request per directory.
///
/// A directory the store holds no document for is descended into anyway. v3 has
/// no implicit groups, but zarr-python will happily write an array under a
/// directory that has none, and the listing walk this replaced found it; a
/// directory with no metadata document also holds no chunks to enumerate.
struct Walk {
    frontier: Vec<String>,
    listed: usize,
    started: bool,
}

impl Walk {
    fn new() -> Self {
        Self {
            frontier: Vec::new(),
            listed: 0,
            started: false,
        }
    }

    /// The directories of the next level, or `None` when the walk is done.
    ///
    /// `arrays` holds the prefixes (`a/b/`, or `""` for the root) of the
    /// directories the levels so far turned out to be arrays, which is how
    /// the walk knows which directories not to descend into.
    fn next_level<O: ObjectSource>(
        &mut self,
        objects: &O,
        arrays: &BTreeSet<String>,
    ) -> Result<Option<Vec<String>>, FieldglassError> {
        let parents = if self.started {
            std::mem::take(&mut self.frontier)
        } else {
            self.started = true;
            vec![String::new()]
        };
        let mut next = Vec::new();
        for parent in parents {
            if arrays.contains(&parent) {
                continue;
            }
            self.listed += 1;
            if self.listed > MAX_LISTED_DIRECTORIES {
                return Err(FieldglassError::WrongLayout(format!(
                    "this store's hierarchy has more than {MAX_LISTED_DIRECTORIES} \
                     directories that are not arrays, so it is not being walked further"
                )));
            }
            // A key that ends in `/` is listed as a child of the directory
            // it names, and is that directory again: an object, not one
            // below it, so a key `/` is not walked into `/`, `//`, `///` and
            // so on to the cap (#2415).
            next.extend(
                objects
                    .list_children(&parent)?
                    .into_iter()
                    .filter(|key| key.ends_with('/') && key.len() > parent.len()),
            );
        }
        if next.is_empty() {
            return Ok(None);
        }
        self.frontier.clone_from(&next);
        Ok(Some(next))
    }
}

/// Prefetch owned keys, which is every batch this walk makes.
fn prefetch_keys<O: ObjectSource>(objects: &O, keys: &[String]) -> Result<(), FieldglassError> {
    let refs: Vec<&str> = keys.iter().map(String::as_str).collect();
    objects.prefetch(&refs)
}

/// A v2 node from the documents its directory, under `prefix`, holds.
fn v2_node(
    prefix: &str,
    held: HeldIn<'_>,
    zarray: Option<Value>,
    zattrs: Option<&Doc>,
    found: &mut Found,
) -> Node {
    let (attributes, unread) = zattrs_of(prefix, held, zarray.is_some(), zattrs, found);
    match zarray {
        Some(document) => Node::Array {
            document,
            attributes,
            unread,
            edition: 2,
        },
        None => Node::Group {
            attributes,
            unread,
            array_like: None,
        },
    }
}

/// The prefix of the directory a v2 metadata key sits in (`a/b/`, or `""`
/// at the root), and which document it is.
fn v2_split(key: &str) -> Option<(&str, &str)> {
    let file = key.rsplit('/').next().unwrap_or(key);
    matches!(file, ".zgroup" | ".zarray" | ".zattrs")
        .then(|| (&key[..key.len() - file.len()], file))
}

/// Which of a directory's three documents a v2 file name is.
fn v2_slot(file: &str) -> usize {
    match file {
        ".zgroup" => 0,
        ".zarray" => 1,
        _ => 2,
    }
}

/// The node of one v2 directory, under `prefix`, from the documents it
/// holds, with what a walk says of them pushed to `found`, each naming the
/// document as `held` says.
fn v2_dir_node(
    prefix: &str,
    held: HeldIn<'_>,
    zgroup: Option<Doc>,
    zarray: Option<Doc>,
    zattrs: Option<&Doc>,
    found: &mut Found,
) -> Node {
    // Each document read that writes Python's bare NaN or infinities: a
    // `.zgroup` beside a `.zarray` is not read (#2800). The node's name is
    // made only for a finding.
    let is_array = zarray.is_some();
    let read = [
        (zgroup.as_ref().filter(|_| zarray.is_none()), ".zgroup"),
        (zarray.as_ref(), ".zarray"),
        (zattrs, ".zattrs"),
    ];
    for (document, file) in read {
        if let Some(Ok(document)) = document {
            non_finite_found(
                document,
                None,
                || held.key(prefix, file),
                || node_name(prefix).into_owned(),
                is_array,
                found,
            );
        }
    }
    // A `.zarray` that is not JSON is still an array's, by its name, so the
    // node is left out (#2415), and a `.zgroup` beside it is not read, as
    // beside any `.zarray`. What is wrong in its `.zattrs` is still said.
    let (zgroup, zarray) = match (zgroup, zarray) {
        (_, Some(Err(why))) => {
            zattrs_of(prefix, held, true, zattrs, found);
            return unreadable(".zarray", &why);
        }
        (_, Some(Ok(zarray))) => (None, Some(zarray)),
        (Some(Err(why)), None) => {
            // A group whose `.zgroup` is not JSON is read as one whose
            // version is refused: listed without its attributes.
            let why = FieldglassError::Parse(format!("not JSON: {why}"));
            return refused_group(&why, &held.key(prefix, ".zgroup"), found);
        }
        (Some(Ok(zgroup)), None) => (Some(zgroup), None),
        (None, None) => (None, None),
    };
    v2_read_node(prefix, held, zgroup, zarray, zattrs, found)
}

/// The `zarr.metadata.json` finding of `document`, which `key` names, when
/// it writes Python's bare `NaN`, `Infinity` or `-Infinity` below its root,
/// the root's member `skip` left out, at the node `name` gives when it
/// `is_array` (#2800). `key` and `name` are called only for a finding, so a
/// document holding none allocates nothing here.
fn non_finite_found(
    document: &Value,
    skip: Option<&str>,
    key: impl FnOnce() -> DocKey,
    name: impl FnOnce() -> String,
    is_array: bool,
    found: &mut Found,
) {
    let counts = crate::json::non_finite_tokens(document, skip);
    if counts.iter().any(|&n| n > 0) && found.wants(&NON_FINITE_JSON) {
        let tokens: Vec<(&str, usize)> = crate::json::tokens_of(counts).collect();
        let name = name();
        let array = crate::rules::array_named(&name, is_array);
        found.push(crate::rules::non_finite_finding(&key(), array, &tokens));
    }
}

/// [`v2_dir_node`] of documents that are JSON, but for the `.zattrs`.
fn v2_read_node(
    prefix: &str,
    held: HeldIn<'_>,
    mut zgroup: Option<Value>,
    mut zarray: Option<Value>,
    zattrs: Option<&Doc>,
    found: &mut Found,
) -> Node {
    // The document that makes the node, `.zarray` before `.zgroup`, states
    // the edition (#2291). One that states none is read as 2, which its
    // file name fixes, and the finding says so (#2338).
    let stating = match (&mut zarray, &mut zgroup) {
        (Some(zarray), _) => Some((zarray, ".zarray", true)),
        (None, Some(zgroup)) => Some((zgroup, ".zgroup", false)),
        (None, None) => None,
    };
    let name = node_name(prefix);
    if let Some((document, file, is_array)) = stating
        && let Some(finding) = stated_edition(
            document,
            2,
            crate::rules::array_named(&name, is_array),
            || held.key(prefix, file),
        )
    {
        found.push(finding);
    }
    // A group's `.zgroup` is held to it as an array's `.zarray` is. The
    // root's is read as any group's (#2338).
    let refused = match (&zgroup, &zarray) {
        (Some(zgroup), None) => check_edition(zgroup, 2, ".zgroup").err(),
        _ => None,
    };
    match refused {
        Some(why) => refused_group(&why, &held.key(prefix, ".zgroup"), found),
        None => {
            if let Some(zarray) = &zarray {
                // As `present_fill_value` decides it, from the attributes
                // the node is read with: none unless `.zattrs` is an object.
                let names = match zattrs {
                    Some(Ok(Value::Object(attributes))) => Some(attributes.keys()),
                    _ => None,
                };
                let presented =
                    fill_is_presented(2, names.into_iter().flatten().map(String::as_str));
                let key = || held.key(prefix, ".zarray");
                fill_finding(zarray, 2, &name, &key, presented, found);
            }
            v2_node(prefix, held, zarray, zattrs, found)
        }
    }
}

/// The `zarr.metadata.fill-value` finding of the array `name` whose
/// document, `key`, states a `fill_value` that is no value of its data
/// type, or a bit pattern of another width (#2619), or, when it is
/// `presented` as the array's `_FillValue`, a number read as the zero it
/// rounds to, which then masks every stored zero (#2663). Made where the walk reads the document, so it names the
/// document as the walk's other findings do, an entry by its key as
/// written (#2511, #2577).
fn fill_finding(
    document: &Value,
    edition: u8,
    name: &str,
    key: &dyn Fn() -> DocKey,
    presented: bool,
    found: &mut Found,
) {
    // Only a finding met is counted, so the cap is asked after.
    if let Some(problem) = crate::metadata::fill_problem(document, edition)
        // A zero is the fill's value as v3 rounds it, and hides nothing
        // until it is a `_FillValue`.
        && (presented || !matches!(problem, crate::metadata::FillProblem::Zeroed { .. }))
        && found.wants(&crate::rules::FILL_VALUE)
    {
        found.push(crate::rules::fill_finding(
            &key(),
            crate::rules::array_named(name, true),
            &problem,
        ));
    }
}

/// A v2 directory's prefix, ordered as the name of the directory sorts
/// (`a` before `a-b`, as a walk of v2 metadata has always met them), and
/// then by the prefix itself, so `/` follows the root.
#[derive(Debug, PartialEq, Eq)]
struct DirPrefix(String);

impl DirPrefix {
    fn dir(&self) -> &str {
        self.0.strip_suffix('/').unwrap_or(&self.0)
    }
}

impl Ord for DirPrefix {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.dir()
            .cmp(other.dir())
            .then_with(|| self.0.cmp(&other.0))
    }
}

impl PartialOrd for DirPrefix {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

/// The nodes of a v2 store from its `(key, document)` pairs, with `found`
/// holding what the caller met before.
///
/// A directory under a prefix with an empty segment, `/t/` or `a//`, is
/// named without it, its documents and chunks read where they are (#2402),
/// and each document's key is a repair. Of directories that name one node,
/// the one [`ignored_prefixes`] keeps is read and the others are ignored,
/// each document with a finding. A directory below an array is ignored too,
/// as an array has no children. When the store was `walked`, not read from
/// `.zmetadata`, that is one renamed below an array ([`below_leaves`]), as
/// the walk never reaches one stored below it (#2380, #2415). From a
/// `.zmetadata` it is any listed below an array ([`listed_below_arrays`]).
fn v2_gather(
    documents: impl IntoIterator<Item = (String, Doc)>,
    mut found: Found,
    walked: bool,
) -> Walked {
    let mut dirs: BTreeMap<DirPrefix, [Option<Doc>; 3]> = BTreeMap::new();
    for (key, value) in documents {
        let Some((prefix, file)) = v2_split(&key) else {
            continue;
        };
        // A directory's documents usually arrive together, so its later ones
        // find it here and make no key only to drop it (the perf gate counts
        // it, #743).
        match dirs.last_entry() {
            Some(mut last) if last.key().0 == prefix => {
                last.get_mut()[v2_slot(file)] = Some(value);
            }
            _ => {
                dirs.entry(DirPrefix(prefix.to_string())).or_default()[v2_slot(file)] = Some(value);
            }
        }
    }
    let ignored = ignored_prefixes(dirs.iter().map(|(prefix, [zgroup, zarray, _])| {
        (prefix.0.as_str(), zgroup.is_some() || zarray.is_some())
    }));
    let read = dirs
        .iter()
        .filter(|(prefix, _)| !ignored.contains(&prefix.0));
    let below =
        if walked {
            below_leaves(read.map(|(prefix, [_, zarray, _])| {
                (prefix.0.as_str(), zarray.is_some().then_some(false))
            }))
        } else {
            listed_below_arrays(
                read.map(|(prefix, [_, zarray, _])| (prefix.0.as_str(), zarray.is_some())),
            )
            .into_iter()
            .map(|(prefix, array)| (prefix, (array, false)))
            .collect()
        };
    let mut nodes = BTreeMap::new();
    let mut prefixes = BTreeMap::new();
    // A document out of a `.zmetadata` is that entry, which its findings
    // name (#2577).
    let read_from = if walked {
        HeldIn::Store
    } else {
        HeldIn::Zmetadata
    };
    for (DirPrefix(prefix), [zgroup, zarray, zattrs]) in dirs {
        let held = [&zgroup, &zarray, &zattrs].map(Option::is_some);
        let files = || {
            V2_DOCS
                .iter()
                .zip(held)
                .filter_map(|(f, h)| h.then_some(*f))
        };
        let path = node_name(&prefix).into_owned();
        let passed = if ignored.contains(&prefix) {
            Passed::Taken
        } else if let Some((node, unread)) = below.get(&prefix) {
            Passed::Below(node, *unread)
        } else {
            Passed::Read
        };
        if passed.ignore(&prefix, files(), read_from, &mut found) {
            continue;
        }
        if zarray.is_none() && too_deep(&path) {
            for file in files() {
                deep_group(|| read_from.key(&prefix, file), &path, walked, &mut found);
            }
            continue;
        }
        rename(&prefix, read_from, files(), zarray.is_some(), &mut found);
        let node = v2_dir_node(
            &prefix,
            read_from,
            zgroup,
            zarray,
            zattrs.as_ref(),
            &mut found,
        );
        if !is_plain_prefix(&prefix) {
            prefixes.insert(path.clone(), prefix);
        }
        nodes.insert(path, node);
    }
    Walked {
        nodes,
        prefixes,
        found,
        consolidated: !walked,
    }
}

/// Not advertised API: shared with fieldglass-fetchplan.
///
/// Whether a walk reads the node in a directory, and if not, why.
#[doc(hidden)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Passed<'a> {
    /// Read.
    Read,
    /// Ignored: another directory names the same node, and is the one read
    /// ([`ignored_prefixes`]).
    Taken,
    /// Ignored: renamed, it is below the node named here, which a walk reads
    /// nothing below ([`below_leaves`]). `true` when that node is one whose
    /// `zarr.json` is not JSON, `false` when it is an array.
    Below(&'a str, bool),
}

impl Passed<'_> {
    /// For a directory under `prefix` holding `files`, push the finding for
    /// each that a walk ignores, and whether it ignores them. Each names the
    /// key as `held` says.
    fn ignore<'f>(
        self,
        prefix: &str,
        files: impl IntoIterator<Item = &'f str>,
        held: HeldIn<'_>,
        found: &mut Found,
    ) -> bool {
        if self == Passed::Read {
            return false;
        }
        let name = node_name(prefix);
        for file in files {
            if !found.wants(&KEY_PATH) {
                continue;
            }
            let key = format!("{prefix}{file}");
            let used = key_in(&name, file);
            let from = held.from();
            found.push(held.about(match self {
                Passed::Below(node, unread) => key_below(from, &key, &used, node, unread),
                _ => key_taken(from, &key, &used),
            }));
        }
        true
    }
}

/// Not advertised API: shared with fieldglass-fetchplan.
///
/// Where a walk read a node's documents, which decides what its findings
/// name as their `object` and how their message names the document.
#[doc(hidden)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum HeldIn<'a> {
    /// Each under its own store key, which a finding names.
    Store,
    /// In the store's `.zmetadata`, each under its store key. A finding
    /// names the `.zmetadata`, and the key in its message (#2577).
    Zmetadata,
    /// In a v3 root's `consolidated_metadata`, under this path as written
    /// there. A finding names the root's `zarr.json`, and the path in its
    /// message (#2511).
    Consolidated(&'a str),
}

impl HeldIn<'_> {
    /// The document `file` of the directory under `prefix`, as a finding
    /// names it.
    fn key(self, prefix: &str, file: &str) -> DocKey {
        match self {
            Self::Store => DocKey::Stored(format!("{prefix}{file}")),
            Self::Zmetadata => DocKey::Zmetadata(format!("{prefix}{file}")),
            Self::Consolidated(entry) => DocKey::Entry(entry.to_string()),
        }
    }

    /// What a finding about a key calls the keys it is one of: `the store
    /// key`, `the .zmetadata key`, `the consolidated_metadata key`.
    fn from(self) -> &'static str {
        match self {
            Self::Store => "store",
            Self::Zmetadata => V2_CONSOLIDATED,
            Self::Consolidated(_) => "consolidated_metadata",
        }
    }

    /// `finding`, about a key, naming the document that holds the key: the
    /// key itself when it is a store's.
    fn about(self, finding: fieldglass_core::Finding) -> fieldglass_core::Finding {
        match self {
            Self::Store => finding,
            Self::Zmetadata => finding.with_object(V2_CONSOLIDATED),
            Self::Consolidated(_) => finding.with_object(V3_ROOT),
        }
    }
}

/// The `from` key `key`, ignored because `used`, which it would be read as,
/// is below the node `node`: an array, or one whose `zarr.json` is not JSON
/// when `unread`. The root, `""`, is an array. The message says what `key`
/// is read as only when that is not `key` itself.
fn key_below(
    from: &str,
    key: &str,
    used: &str,
    node: &str,
    unread: bool,
) -> fieldglass_core::Finding {
    let why = if node.is_empty() {
        "the root, which is an array, and an array has no children".to_string()
    } else if unread {
        format!(
            "{node}, whose zarr.json is not JSON, so nothing under it is read",
            node = quoted(node)
        )
    } else {
        format!(
            "the array {node}, and an array has no children",
            node = quoted(node)
        )
    };
    // "Read as" only for a key that is read as another (#2511).
    let read_as = if key == used {
        String::new()
    } else {
        format!(" read as {},", quoted(used))
    };
    crate::rules::finding(
        &KEY_PATH,
        ReaderAction::Ignored,
        key,
        format!(
            "ignored the {from} key {key}:{read_as} it is below {why}",
            key = quoted(key),
        ),
    )
    .with_found(fieldglass_core::bare_text(key))
}

/// Not advertised API: shared with fieldglass-fetchplan.
///
/// Of the directories an unconsolidated walk reads, given as `(prefix,
/// leaf)` in the order it meets them, those that are below a leaf once
/// renamed ([`node_name`]): by prefix, the leaf's name and whether it is
/// unread. A leaf is a node the walk reads nothing below, `Some(false)` for
/// an array and `Some(true)` for a node whose `zarr.json` is not JSON. A walk
/// never reaches a directory stored below one (#2380), so only a renamed one
/// can be, such as `/t/u/` beside the array `t/` (#2415). The leaf named is
/// the shallowest. Empty, without a lookup, when every prefix is plain.
#[doc(hidden)]
pub fn below_leaves<'a, I>(dirs: I) -> BTreeMap<String, (String, bool)>
where
    I: IntoIterator<Item = (&'a str, Option<bool>)>,
    I::IntoIter: Clone,
{
    let dirs = dirs.into_iter();
    if dirs.clone().all(|(prefix, _)| is_plain_prefix(prefix)) {
        return BTreeMap::new();
    }
    // By name, the last given for each.
    let leaves: BTreeMap<std::borrow::Cow<'a, str>, bool> = dirs
        .clone()
        .filter_map(|(prefix, leaf)| Some((node_name(prefix), leaf?)))
        .collect();
    // The leaves below no other, each keyed by its name and a `/`, as `t/`.
    // A name has no empty segment, so every name below `t` begins with `t/`,
    // and the names that do sort together. The leaf a name is below, if
    // any, is then the last of these that sorts before the name: one lookup
    // per directory, where one for each ancestor costs the square of a deep
    // name's length (#2517). The root's key is `/`, which begins no name, so
    // the root is never named: it is no proper ancestor here, and a root
    // array is never descended into.
    let mut keyed: Vec<(String, &str, bool)> = leaves
        .iter()
        .map(|(name, unread)| (format!("{name}/"), name.as_ref(), *unread))
        .collect();
    keyed.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    // In that order what is below a leaf follows it, so a leaf is below
    // another when it is below the last one kept.
    let mut shallowest: Vec<(String, &str, bool)> = Vec::new();
    for leaf in keyed {
        if !shallowest
            .last()
            .is_some_and(|(kept, ..)| leaf.0.starts_with(kept.as_str()))
        {
            shallowest.push(leaf);
        }
    }
    let mut below = BTreeMap::new();
    for (prefix, _) in dirs {
        let name = node_name(prefix);
        let before = shallowest.partition_point(|(kept, ..)| kept.as_str() < name.as_ref());
        let leaf = before
            .checked_sub(1)
            .map(|at| &shallowest[at])
            .filter(|(kept, ..)| name.starts_with(kept.as_str()));
        if let Some((_, leaf, unread)) = leaf {
            below.insert(prefix.to_string(), ((*leaf).to_string(), *unread));
        }
    }
    below
}

/// Not advertised API: shared with fieldglass-fetchplan.
///
/// Of the directories a v2 `.zmetadata` lists and a walk reads, given as
/// `(prefix, holds a .zarray)` in the order of their names, those whose
/// node is below an array once renamed ([`node_name`]): by prefix, the
/// shallowest such array's name, or `""` when the root is an array. Unlike
/// [`below_leaves`], a plain prefix counts: a walk never reaches `t/u/`
/// below the array `t/`, but consolidated metadata lists it as plainly as
/// any other, and an array has no children (#2469 note 2). The v2 spec has
/// a group, never an array, at each of an array's ancestor paths. Empty,
/// without a lookup, when the root is no array and no node's name has a
/// `/`.
#[doc(hidden)]
pub fn listed_below_arrays<'a, I>(dirs: I) -> BTreeMap<String, String>
where
    I: IntoIterator<Item = (&'a str, bool)>,
    I::IntoIter: Clone,
{
    let dirs = dirs.into_iter();
    // The root's documents are under `""`, or under `/` when a walk reads
    // those as the root's.
    let at_root = |prefix: &str| prefix.bytes().all(|b| b == b'/');
    let root_array = dirs.clone().any(|(prefix, array)| array && at_root(prefix));
    let nested = |prefix: &str| prefix.trim_end_matches('/').contains('/');
    if !root_array && !dirs.clone().any(|(prefix, _)| nested(prefix)) {
        return BTreeMap::new();
    }
    let arrays: BTreeSet<std::borrow::Cow<'a, str>> = dirs
        .clone()
        .filter(|(prefix, array)| *array && !at_root(prefix))
        .map(|(prefix, _)| node_name(prefix))
        .collect();
    let mut below = BTreeMap::new();
    for (prefix, _) in dirs {
        if at_root(prefix) {
            continue;
        }
        let array = if root_array {
            String::new()
        } else {
            let name = node_name(prefix);
            match array_above(&name, |above| arrays.contains(above)) {
                Some(above) => above.to_string(),
                None => continue,
            }
        };
        below.insert(prefix.to_string(), array);
    }
    below
}

/// Whether a directory's `prefix` is its name and a `/`, or the root's `""`.
fn is_plain_prefix(prefix: &str) -> bool {
    prefix.is_empty() || prefix.strip_suffix('/').is_some_and(is_plain)
}

/// Not advertised API: shared with fieldglass-fetchplan.
///
/// Of directories, given as `(prefix, holds a node document)`, the prefixes a walk ignores because another names the
/// same node once empty segments are dropped ([`node_name`], #2402). The one
/// read is the one that holds a node's document (a `.zarray`, `.zgroup` or
/// `zarr.json`) rather than only a `.zattrs`, then a plain prefix, then the
/// first given: a v3 walk gives them level by level, a v2 store or
/// consolidated metadata in the order of their names. Empty, without a
/// lookup, when every prefix is plain.
#[doc(hidden)]
pub fn ignored_prefixes<'a, I>(dirs: I) -> BTreeSet<String>
where
    I: IntoIterator<Item = (&'a str, bool)>,
    I::IntoIter: Clone,
{
    let dirs = dirs.into_iter();
    if dirs.clone().all(|(prefix, _)| is_plain_prefix(prefix)) {
        return BTreeSet::new();
    }
    // By name: the rank and prefix of the one kept so far.
    let mut kept: BTreeMap<std::borrow::Cow<'a, str>, ((bool, bool), &'a str)> = BTreeMap::new();
    let mut ignored = BTreeSet::new();
    for (prefix, node) in dirs {
        let rank = (node, is_plain_prefix(prefix));
        match kept.entry(node_name(prefix)) {
            std::collections::btree_map::Entry::Vacant(slot) => {
                slot.insert((rank, prefix));
            }
            std::collections::btree_map::Entry::Occupied(mut slot) => {
                let (held, earlier) = *slot.get();
                if rank > held {
                    ignored.insert(earlier.to_string());
                    slot.insert((rank, prefix));
                } else {
                    ignored.insert(prefix.to_string());
                }
            }
        }
    }
    ignored
}

/// Every node of a consolidated v2 store, out of its `.zmetadata`.
fn v2_consolidated_nodes(zmetadata: Value) -> Result<Walked, FieldglassError> {
    let mut found = Found::default();
    let entries = v2_consolidated_entries(zmetadata, &mut found)?;
    let entries = entries.into_iter().map(|(key, value)| (key, Ok(value)));
    Ok(v2_gather(entries, found, false))
}

/// The documents a `.zmetadata` holds, by the store key each is read as,
/// with what is said of the document and its keys pushed to `found`.
///
/// The document's `zarr_consolidated_format` is held to the one version
/// zarr-python defines, 1, by #1061's rule: 0 is no version, and damaged,
/// and one above 1 may be a newer one, and is not read (#2291). One that is
/// absent is read as 1, with a note in the repairs. zarr 2.18.3 refuses any
/// value but 1, absent included; zarr-python 3.3.0 does not read the field.
///
/// A key here is a store key: zarr-python 2.18.3's `consolidate_metadata`
/// copies each metadata key of the store as it is
/// (`zarr/convenience.py`, `{key: json_loads(store[key]) for key in store
/// if is_zarr_key(key)}`). So a key with a leading `/` or an empty segment
/// is renamed by [`v2_gather`] as a listed one is, and its node's chunks are
/// at the prefix it was stored under (#2402). A key of only slashes names
/// no node and is ignored with a finding here.
fn v2_consolidated_entries(
    mut zmetadata: Value,
    found: &mut Found,
) -> Result<BTreeMap<String, Value>, FieldglassError> {
    // Absent, it is read as 1, the one version there is, and the repair is
    // noted: the key is `.zmetadata`, so the document's kind is not in doubt.
    let absent = zmetadata.get("zarr_consolidated_format").is_none();
    match stated_version(&zmetadata, "zarr_consolidated_format") {
        Err(_) if absent => {}
        Err(e) => return Err(e),
        Ok((1, _)) => {}
        Ok((0, _)) => {
            return Err(FieldglassError::Parse(
                ".zmetadata states zarr_consolidated_format 0, which is no version of it"
                    .to_string(),
            ));
        }
        Ok((_, shown)) => {
            return Err(FieldglassError::UnsupportedSection(format!(
                ".zmetadata states zarr_consolidated_format {shown}; only 1 is read"
            )));
        }
    }
    // Taken, not copied: a store's whole hierarchy can be in it.
    let entries = zmetadata
        .get_mut("metadata")
        .and_then(Value::as_object_mut)
        .map(std::mem::take)
        .ok_or_else(|| {
            FieldglassError::Parse(".zmetadata holds no `metadata` object".to_string())
        })?;
    if absent {
        found.push(
            crate::rules::finding(
                &CONSOLIDATED_FORMAT,
                ReaderAction::Repaired,
                ".zmetadata",
                "\".zmetadata\" states no zarr_consolidated_format; read as 1, the only version",
            )
            .with_expected("1")
            .with_used("1"),
        );
    }
    let mut documents = BTreeMap::new();
    for (key, value) in entries {
        if !key.is_empty() && key.bytes().all(|b| b == b'/') {
            found.push(
                crate::rules::finding(
                    &KEY_PATH,
                    ReaderAction::Ignored,
                    V2_CONSOLIDATED,
                    format!(
                        "ignored the .zmetadata key {key}: it names no node of its own",
                        key = quoted(&key)
                    ),
                )
                .with_found(fieldglass_core::bare_text(&key)),
            );
            continue;
        }
        documents.insert(key, value);
    }
    Ok(documents)
}

/// Every node of an unconsolidated v2 store, found by descending it.
///
/// One level at a time through [`Walk`], so a directory that turned out to be
/// an array is never listed and its chunk keys are never enumerated. The three
/// documents a directory may hold are asked for rather than looked for: an
/// absent key is `Ok(None)` on this seam, so three speculative gets in one
/// batch cost a remote store less than a listing would.
fn v2_listed_nodes<O: ObjectSource>(objects: &O) -> Result<Walked, FieldglassError> {
    let mut documents = Vec::new();
    let mut arrays = BTreeSet::new();
    // The root's own documents are already in the `ROOT_KEYS` batch `open`
    // made, so this level costs a remote store nothing.
    read_v2_level(objects, &[String::new()], &mut documents, &mut arrays)?;
    let mut walk = Walk::new();
    while let Some(dirs) = walk.next_level(objects, &arrays)? {
        read_v2_level(objects, &dirs, &mut documents, &mut arrays)?;
    }
    Ok(v2_gather(documents, Found::default(), true))
}

/// The metadata documents of every directory in one level, in one batch.
///
/// `arrays` gains the prefixes of the directories that hold a `.zarray`, so [`Walk`] knows
/// which of them not to descend into; the tree itself is built from
/// `documents` by [`v2_gather`], which is the one place that reads them.
fn read_v2_level<O: ObjectSource>(
    objects: &O,
    dirs: &[String],
    documents: &mut Vec<(String, Doc)>,
    arrays: &mut BTreeSet<String>,
) -> Result<(), FieldglassError> {
    let keys: Vec<String> = dirs
        .iter()
        .flat_map(|dir| V2_DOCS.iter().map(move |doc| format!("{dir}{doc}")))
        .collect();
    prefetch_keys(objects, &keys)?;
    let mut owed = Vec::new();
    for (dir, chunk) in dirs.iter().zip(keys.chunks(V2_DOCS.len())) {
        let mut node = false;
        let mut held = false;
        let mut no_zattrs = None;
        for key in chunk {
            // The root's documents are the store's, so one that is not
            // JSON fails it; any other is its node's (#2415).
            let value = if dir.is_empty() {
                document(objects, key)?.map(Ok)
            } else {
                node_document(objects, key)?
            };
            let Some(value) = value else {
                if key.ends_with(".zattrs") {
                    no_zattrs = Some(key.as_str());
                }
                continue;
            };
            if key.ends_with(".zarray") {
                arrays.insert(dir.clone());
            }
            node |= key.ends_with(".zarray") || key.ends_with(".zgroup");
            held = true;
            documents.push((key.clone(), value));
        }
        // A group past the depth limit: `v2_gather` reads a directory that
        // holds any document and no `.zarray` as one.
        if held && walk_stops_at(dir, None) {
            arrays.insert(dir.clone());
        }
        // A node's `.zattrs` holds its dimension names and CF attributes
        // (`scale_factor`, `_FillValue`), so a source that was never given it
        // would open the node without them and show packed values unscaled.
        // Absent, it is a node with no attributes; never given, it is refused
        // (#1124). Asked only when the document did not come back, so a store
        // that holds it pays nothing here.
        if let (true, Some(zattrs)) = (node, no_zattrs) {
            owed.extend(objects.unfetched(&[zattrs]));
        }
    }
    // The keys as data, so a host fetches them and opens again (#1171). One
    // the store does not hold is given as absent (a 404).
    if !owed.is_empty() {
        return Err(FieldglassError::not_fetched(owed));
    }
    Ok(())
}

/// The group a node sits in: `a/b` for `a/b/c`, the root for `a`.
fn parent(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(parent, _)| parent)
}

/// A node's own name: its last path segment.
fn leaf(path: &str) -> &str {
    path.rsplit_once('/').map_or(path, |(_, leaf)| leaf)
}

/// An array [`describe`]d, its axes not yet named.
struct Described {
    /// Its name, path-qualified. The root array's is a leaf, whose group is
    /// the root's, as for the path it had.
    path: String,
    /// With no dimensions yet.
    description: ArrayDescription,
    /// The name its metadata gives each axis, if any.
    stated: Vec<Option<String>>,
    meta: ArrayMetadata,
    presented_fill: bool,
    /// Why its attributes were not read.
    unread: Option<String>,
    prefix: Box<str>,
    consolidated: bool,
    edition: u8,
}

/// The allocator of anonymous axes of the group at `home`, made the first
/// time the group needs one.
fn phony_of<'p>(
    phony: &'p mut BTreeMap<String, PhonyDimensions>,
    home: &str,
) -> &'p mut PhonyDimensions {
    if !phony.contains_key(home) {
        phony.insert(home.to_string(), PhonyDimensions::default());
    }
    phony.get_mut(home).expect("made above")
}

/// The first axis, in axis order, whose stated dimension the group, a
/// coordinate of it, or an earlier axis of the array gives another length,
/// as the note's clause; `None` when every stated name fits.
///
/// `dimensions` are the group's so far; `later` the arrays still to be
/// named, in path order, among which a coordinate not yet named is found
/// by its path. Allocates nothing for an array whose names fit: the earlier
/// axes are searched, as an array has few.
///
/// Over a kerchunk reference (`unlimited`, #2694, #2746) an axis of any
/// length fits its dimension, a coordinate's as any other's:
/// [`raise_dimensions`] then gives the dimension the longest. Only one
/// dimension named for two axes of different lengths is a clash there. Two
/// axes of one name are on one group's dimension, the nearest that declares
/// it ([`resolve_reference_dimensions`]).
fn clash_of(
    stated: &[Option<String>],
    shape: &[u64],
    dimensions: &[Dimension],
    home: &str,
    later: &[Described],
    unlimited: bool,
) -> Option<String> {
    for (axis, (name, &length)) in stated.iter().zip(shape).enumerate() {
        let Some(name) = name.as_deref() else {
            continue;
        };
        if !unlimited
            && let Some(given) = dimensions
                .iter()
                .find(|d| d.name == name)
                .map(|d| d.length)
                .or_else(|| coordinate_length(later, home, name))
        {
            if given != length {
                return Some(fieldglass_core::array::axis_length_clause(
                    name, given, length,
                ));
            }
            continue;
        }
        let first = stated[..axis]
            .iter()
            .zip(shape)
            .find(|(n, _)| n.as_deref() == Some(name))
            .map(|(_, l)| *l);
        if let Some(first) = first
            && first != length
        {
            return Some(format!(
                "it names its dimension {} for axes of {first} and {length} values",
                quoted(name)
            ));
        }
    }
    None
}

/// Over a kerchunk reference, the arrays to list under another name than
/// their path: each whose last segment has netCDF-C's `_nc4_non_coord_`
/// ([`without_non_coord_prefix`]), by its path, with the name without it,
/// as netCDF-C and a direct read of the file list it (#2768). kerchunk
/// 0.2.10 keeps each HDF5 name, and netCDF-C stores a variable named like a
/// dimension it is not the coordinate variable of under that prefix, as the
/// dimension's scale has the name.
///
/// An array keeps its path when the store has another array, or a node
/// that may be one, at the shorter name, as the direct read keeps it when
/// the group has another variable of that name. It also keeps it when its
/// first axis states the shorter name, the path kerchunk names its own
/// group's dimension of that name by (#2833). netCDF-C makes a variable
/// whose first dimension is its group's dimension of its own name that
/// dimension's coordinate variable, at any rank, and never stores one under
/// the prefix. So such an array comes from another writer, with a scale of
/// the shorter name beside it, and kerchunk 0.2.10 drops a dimension scale
/// with no chunk allocated (`kerchunk/hdf.py`: `if
/// h5py.h5ds.is_scale(h5obj.id) and not cinfo: return`), a coordinate
/// variable that was never written among them. The reference cannot say
/// whether the scale was a variable, so the prefix stays.
///
/// Otherwise no array at the shorter name is read as a pure dimension
/// there, the scale netCDF-C moved the name away from, as kerchunk writes
/// no array for one. Allocates nothing for a store with no name that has
/// the prefix.
fn non_coord_names(nodes: &BTreeMap<String, Node>) -> BTreeMap<String, String> {
    let mut renamed = BTreeMap::new();
    for (path, node) in nodes {
        let Node::Array {
            document,
            attributes,
            edition,
            ..
        } = node
        else {
            continue;
        };
        let Some(name) = without_non_coord_prefix(path) else {
            continue;
        };
        let taken = matches!(
            nodes.get(&name),
            Some(Node::Array { .. } | Node::Unreadable { .. })
        );
        let rank = document
            .get("shape")
            .and_then(Value::as_array)
            .map(Vec::len);
        let first = rank
            .and_then(|rank| stated_list(document, attributes, *edition, rank))
            .and_then(<[Value]>::first)
            .and_then(stated_name);
        if !taken && first != Some(name.as_str()) {
            renamed.insert(path.clone(), name);
        }
    }
    renamed
}

/// Over a kerchunk reference, the axes kerchunk named for want of a
/// dimension, read as unnamed (#2746).
///
/// kerchunk 0.2.10 names an axis of an HDF5 dataset with no dimension scale
/// attached `phony_dim_{axis}`, after its position in the dataset
/// (`kerchunk/hdf.py`, `_get_array_dims`), and copies none of the
/// attributes that say whether a scale is attached (`DIMENSION_LIST`,
/// `REFERENCE_LIST`, `CLASS`, `NAME`, `_Netcdf4Dimid`,
/// `_Netcdf4Coordinates`). So the name is the only trace left, and it gives
/// the axis's position and nothing else: the first axis of every such
/// dataset of a group is `phony_dim_0`, whatever its length. In HDF5 an
/// axis with no scale attached shares a dimension with nothing.
///
/// A file can also name a real dimension `phony_dim_N`: netCDF-C, nccopy
/// and xarray do when they convert an HDF5 file with no dimension scales.
/// So a group proves such a name real when an array of it states the name
/// on an axis other than `N`, which kerchunk never does, or is itself
/// named after it, as a dimension scale is. A proof in another group
/// proves nothing here: kerchunk writes a bare `phony_dim_0` in `g` both
/// for its placeholder and for an axis on a root scale of that name, and
/// the reference cannot tell the two apart. An axis `N` named
/// `phony_dim_N` keeps a name its group proves real, and is read as
/// unnamed otherwise, to be named by extent ([`named`]) as the anonymous
/// axes of a direct read are.
///
/// A name stated on another axis is the file's own, and proves the name at
/// any length: a placeholder of another length is on it all the same, and
/// [`raise_dimensions`] gives the dimension the longest, as for any
/// dimension over a reference (#2694). A proof only by an array named
/// after the dimension proves it at that array's length, as kerchunk also
/// names a dataset's axis `phony_dim_0` when the dataset has no scale and
/// sits beside a scale of that name: an axis of another length is then a
/// placeholder. That proof too is at any length when the array's chunk is
/// longer than it, which libhdf5 allows only on an unlimited dimension,
/// whose arrays may hold any number of records. Allocates nothing for a
/// reference that states no `phony_dim_` name.
fn unname_kerchunk_placeholders(described: &mut [Described]) {
    // The names each group proves real, by group.
    let mut real: BTreeMap<&str, BTreeMap<&str, Proof>> = BTreeMap::new();
    for d in described.iter() {
        let grid = d.meta.grid();
        let axes = grid.shape().iter().zip(grid.chunk_shape());
        for (axis, (name, (&length, &chunk))) in d.stated.iter().zip(axes).enumerate() {
            let Some(name) = name.as_deref() else {
                continue;
            };
            if name.starts_with("phony_dim_")
                && (!is_kerchunk_placeholder(name, axis) || leaf(&d.path) == name)
            {
                let proof = real
                    .entry(parent(&d.path))
                    .or_default()
                    .entry(name)
                    .or_default();
                proof.lengths.insert(length);
                proof.any_length |= !is_kerchunk_placeholder(name, axis) || chunk > length;
            }
        }
    }
    // Which axes to unname, found first, as `real` borrows the names.
    let mut unnamed: Vec<(usize, usize)> = Vec::new();
    for (index, d) in described.iter().enumerate() {
        let shape = d.meta.grid().shape();
        for (axis, (name, length)) in d.stated.iter().zip(shape).enumerate() {
            let Some(name) = name.as_deref() else {
                continue;
            };
            let proven = || {
                real.get(parent(&d.path))
                    .and_then(|names| names.get(name))
                    .is_some_and(|proof| proof.any_length || proof.lengths.contains(length))
            };
            if is_kerchunk_placeholder(name, axis) && !proven() {
                unnamed.push((index, axis));
            }
        }
    }
    for (index, axis) in unnamed {
        described[index].stated[axis] = None;
    }
}

/// What a group's arrays prove of a `phony_dim_N` they name as a real
/// dimension ([`unname_kerchunk_placeholders`]).
#[derive(Default)]
struct Proof {
    /// The lengths of the axes that prove it.
    lengths: BTreeSet<u64>,
    /// Whether it is proven at any length: stated on another axis than its
    /// number, or by an axis whose chunk is longer than it.
    any_length: bool,
}

/// Whether `name` is the one kerchunk gives axis `axis` of a dataset with
/// no dimension scale: `phony_dim_{axis}`, the number as `format!` writes
/// it, so not `phony_dim_01` or `phony_dim_+1`.
fn is_kerchunk_placeholder(name: &str, axis: usize) -> bool {
    name.strip_prefix("phony_dim_")
        .is_some_and(|n| n.parse::<usize>() == Ok(axis) && n.len() == decimal_digits(axis))
}

/// How many digits `n` has, written in decimal.
fn decimal_digits(n: usize) -> usize {
    n.checked_ilog10().map_or(1, |d| d as usize + 1)
}

/// Over a kerchunk reference, the axes after the first of each array that
/// kerchunk named after itself as a dimension scale, read as unnamed
/// (#2802), by the array's position in `described` and the axis, in that
/// order. [`name_self_named_axes`] names them once every name is found in
/// its group.
///
/// netCDF-C writes a coordinate variable of more than one dimension, such
/// as `lat(lat, lon)` or `station(station, nv)`, as an HDF5 dimension scale
/// of that rank. libhdf5 attaches no scale to a scale, so no axis of it has
/// one, and kerchunk 0.2.10 names every axis of a scale after the scale's
/// own HDF5 path less its leading `/` (`kerchunk/hdf.py`,
/// `_get_array_dims`: `elif h5py.h5ds.is_scale(dset.id):
/// dims.append(dset.name[1:])`). It drops `_Netcdf4Coordinates`, which
/// names the rest. So `lat` states `["lat", "lat"]`, and `g/lat` in the
/// group `g` states `["g/lat", "g/lat"]`. The first axis is the scale's own
/// dimension; the later ones are not.
///
/// An array is read as named so when it has more than one axis and every
/// axis states its own path, exactly as kerchunk writes it: `g/lat` stating
/// a bare `["lat", "lat"]` is not. An array that names another dimension
/// twice, such as `b` stating `["t", "t"]`, is not either, and is read as
/// stated, a clash when the two lengths differ ([`clash_of`]). Allocates
/// nothing for a reference with no such array.
fn unname_self_named_axes(described: &mut [Described]) -> Vec<(usize, usize)> {
    let mut unnamed = Vec::new();
    for (index, d) in described.iter_mut().enumerate() {
        let own = d.path.as_str();
        if d.stated.iter().all(|n| n.as_deref() == Some(own)) {
            for (axis, name) in d.stated.iter_mut().enumerate().skip(1) {
                *name = None;
                unnamed.push((index, axis));
            }
        }
    }
    unnamed
}

/// Names the axes [`unname_self_named_axes`] read as unnamed, `unnamed` in
/// its order, each as netCDF-C puts an axis with no scale: on the
/// dimension of its array's group that has its length (#2802). That is a
/// dimension of the group, which any array of the reference may be on, or
/// one of an enclosing group that an array of the group is on, which
/// `elsewhere` then names for the axis. Its length
/// is that of its longest axis, as over any reference (#2694); an array
/// whose stated names clash gives none.
///
/// The reference cannot say which dimension `_Netcdf4Coordinates` named,
/// so an axis takes one only when exactly one dimension of the group has
/// its length, other than those the array's other axes are on. So beside a
/// `lon` of 4, `lat(lat, lat)` of 3 x 4 is on `(lat, lon)`, and so is one of
/// 3 x 3 beside a `lon` of 3. Otherwise an axis of the first axis's length
/// keeps the array's own name, as it was stated and read before, and an
/// axis of another length is left unnamed, to be named by extent
/// ([`named`]) as any anonymous axis is. netCDF-C leaves out no dimension,
/// but kerchunk leaves out a dimension no variable other than the scale is
/// on, such as `nv` under `station(station, nv)` alone, as it writes no
/// array for a scale that holds no data.
///
/// Returns the axes it put on a dimension by length alone, those that kept
/// the array's own name where more than one dimension has their length,
/// and those it left unnamed, each of which has a
/// `zarr.reference.scale-axis` finding: the reference cannot tell this
/// scale from an array that really repeats its own name, such as
/// `t(t, t)`, nor one dimension of the length from another the file meant,
/// so a choice may be wrong, and where the reference was read as a clash
/// before, the finding is what says so now. Only an axis that keeps the
/// array's own name where no dimension has its length has none, as the
/// reference offers nothing else.
///
/// One pass over every axis, and one lookup per axis named here, so the
/// cost is linear in the axes of the reference. Allocates nothing when
/// `unnamed` is empty.
fn name_self_named_axes(
    described: &mut [Described],
    unnamed: &[(usize, usize)],
    elsewhere: &mut Elsewhere,
) -> Vec<Guessed> {
    let mut guessed = Vec::new();
    if unnamed.is_empty() {
        return guessed;
    }
    // The axis each one takes: its name and the group that declares it.
    let mut taken: Vec<(usize, usize, String, String)> = Vec::new();
    {
        let homes: HashSet<&str> = unnamed
            .iter()
            .map(|&(index, _)| parent(&described[index].path))
            .collect();
        // Each dimension, by its group and name, with its longest axis; and
        // the dimensions offered to each group in `homes`.
        let mut longest: HashMap<(&str, &str), u64> = HashMap::new();
        let mut on: HashSet<(&str, &str, &str)> = HashSet::new();
        for d in described.iter() {
            let home = parent(&d.path);
            let shape = d.meta.grid().shape();
            if clash_of(&d.stated, shape, &[], home, &[], true).is_some() {
                continue;
            }
            let there = elsewhere.get(&d.path).map_or(&[][..], Vec::as_slice);
            for (axis, (name, &length)) in d.stated.iter().zip(shape).enumerate() {
                let Some(name) = name.as_deref() else {
                    continue;
                };
                let group = home_of(there, axis, home);
                let held = longest.entry((group, name)).or_insert(0);
                *held = (*held).max(length);
                // A dimension is its own group's, and an enclosing group's
                // is offered to each group an array of which is on it.
                for of in [group, home] {
                    if homes.contains(of) {
                        on.insert((of, group, name));
                    }
                }
            }
        }
        let mut by_length: HashMap<(&str, u64), Vec<(&str, &str)>> = HashMap::new();
        for (home, group, name) in on {
            by_length
                .entry((home, longest[&(group, name)]))
                .or_default()
                .push((group, name));
        }
        // The dimensions the array's axes are on, with those this gives
        // its earlier axes.
        let mut used: HashSet<(&str, &str)> = HashSet::new();
        let mut current = None;
        for &(index, axis) in unnamed {
            let d = &described[index];
            let home = parent(&d.path);
            let shape = d.meta.grid().shape();
            let there = elsewhere.get(&d.path).map_or(&[][..], Vec::as_slice);
            if current != Some(index) {
                current = Some(index);
                used.clear();
                for (axis, name) in d.stated.iter().enumerate() {
                    if let Some(name) = name.as_deref() {
                        used.insert((home_of(there, axis, home), name));
                    }
                }
            }
            let mut fit = by_length
                .get(&(home, shape[axis]))
                .into_iter()
                .flatten()
                .filter(|dim| !used.contains(*dim));
            let chosen = match (fit.next(), fit.next()) {
                (Some(&only), None) => {
                    guessed.push((index, axis, Guess::Chosen(qualified(only))));
                    Some(only)
                }
                // The array's own name, on the first axis, as stated: with
                // a finding where some dimension has the length, silent
                // where none does.
                (several, _) if shape[axis] == shape[0] => {
                    let own = d.stated[0]
                        .as_deref()
                        .map(|name| (home_of(there, 0, home), name));
                    if let (Some(own), Some(_)) = (own, several) {
                        guessed.push((index, axis, Guess::Kept(qualified(own))));
                    }
                    own
                }
                (several, _) => {
                    let several = several.is_some();
                    guessed.push((index, axis, Guess::Unnamed { several }));
                    None
                }
            };
            if let Some((group, name)) = chosen {
                used.insert((group, name));
                taken.push((index, axis, name.to_string(), group.to_string()));
            }
        }
    }
    for (index, axis, name, group) in taken {
        let d = &mut described[index];
        if group != parent(&d.path) {
            elsewhere
                .entry(d.path.clone())
                .or_default()
                .push((axis, group));
        }
        d.stated[axis] = Some(name);
    }
    guessed
}

/// An axis [`name_self_named_axes`] named by length alone, kept on the
/// array's own name, or left unnamed: the array's position in `described`,
/// the axis, and how it was read.
type Guessed = (usize, usize, Guess);

/// How [`name_self_named_axes`] read an axis, each dimension named by its
/// path in the tree.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Guess {
    /// On the one dimension of its length that fits.
    Chosen(String),
    /// On the array's own dimension, as more than one fits.
    Kept(String),
    /// Unnamed, as more than one fits (`several`) or none does.
    Unnamed {
        /// More than one dimension fits.
        several: bool,
    },
}

/// The dimension `name` of the group `group`, named by its path in the
/// tree.
fn qualified((group, name): (&str, &str)) -> String {
    if group.is_empty() {
        name.to_string()
    } else {
        format!("{group}/{name}")
    }
}

/// Over a kerchunk reference, the group that declares the dimension each
/// stated name is, when it is not the array's own (#2751).
///
/// kerchunk 0.2.10 names an axis with a dimension scale attached after the
/// scale's HDF5 path less its leading `/`, and a scale after its own
/// (`kerchunk/hdf.py`, `_get_array_dims`). So a variable in the group `g`
/// on the root's `t` states `t`, and one on `g`'s `y` states `g/y`, as does
/// a variable of `g/h` on it. netCDF-C finds an attached scale in the
/// variable's own group or the nearest enclosing one
/// (`libhdf5/hdf5open.c`, `rec_match_dimscales`), and a dimension name in
/// the group it is asked in, then in each parent, a name that starts with
/// `/` being a full path (`libsrc4/nc4dim.c`, `NC4_inq_dimid`).
///
/// So a name with a `/` is a path from the root:
/// `g/y` is the dimension `y` of `g`, when `g` is the array's own group or
/// encloses it, the only groups netCDF-C finds a scale in. Otherwise it is
/// a name like any other. A name without one is the dimension of the
/// nearest group, the array's own first, that declares it: by a path, or
/// by the name alone in an array of that group that no group above it
/// declares, the root's names always. One that no group declares is its
/// own group's, as a group's dimensions are read from a store that is not
/// a reference. So is one whose nearest declaring group gives it another
/// length than the array's group does, unless an axis on that group's
/// dimension, or on the name alone in any group, can grow
/// ([`Extent::fits`], #2776): a reference to a Zarr store then reads as
/// the store read as a directory does, and a NetCDF-4 variable on an
/// unlimited dimension still finds it. The group's arrays decide this
/// together, so each of them finds the name where the tree does. An
/// enclosing group is read before the groups inside it, so the answer does
/// not hang on the order of the arrays.
///
/// The tree finds a dimension by name in the nearest group that has it, so
/// it cannot name a path's dimension past a nearer group that declares the
/// same name: such a path is kept as stated, a name of the array's own
/// group, as before #2751. So is a path that spells the tree path of a
/// name another array states with a `/` that is no path, such as the
/// root's `g/y`, so that no two dimensions share a path in the tree.
///
/// The stated name becomes the dimension's name in its group (`y`). The
/// axes whose group is not the array's own are returned by the array's
/// path, each with that group's path; an array with none is not listed.
/// Allocates nothing for a reference with no array below the root.
fn resolve_reference_dimensions(described: &mut [Described]) -> Elsewhere {
    let mut elsewhere = Elsewhere::new();
    if described.iter().all(|d| parent(&d.path).is_empty()) {
        return elsewhere;
    }
    let mut groups = GroupChain::default();
    let homes: Vec<usize> = described
        .iter()
        .map(|d| groups.id(parent(&d.path)))
        .collect();
    // A name with a `/` that is no path is a name of its own group, whose
    // path in the tree a path may spell too: such a path is read as stated,
    // as before #2751, so two dimensions never share one path in the tree.
    let mut named_so: HashSet<String> = HashSet::new();
    for d in described.iter() {
        let home = parent(&d.path);
        for name in d.stated.iter().flatten() {
            if name.contains('/') && path_form(name, home).is_none() {
                named_so.insert(if home.is_empty() {
                    name.clone()
                } else {
                    format!("{home}/{name}")
                });
            }
        }
    }
    let spelled = |name: &str| !named_so.is_empty() && named_so.contains(name);
    // The names each group declares, by group, with the extent of the axes
    // a path gives them: those given by a path first, as a name alone looks
    // for them in its own group. And the extent of the axes each group
    // states a name alone for (#2776).
    let mut declared: Vec<HashMap<String, Extent>> = vec![HashMap::new(); groups.paths.len()];
    let mut alone: Vec<HashMap<String, Extent>> = vec![HashMap::new(); groups.paths.len()];
    // The names alone that an axis in any group can grow on, its chunk
    // longer than it: on a NetCDF-4 unlimited dimension, every variable of
    // whatever group may hold any number of records, so one that can grow
    // says so for all of them, whichever group it is in (#2776).
    let mut growing: HashSet<&str> = HashSet::new();
    for (d, &own) in described.iter().zip(&homes) {
        let grid = d.meta.grid();
        let axes = grid.shape().iter().zip(grid.chunk_shape());
        for (name, (&length, &chunk)) in d.stated.iter().zip(axes) {
            let Some(name) = name.as_deref() else {
                continue;
            };
            let (group, name) = match path_form(name, parent(&d.path)) {
                Some((group, leaf)) if !spelled(name) => (&mut declared[groups.ids[group]], leaf),
                Some(_) => continue,
                None => {
                    if chunk > length {
                        growing.insert(name);
                    }
                    (&mut alone[own], name)
                }
            };
            let extent = match group.get_mut(name) {
                Some(extent) => extent,
                None => group.entry(name.to_string()).or_default(),
            };
            extent.add(length, chunk);
        }
    }
    // Then the names alone each group declares, the groups nearer the root
    // first: one no group above declares, or whose nearest declaring group
    // gives it another length (#2776). Found for every array of a group
    // before any path is read, so a path such a name hides is hidden
    // whichever array sorts first.
    let mut order: Vec<usize> = (0..described.len()).collect();
    order.sort_by_key(|&i| depth(parent(&described[i].path)));
    for &i in &order {
        let own = homes[i];
        let d = &described[i];
        for name in d.stated.iter().flatten() {
            if path_form(name, parent(&d.path)).is_some() || declared[own].contains_key(name) {
                continue;
            }
            let inherits = groups
                .from(own)
                .skip(1)
                .find(|&g| declared[g].contains_key(name))
                .is_some_and(|g| {
                    let mut above = declared[g][name];
                    if let Some(there) = alone[g].get(name) {
                        above.join(there);
                    }
                    growing.contains(name.as_str()) || alone[own][name].fits(&above)
                });
            if !inherits {
                declared[own].insert(name.clone(), Extent::default());
            }
        }
    }
    // Then each axis is found in the group that declares it.
    for i in order {
        let own = homes[i];
        let d = &mut described[i];
        for (axis, stated) in d.stated.iter_mut().enumerate() {
            let Some(name) = stated.as_deref() else {
                continue;
            };
            if spelled(name) && path_form(name, parent(&d.path)).is_some() {
                // A path another name spells: its own group's, as stated.
                continue;
            }
            if let Some((group, leaf)) = path_form(name, parent(&d.path)) {
                let group = groups.ids[group];
                // A nearer group that declares the name hides the path's
                // dimension, which the tree then cannot name: kept as stated.
                let hidden = groups
                    .from(own)
                    .take_while(|&g| g != group)
                    .any(|g| declared[g].contains_key(leaf));
                if !hidden {
                    if group != own {
                        elsewhere
                            .entry(d.path.clone())
                            .or_default()
                            .push((axis, groups.paths[group].clone()));
                    }
                    *stated = Some(leaf.to_string());
                }
            } else if declared[own].contains_key(name) {
                // Its own group's.
            } else if let Some(group) = groups
                .from(own)
                .skip(1)
                .find(|&g| declared[g].contains_key(name))
            {
                // A group above that gives it this length, or one that can
                // grow, as any other is its own group's (above).
                elsewhere
                    .entry(d.path.clone())
                    .or_default()
                    .push((axis, groups.paths[group].clone()));
            }
        }
    }
    elsewhere
}

/// The axes stated for one name in one group, or by a path to it
/// ([`resolve_reference_dimensions`], #2776).
#[derive(Clone, Copy, Default)]
struct Extent {
    /// The length of the longest, which a dimension has over a reference
    /// (#2694).
    longest: u64,
    /// Whether an axis's chunk is longer than it, which libhdf5 allows
    /// only on an axis that can grow, as one on an unlimited dimension.
    grows: bool,
}

impl Extent {
    /// Counts an axis of `length` values in chunks of `chunk`.
    fn add(&mut self, length: u64, chunk: u64) {
        self.join(&Self {
            longest: length,
            grows: chunk > length,
        });
    }

    /// Counts the axes of `other` as well.
    fn join(&mut self, other: &Self) {
        self.longest = self.longest.max(other.longest);
        self.grows |= other.grows;
    }

    /// Whether these axes, a group's for a name alone, are on the dimension
    /// of that name that `above`, an enclosing group's, gives: when the two
    /// give it one length, as xarray's DataTree requires a group to agree
    /// with its parent, or when an axis of `above` can grow, as on a
    /// NetCDF-4 unlimited dimension, whose variables may hold any number of
    /// records. A name alone that can grow anywhere fits whatever this
    /// says ([`resolve_reference_dimensions`]); here that matters for an
    /// axis stated by a path to the group above.
    fn fits(&self, above: &Self) -> bool {
        above.grows || self.longest == above.longest
    }
}

/// The axes of each array, by its path, whose dimension a group enclosing
/// the array's own declares, each with that group's path (#2751).
type Elsewhere = BTreeMap<String, Vec<(usize, String)>>;

/// The groups [`resolve_reference_dimensions`] reads, each by a position,
/// with the position of the group enclosing it: a path is looked up once
/// per group, and a name then walks up by position, comparing no path,
/// which for a tree 128 groups deep cost a path's length per level (#2479).
#[derive(Default)]
struct GroupChain {
    ids: HashMap<String, usize>,
    paths: Vec<String>,
    /// The group enclosing each, `None` for the root.
    up: Vec<Option<usize>>,
}

impl GroupChain {
    /// The position of the group at `path`, added with every group
    /// enclosing it that is not there yet.
    fn id(&mut self, path: &str) -> usize {
        let mut missing = Vec::new();
        let mut at = path;
        let mut above = loop {
            if let Some(&id) = self.ids.get(at) {
                break Some(id);
            }
            missing.push(at);
            if at.is_empty() {
                break None;
            }
            at = parent(at);
        };
        for path in missing.into_iter().rev() {
            let id = self.paths.len();
            self.ids.insert(path.to_string(), id);
            self.paths.push(path.to_string());
            self.up.push(above);
            above = Some(id);
        }
        above.expect("the root at least")
    }

    /// `group` and every group enclosing it, the nearest first.
    fn from(&self, group: usize) -> impl Iterator<Item = usize> + '_ {
        std::iter::successors(Some(group), |&g| self.up[g])
    }
}

/// `name` read as a path from the root, as kerchunk names a dimension
/// scale: its group and its name there, when neither is empty and the
/// group is `home`, the array's own, or encloses it
/// ([`resolve_reference_dimensions`]). A group path has no empty segment,
/// so neither has a path that names one.
fn path_form<'n>(name: &'n str, home: &str) -> Option<(&'n str, &'n str)> {
    let (group, leaf) = name.rsplit_once('/')?;
    if group.is_empty() || leaf.is_empty() {
        return None;
    }
    let encloses = home == group
        || home
            .strip_prefix(group)
            .is_some_and(|rest| rest.starts_with('/'));
    encloses.then_some((group, leaf))
}

/// The group that declares the dimension of axis `axis` of an array of the
/// group `home`: one that `elsewhere` names, or `home`.
fn home_of<'a>(elsewhere: &'a [(usize, String)], axis: usize, home: &'a str) -> &'a str {
    elsewhere
        .iter()
        .find(|(a, _)| *a == axis)
        .map_or(home, |(_, group)| group.as_str())
}

/// Over a kerchunk reference, lengthen each dimension that an array whose
/// names fit has a longer axis on, and say whether any axis of it is
/// shorter or longer than its dimension was (#2694). Allocates nothing.
fn raise_dimensions(dimensions: &mut [Dimension], names: &[String], shape: &[u64]) -> bool {
    let mut uneven = false;
    for (name, &length) in names.iter().zip(shape) {
        if let Some(d) = dimensions.iter_mut().find(|d| &d.name == name)
            && d.length != length
        {
            uneven = true;
            d.length = d.length.max(length);
        }
    }
    uneven
}

/// The shape each array of a kerchunk reference whose group gives an axis
/// of it a longer length is read at, by its path, with a
/// `zarr.dimension.length` finding for each such axis pushed to `found`
/// (#2694). Run once every array is named, and only when some array's axis
/// was shorter or longer than its dimension, so a reference whose arrays
/// agree allocates nothing here. `elsewhere` holds, by path, the axes of
/// each array whose dimension a group enclosing its own declares (#2751).
fn presented_shapes(
    groups: &BTreeMap<GroupPath, GroupParts>,
    arrays: &BTreeMap<String, StoredArray>,
    elsewhere: &Elsewhere,
    found: &mut Found,
) -> BTreeMap<String, Box<[u64]>> {
    let mut presented = BTreeMap::new();
    for (path, stored) in arrays {
        let Some(parts) = groups.get(parent(path)) else {
            continue;
        };
        let name = leaf(path);
        let description = match parts.arrays.binary_search_by(|a| a.name.as_str().cmp(name)) {
            Ok(at) => Some(&parts.arrays[at]),
            Err(_) => parts.arrays.iter().find(|a| a.name == name),
        };
        let Some(description) = description else {
            continue;
        };
        let own = stored.meta.grid().shape();
        let home = parent(path);
        let elsewhere = elsewhere.get(path).map_or(&[][..], Vec::as_slice);
        let length = |axis: usize, name: &String| {
            let group = home_of(elsewhere, axis, home);
            let dimensions = if group == home {
                &parts.dimensions
            } else {
                &groups.get(group)?.dimensions
            };
            dimensions
                .iter()
                .find(|d| &d.name == name)
                .map(|d| d.length)
        };
        let mut axes = description.dimensions.iter().zip(own).enumerate();
        if !axes.any(|(axis, (name, &own))| length(axis, name).is_some_and(|l| l > own)) {
            continue;
        }
        let key = shape_document(
            &stored.prefix,
            stored.meta.zarr_format(),
            stored.consolidated,
            path,
        );
        let shape: Vec<u64> = description
            .dimensions
            .iter()
            .zip(own)
            .enumerate()
            .map(|(axis, (name, &own))| {
                let given = length(axis, name).unwrap_or(own).max(own);
                if given != own {
                    // Named by its path in the tree, as a dimension of
                    // another group may share its name (#2751).
                    let group = home_of(elsewhere, axis, home);
                    let qualified = if group.is_empty() {
                        name.clone()
                    } else {
                        format!("{group}/{name}")
                    };
                    found.push(crate::rules::short_axis_finding(
                        &key, path, &qualified, own, given,
                    ));
                }
                given
            })
            .collect();
        presented.insert(path.clone(), shape.into_boxed_slice());
    }
    presented
}

/// The length the coordinate `name` of the group at `home` gives its
/// dimension, if one is among `later`: a one-dimensional array of that
/// name that names it.
fn coordinate_length(later: &[Described], home: &str, name: &str) -> Option<u64> {
    // `later` is in path order unless names were renamed, which happens
    // only over a reference, where this is never called (#2833). So the
    // path `home/name` is found by halving, compared without being built.
    let at = later
        .binary_search_by(|d| {
            if home.is_empty() {
                d.path.as_str().cmp(name)
            } else {
                d.path.bytes().cmp(
                    home.bytes()
                        .chain(std::iter::once(b'/'))
                        .chain(name.bytes()),
                )
            }
        })
        .ok()?;
    let d = &later[at];
    match (d.stated.as_slice(), d.meta.grid().shape()) {
        ([Some(n)], [length]) if n == name && leaf(&d.path) == name => Some(*length),
        _ => None,
    }
}

/// The axis names of an array whose stated names fit: those, and the rest
/// the way netCDF-C names an HDF5 dataset's anonymous axes (`phony_dim_N`,
/// shared by extent within the group), so a NetCDF file and a Zarr store of
/// the same shape present the same axes (#704). The group's allocator is
/// asked for only when an axis is unnamed.
fn named<'p>(
    stated: Vec<Option<String>>,
    shape: &[u64],
    phony: impl FnOnce() -> &'p mut PhonyDimensions,
) -> Vec<String> {
    let unnamed: Vec<u64> = stated
        .iter()
        .zip(shape)
        .filter(|(name, _)| name.is_none())
        .map(|(_, length)| *length)
        .collect();
    let invented = if unnamed.is_empty() {
        Vec::new()
    } else {
        phony().axes_for(&unnamed, &[])
    };
    let mut invented = invented.into_iter();
    stated
        .into_iter()
        .map(|name| name.or_else(|| invented.next()).unwrap_or_default())
        .collect()
}

/// Add to a group's `dimensions` each of `names` it does not have, with the
/// length its axis has.
fn push_dimensions(dimensions: &mut Vec<Dimension>, names: &[String], shape: &[u64]) {
    for (name, length) in names.iter().zip(shape) {
        if !dimensions.iter().any(|d| &d.name == name) {
            dimensions.push(Dimension {
                name: name.clone(),
                length: *length,
            });
        }
    }
}

/// What one group of the tree holds while it is being built.
#[derive(Debug, Default)]
struct GroupParts {
    attributes: Vec<Attribute>,
    dimensions: Vec<Dimension>,
    arrays: Vec<ArrayDescription>,
}

/// A group's path in the tree being built: the first `len` bytes of a
/// node's path, which every group added above that node shares (#2479). A
/// path of n segments is then one copy and not n, each nearly as long as
/// the path, which for a crafted key of 128 long segments was some 64 times
/// the key. The root shares nothing, so it allocates nothing.
#[derive(Clone)]
struct GroupPath {
    shared: Option<std::rc::Rc<str>>,
    len: usize,
}

impl GroupPath {
    const ROOT: Self = Self {
        shared: None,
        len: 0,
    };

    fn as_str(&self) -> &str {
        self.shared.as_deref().map_or("", |path| &path[..self.len])
    }

    /// The group it sits in, sharing the same path. The root's is the root.
    fn parent(&self) -> Self {
        Self {
            shared: self.shared.clone(),
            len: parent(self.as_str()).len(),
        }
    }
}

impl std::borrow::Borrow<str> for GroupPath {
    fn borrow(&self) -> &str {
        self.as_str()
    }
}

impl PartialEq for GroupPath {
    fn eq(&self, other: &Self) -> bool {
        self.as_str() == other.as_str()
    }
}

impl Eq for GroupPath {}

/// Ordered as the path is, which `Borrow<str>` requires and `assemble`
/// relies on.
impl Ord for GroupPath {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.as_str().cmp(other.as_str())
    }
}

impl PartialOrd for GroupPath {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

/// Make sure `path` and every group above it exist, so an array under a group
/// the store states no document for still has a place in the tree.
///
/// A group is only ever added with every group above it, so this stops at
/// the first that is there: a node costs the groups it adds, not one lookup
/// and one key for each level above it. The groups it adds share one copy
/// of `path` ([`GroupPath`]), made only when one is added.
fn ensure_groups(groups: &mut BTreeMap<GroupPath, GroupParts>, path: &str) {
    if groups.contains_key(path) {
        return;
    }
    let mut at = if path.is_empty() {
        GroupPath::ROOT
    } else {
        GroupPath {
            shared: Some(path.into()),
            len: path.len(),
        }
    };
    while !groups.contains_key(at.as_str()) {
        let above = at.parent();
        let root = at.len == 0;
        groups.insert(at, GroupParts::default());
        if root {
            return;
        }
        at = above;
    }
}

/// The tree, the readable arrays, and the arrays left out, from the nodes,
/// read from consolidated metadata or not ([`array_document`]).
fn build(
    walked: Walked,
    root_name: &str,
    unlimited: bool,
    in_part: &dyn Fn(&str, Option<&str>) -> InPart,
) -> (
    Group,
    BTreeMap<String, StoredArray>,
    Vec<LeftOut>,
    Option<Box<Notes>>,
) {
    let Walked {
        nodes,
        mut prefixes,
        found,
        consolidated,
    } = walked;
    // Whether the node at `path`, of `edition`, was read from consolidated
    // metadata. A v3 root's own `zarr.json` holds that metadata and is not
    // in it; a `.zmetadata` holds the root's `.zarray` too.
    let in_consolidated =
        |path: &str, edition: u8| consolidated && !(edition == 3 && path.is_empty());
    let mut notes = Notes {
        found,
        ..Notes::default()
    };
    let mut groups: BTreeMap<GroupPath, GroupParts> = BTreeMap::new();
    let mut arrays = BTreeMap::new();
    let mut problems = Vec::new();
    // The arrays described, in path order, and each group's dimensions:
    // their axes are named once every array is described, so a coordinate
    // gives its dimension its length wherever it sorts (#2459).
    let mut described = Vec::with_capacity(nodes.len());
    // One allocator per group, made when the group first needs one, so an
    // unnamed axis is shared only with arrays beside it, the scope a named
    // dimension has here too.
    let mut phony: BTreeMap<String, PhonyDimensions> = BTreeMap::new();
    ensure_groups(&mut groups, "");

    for (path, node) in &nodes {
        // The walk leaves a group past the depth limit out, with a finding.
        debug_assert!(!matches!(node, Node::Group { .. }) || !too_deep(path));
        if let Node::Group {
            attributes,
            unread,
            array_like,
        } = node
        {
            if let Some(reason) = array_like {
                let name = if path.is_empty() {
                    leaf(root_name.trim_end_matches('/'))
                } else {
                    path
                };
                problems.push(LeftOut {
                    name: name.to_string(),
                    reason: reason.clone(),
                    // Only a v3 `zarr.json` states a node type.
                    cause: LeftOutCause::unreadable_document(array_document(
                        3,
                        in_consolidated(path, 3),
                    )),
                });
            }
            // Another group's is in the walk's findings, which name it.
            if let Some(why) = unread
                && path.is_empty()
            {
                notes.global = Some(why.clone());
            }
            ensure_groups(&mut groups, path);
            if let Some(parts) = groups.get_mut(path.as_str()) {
                parts.attributes = attributes_of(attributes);
            }
        }
    }

    // The root array's name: the host's, reduced to its last segment the way
    // every other array's is, so a path or a trailing slash still names it
    // (#1468). Left empty when nothing is left, or when it is taken by a node
    // the documents already list, which it would otherwise replace.
    let root_key = leaf(root_name.trim_end_matches('/'));
    let root_key = if nodes.contains_key(root_key) {
        ""
    } else {
        root_key
    }
    .to_string();

    let renamed = if unlimited {
        non_coord_names(&nodes)
    } else {
        BTreeMap::new()
    };
    // The arrays are described in the order they are listed, a renamed one
    // by its new name, so the findings met here follow the listing (#2833).
    // A store with none is in that order already, and is not copied.
    let mut nodes = nodes;
    let mut listed: Vec<(String, Node)> = Vec::new();
    if !renamed.is_empty() {
        listed = std::mem::take(&mut nodes).into_iter().collect();
        listed.sort_by(|(a, _), (b, _)| listed_name(&renamed, a).cmp(listed_name(&renamed, b)));
    }
    for (path, node) in nodes.into_iter().chain(listed) {
        let (document, attributes, unread, edition) = match node {
            Node::Array { .. } if too_deep(&path) => {
                // The limit is on a node's own path, an array's as a
                // group's: one of 129 segments would sit in a group of 128,
                // which the tree may hold, but is left out all the same, and
                // no group is made for it (#2473).
                problems.push(LeftOut {
                    reason: format!(
                        "its path has {} segments, deeper than the {MAX_NODE_DEPTH} this \
                         reader reads",
                        depth(&path)
                    ),
                    name: renamed.get(&path).cloned().unwrap_or(path),
                    cause: LeftOutCause::Unsupported,
                });
                continue;
            }
            Node::Array {
                document,
                attributes,
                unread,
                edition,
            } => (document, attributes, unread, edition),
            Node::Group { .. } => continue,
            // A node whose document is not JSON is left out by name, and has
            // a place in its parent group, as one refused on its keys does.
            Node::Unreadable { reason, document } => {
                if !too_deep(&path) {
                    ensure_groups(&mut groups, parent(&path));
                }
                let name = if path.is_empty() {
                    root_key.clone()
                } else {
                    path
                };
                problems.push(LeftOut {
                    name,
                    reason,
                    cause: LeftOutCause::unreadable_document(document),
                });
                continue;
            }
        };
        let consolidated = in_consolidated(&path, edition);
        // A v3 array so read is its entry, with no `zarr.json` of its own.
        let entry = consolidated && edition == 3;
        // Where its chunks sit, which is the store's root for the root array
        // whatever it is called (#1468).
        // Built to its exact length, so boxing it does not reallocate.
        let prefix = if let Some(stored) = prefixes.remove(&path) {
            stored.into_boxed_str()
        } else if path.is_empty() {
            Box::default()
        } else {
            let mut prefix = String::with_capacity(path.len() + 1);
            prefix.push_str(&path);
            prefix.push('/');
            prefix.into_boxed_str()
        };
        let path = if path.is_empty() {
            root_key.clone()
        } else if let Some(name) = renamed.get(&path) {
            // Its chunks stay under the prefix of its stored name.
            name.clone()
        } else {
            path
        };
        // The root array's name is a leaf, so its group is the root, as
        // for the path it had.
        let home = parent(&path);
        ensure_groups(&mut groups, home);
        let (description, stated, meta, presented_fill) =
            match describe(&path, &document, &attributes, edition, entry) {
                Ok(described) => described,
                Err(why) => {
                    let file = array_document(edition, consolidated);
                    problems.push(LeftOut {
                        cause: cause_of(&why, &document, edition, entry, file),
                        reason: why.to_string(),
                        name: path,
                    });
                    continue;
                }
            };
        if let Some(exact) = ExactStated::of(&document, &attributes, &meta, presented_fill) {
            notes.exact.insert(path.clone(), exact);
        }
        if edition == 2 {
            let key = || shape_document(&prefix, edition, consolidated, &path);
            let stated = StatedFill {
                description: &description,
                meta: &meta,
                presented: presented_fill,
                document: &document,
                path: &path,
                exact: notes.exact.get(&path),
            };
            if stated_fill_findings(&stated, unlimited, &key, &mut notes.found) {
                let first = meta
                    .chunk_key(&vec![0; meta.grid().rank()])
                    .ok()
                    .map(|chunk| format!("{prefix}{chunk}"));
                // An array whose stated shape has no cells is not listed
                // (#2803): the file holds no value of it to keep. Over a
                // reference it may still read longer, all missing, on a
                // dimension another array makes longer (#2751), which is
                // decided after this. The chunks are asked of before the
                // cap, which counts a finding past it only when there is
                // one.
                let held = if meta.grid().shape().contains(&0) {
                    InPart::No
                } else {
                    in_part(&prefix, first.as_deref())
                };
                if held != InPart::No && notes.found.wants(&crate::rules::REFERENCE_FILL_VALUE) {
                    notes.found.push(crate::rules::reference_fill_finding(
                        &key(),
                        crate::rules::array_named(&path, true),
                        meta.dtype().v3_name(),
                        held == InPart::NoChunk,
                    ));
                }
            }
        }
        described.push(Described {
            path,
            description,
            stated,
            meta,
            presented_fill,
            unread,
            prefix,
            consolidated,
            edition,
        });
    }

    // Over a reference, the later axes of a dimension scale, which kerchunk
    // names after the scale, and kerchunk's placeholders are read as
    // unnamed, which takes every array of a group to tell (#2802, #2746).
    // Then each name is found in the group that declares it, which may
    // enclose the array's own (#2751), and a scale's later axes are put on
    // a dimension of their length (#2802).
    let mut elsewhere_at = Elsewhere::new();
    // Each axis given a `zarr.reference.scale-axis` finding, with the
    // document that names it and its length, reported once it is named.
    let mut scale_axes = Vec::new();
    if unlimited {
        let self_named = unname_self_named_axes(&mut described);
        unname_kerchunk_placeholders(&mut described);
        elsewhere_at = resolve_reference_dimensions(&mut described);
        let guessed = name_self_named_axes(&mut described, &self_named, &mut elsewhere_at);
        if notes.found.wants(&crate::rules::REFERENCE_SCALE_AXIS) {
            scale_axes = guessed
                .into_iter()
                .map(|(index, axis, guess)| {
                    let d = &described[index];
                    let key = names_document(&d.prefix, d.edition, d.consolidated, &d.path);
                    let length = d.meta.grid().shape()[axis];
                    (d.path.clone(), key, axis, length, guess)
                })
                .collect();
        }
    }
    // No anonymous axis of a group may take a name an array of it states:
    // noted before any is named. A name declared in an enclosing group is
    // noted in every group from the array's own up to that one, so none of
    // them gives it to an anonymous axis, which would hide it from the
    // array, as a dimension is found in the nearest group that has it.
    for d in &described {
        let own = parent(&d.path);
        for (axis, name) in d.stated.iter().enumerate() {
            let Some(name) = name.as_deref().filter(|n| n.starts_with("phony_dim_")) else {
                continue;
            };
            let elsewhere = elsewhere_at.get(&d.path).map_or(&[][..], Vec::as_slice);
            let declared = home_of(elsewhere, axis, own);
            let mut group = own;
            loop {
                phony_of(&mut phony, group).reserve(name);
                if group == declared || group.is_empty() {
                    break;
                }
                group = parent(group);
            }
        }
    }

    // Then each array's axes are named, in path order, which is byte order
    // of the path, a renamed array's stored one, so in each group the order
    // of the arrays' own names as the store holds them. A
    // dimension is shared by name across its group, so every array on it
    // must give it one length (#2459). A one-dimensional array named after
    // its one dimension, a coordinate, gives it its length; with none, the
    // first array to name it does. An array that gives a dimension another
    // length, or one dimension two lengths, keeps its own lengths on
    // anonymous axes, every one of them, with a note: one name being wrong
    // says the list is, as when it is transposed. NetCDF-4 does the same
    // with a dimension scale of another length (#2412). Its axes are named
    // after every other array of its group has its own, so they keep the
    // `phony_dim_N` they would have without it, as NetCDF-4 numbers such a
    // variable last.
    //
    // Over a kerchunk reference (#2694, #2746) a dimension is as long as
    // its longest axis, a coordinate's included, and an axis shorter than
    // its dimension is read at the dimension's length: kerchunk states a
    // NetCDF-4 variable's own extent, which netCDF-C reads to the length of
    // its unlimited dimension. Only one dimension given two lengths in one
    // array is a clash there. kerchunk's `phony_dim_N` placeholders were
    // unnamed above, so they are named by extent.
    let mut uneven = false;
    let mut deferred: Vec<(String, usize)> = Vec::new();
    // The axes of each array whose dimension an enclosing group declares.
    let mut elsewhere_of = Elsewhere::new();
    // A renamed array is named in the order of its stored name, the order
    // netCDF-C reads the datasets in and numbers their anonymous axes in
    // (#2833), and listed in the order of its new name, below.
    if !renamed.is_empty() {
        let stored: BTreeMap<&str, &str> = renamed
            .iter()
            .map(|(stored, name)| (name.as_str(), stored.as_str()))
            .collect();
        fn stored_name<'a>(stored: &BTreeMap<&'a str, &'a str>, d: &'a Described) -> &'a str {
            stored.get(d.path.as_str()).copied().unwrap_or(&d.path)
        }
        described.sort_by(|a, b| stored_name(&stored, a).cmp(stored_name(&stored, b)));
    }
    // `coordinate_length` halves `later` by path, which the sort above
    // leaves unsorted; it runs only outside a reference.
    debug_assert!(renamed.is_empty() || unlimited);
    let mut rest = described.into_iter();
    while let Some(d) = rest.next() {
        let Described {
            path,
            mut description,
            stated,
            meta,
            presented_fill,
            mut unread,
            prefix,
            consolidated,
            edition,
        } = d;
        let shape = meta.grid().shape();
        let home = parent(&path);
        let elsewhere = if elsewhere_at.is_empty() {
            Vec::new()
        } else {
            elsewhere_at.remove(&path).unwrap_or_default()
        };
        let later = rest.as_slice();
        let mut parts = groups.get_mut(home).expect("ensured above");
        let clash = clash_of(&stated, shape, &parts.dimensions, home, later, unlimited);
        if clash.is_none() {
            description.dimensions = named(stated, shape, || phony_of(&mut phony, home));
            if elsewhere.is_empty() {
                if unlimited {
                    uneven |=
                        raise_dimensions(&mut parts.dimensions, &description.dimensions, shape);
                }
                push_dimensions(&mut parts.dimensions, &description.dimensions, shape);
            } else {
                // Over a reference, each axis on the dimension of the group
                // that declares it, which encloses the array's and so is
                // ensured with it (#2751).
                let axes = description.dimensions.iter().zip(shape).enumerate();
                for (axis, (name, length)) in axes {
                    let group = home_of(&elsewhere, axis, home);
                    let dimensions = &mut groups.get_mut(group).expect("ensured above").dimensions;
                    let (name, length) = (std::slice::from_ref(name), std::slice::from_ref(length));
                    uneven |= raise_dimensions(dimensions, name, length);
                    push_dimensions(dimensions, name, length);
                }
                parts = groups.get_mut(home).expect("ensured above");
            }
        }
        if clash.is_some() {
            deferred.push((path.clone(), parts.arrays.len()));
        }
        parts.arrays.push(description);
        // An array whose names clash is on anonymous axes of its own group.
        if clash.is_none() && !elsewhere.is_empty() {
            elsewhere_of.insert(path.clone(), elsewhere);
        }
        let lost = unread.is_some();
        if let Some(clause) = clash {
            let list = if edition == 3 {
                "\"dimension_names\""
            } else {
                "attribute \"_ARRAY_DIMENSIONS\""
            };
            let note = format!("{list} not read: {clause}, so its axes are unnamed.");
            unread = Some(match unread {
                Some(lost) => format!("{lost}; {note}"),
                None => note,
            });
        }
        if let Some(why) = unread {
            notes.unread.insert(path.clone(), (why, lost));
        }
        arrays.insert(
            path,
            StoredArray {
                prefix,
                meta,
                presented_fill,
                consolidated,
            },
        );
    }
    for (path, index) in deferred {
        let home = parent(&path);
        let shape = arrays[&path].meta.grid().shape();
        let axes = phony_of(&mut phony, home).axes_for(shape, &[]);
        let parts = groups.get_mut(home).expect("ensured above");
        push_dimensions(&mut parts.dimensions, &axes, shape);
        parts.arrays[index].dimensions = axes;
    }
    // Each group's arrays are kept in, and found by, the order of their
    // names, a renamed one's new name.
    if !renamed.is_empty() {
        for parts in groups.values_mut() {
            parts.arrays.sort_by(|a, b| a.name.cmp(&b.name));
        }
    }
    // An axis left unnamed has its anonymous dimension by now.
    for (path, key, axis, length, guess) in scale_axes {
        use crate::rules::ScaleAxisRead;
        let home = parent(&path);
        let anonymous;
        let read = match &guess {
            Guess::Chosen(dimension) => ScaleAxisRead::Chosen(dimension),
            Guess::Kept(dimension) => ScaleAxisRead::Kept(dimension),
            Guess::Unnamed { several } => {
                let array = groups[home]
                    .arrays
                    .iter()
                    .find(|a| a.name == leaf(&path))
                    .expect("described above");
                anonymous = qualified((home, &array.dimensions[axis]));
                ScaleAxisRead::Unnamed {
                    several: *several,
                    name: &anonymous,
                }
            }
        };
        notes.found.push(crate::rules::scale_axis_finding(
            &key, &path, axis, length, &read,
        ));
    }

    if uneven {
        notes.presented = presented_shapes(&groups, &arrays, &elsewhere_of, &mut notes.found);
    }
    let notes = (notes.global.is_some()
        || !notes.unread.is_empty()
        || !notes.found.is_empty()
        || !notes.presented.is_empty()
        || !notes.exact.is_empty())
    .then(|| Box::new(notes));
    (assemble(groups), arrays, problems, notes)
}

/// The name the array at `path` is listed by: its new name when
/// [`non_coord_names`] renamed it, its path otherwise.
fn listed_name<'a>(renamed: &'a BTreeMap<String, String>, path: &'a str) -> &'a str {
    renamed.get(path).map_or(path, String::as_str)
}

/// The document that names the axes of the array at `path`, whose chunks
/// sit under `prefix`, as a finding names it: its `.zattrs`, its v3
/// `zarr.json`, or its entry in the consolidated metadata it was read from.
fn names_document(prefix: &str, edition: u8, consolidated: bool, path: &str) -> DocKey {
    match (consolidated, edition) {
        (_, 3) => shape_document(prefix, edition, consolidated, path),
        (false, _) => DocKey::Stored(format!("{prefix}.zattrs")),
        (true, _) => DocKey::Zmetadata(format!("{prefix}.zattrs")),
    }
}

/// The document that states the shape of the array at `path`, whose
/// chunks sit under `prefix`, as a finding names it: its own `.zarray` or
/// `zarr.json`, or its entry in the consolidated metadata it was read from.
fn shape_document(prefix: &str, edition: u8, consolidated: bool, path: &str) -> DocKey {
    let file = if edition == 3 { V3_ROOT } else { ".zarray" };
    match (consolidated, edition) {
        (false, _) => DocKey::Stored(format!("{prefix}{file}")),
        (true, 3) => DocKey::Entry(path.to_string()),
        (true, _) => DocKey::Zmetadata(format!("{prefix}{file}")),
    }
}

/// The tree, out of the flat map of parts, which holds the root and every
/// group above each of the others.
///
/// Without recursion, and in one pass over the map (#2473). A group's path
/// sorts before every path below it, so the map read backwards meets each
/// group after all of its children, which are built and waiting for it by
/// its path. They wait in reverse name order, as met, and are turned round.
fn assemble(groups: BTreeMap<GroupPath, GroupParts>) -> Group {
    // Keyed by the parent's shared path, so waiting copies no path.
    let mut waiting: BTreeMap<GroupPath, Vec<Group>> = BTreeMap::new();
    for (path, parts) in groups.into_iter().rev() {
        let mut children = waiting.remove(path.as_str()).unwrap_or_default();
        children.reverse();
        let group = Group {
            name: leaf(path.as_str()).to_string(),
            attributes: parts.attributes,
            dimensions: parts.dimensions,
            arrays: parts.arrays,
            groups: children,
        };
        // The root's path, empty, sorts first, so it is met last.
        if path.len == 0 {
            return group;
        }
        waiting.entry(path.parent()).or_default().push(group);
    }
    Group::default()
}

/// What [`describe`] gives: the description, each axis's stated name, the
/// metadata and whether a `_FillValue` is presented.
type Description = (ArrayDescription, Vec<Option<String>>, ArrayMetadata, bool);

/// One array's description, with no dimensions yet, the name its metadata
/// gives each axis, the metadata a read needs and whether the description
/// presents a `_FillValue` the array does not state, or why none of them can
/// be had. [`GroupAxes`] names the axes.
fn describe(
    path: &str,
    document: &Value,
    attributes: &Map<String, Value>,
    edition: u8,
    entry: bool,
) -> Result<Description, FieldglassError> {
    let meta = ArrayMetadata::from_value(document, edition, entry)?;
    let name = leaf(path).to_string();
    let rank = meta.grid().rank();

    // v3 states the names in the array document; v2 has none, and xarray's
    // convention is an `_ARRAY_DIMENSIONS` attribute. An axis without a name,
    // or every axis, when the list is the wrong length, is left unnamed.
    let stated: Vec<Option<String>> = {
        let names = stated_list(document, attributes, edition, rank);
        (0..rank)
            .map(|axis| {
                names
                    .and_then(|n| stated_name(&n[axis]))
                    .map(str::to_string)
            })
            .collect()
    };

    let mut attributes = attributes_of(attributes);
    let presented_fill = present_fill_value(&mut attributes, &meta, edition);

    Ok((
        ArrayDescription {
            name,
            element_type: element_type(meta.dtype()),
            dimensions: Vec::new(),
            attributes,
            chunk_grid: Some(meta.grid().clone()),
        },
        stated,
        meta,
        presented_fill,
    ))
}

/// The names an array's metadata states for its axes, when it states one
/// for each of `rank`: a v3 `dimension_names`, or in v2, which has none,
/// xarray's `_ARRAY_DIMENSIONS` attribute.
fn stated_list<'a>(
    document: &'a Value,
    attributes: &'a Map<String, Value>,
    edition: u8,
    rank: usize,
) -> Option<&'a [Value]> {
    match edition {
        3 => document.get("dimension_names"),
        _ => attributes.get("_ARRAY_DIMENSIONS"),
    }
    .and_then(Value::as_array)
    .filter(|names| names.len() == rank)
    .map(Vec::as_slice)
}

/// The name an entry of [`stated_list`] gives its axis: a string, but not
/// Python's bare NaN or infinity, which names no axis (#2800).
fn stated_name(entry: &Value) -> Option<&str> {
    if crate::json::non_finite(entry).is_some() {
        return None;
    }
    entry.as_str()
}

/// Why [`describe`] refused an array's document, as a code (#1129).
///
/// The metadata reader says which of its rules failed only in prose, so the
/// code is worked out here, and from the rule that refused the document
/// rather than from everything wrong with it. The reader checks in a fixed
/// order, so the element type is what refused it exactly when putting a type
/// it does decode in its place changes the answer. Then the type is named,
/// and text is told apart from the rest. A `rectilinear` chunk grid has a
/// code of its own (#2389). Otherwise the refusal's own kind decides: "not
/// implemented" is something else this crate does not read, and anything
/// else is a document that does not parse, named as `file`, the one the
/// document was read from ([`array_document`]).
fn cause_of(
    error: &FieldglassError,
    document: &Value,
    edition: u8,
    entry: bool,
    file: &'static str,
) -> LeftOutCause {
    let key = if edition == 3 { "data_type" } else { "dtype" };
    if dtype_refused(error, document, edition, entry, key) {
        return dtype_cause(document, edition, key, file);
    }
    if crate::metadata::refuses_rectilinear_chunks(error) {
        LeftOutCause::RectilinearChunks
    } else if matches!(error, FieldglassError::UnsupportedSection(_)) {
        LeftOutCause::Unsupported
    } else {
        LeftOutCause::unreadable_document(file)
    }
}

/// Whether the element type is the rule that refused `document`: the same
/// document with a type this crate decodes in its place is refused
/// differently, or not at all.
fn dtype_refused(
    error: &FieldglassError,
    document: &Value,
    edition: u8,
    entry: bool,
    key: &str,
) -> bool {
    let Value::Object(fields) = document else {
        return false;
    };
    let mut replaced = fields.clone();
    let decoded = if edition == 3 { "float32" } else { "<f4" };
    replaced.insert(key.to_string(), Value::String(decoded.to_string()));
    // Read as `error`'s document was, so that the two are worded alike.
    match ArrayMetadata::from_value(&Value::Object(replaced), edition, entry) {
        Ok(_) => true,
        Err(other) => other.to_string() != error.to_string(),
    }
}

/// The code for an element type that refused its document, read from
/// `file`.
fn dtype_cause(document: &Value, edition: u8, key: &str, file: &'static str) -> LeftOutCause {
    let named = |dtype: &str| {
        if is_text(dtype, edition, document) {
            LeftOutCause::Text
        } else {
            LeftOutCause::unsupported_dtype(dtype)
        }
    };
    match document.get(key) {
        Some(Value::String(dtype)) => {
            let parsed = if edition == 3 {
                DType::parse_v3(dtype)
            } else {
                DType::parse_v2(dtype)
            };
            // NumPy spells an object array `|O`, with no width, so the grammar
            // refuses it as malformed; it is a real type, and with a string
            // codec it is text. Any other spelling the grammar cannot read is
            // a broken document, not a type this crate leaves alone.
            let object = edition == 2 && dtype.chars().nth(1) == Some('O');
            if object || matches!(parsed, Err(FieldglassError::UnsupportedSection(_))) {
                named(dtype)
            } else {
                LeftOutCause::unreadable_document(file)
            }
        }
        // A v2 structured dtype is a list of fields, and a v3 type with
        // parameters an object naming itself: both valid, neither a number.
        Some(Value::Array(_)) if edition == 2 => LeftOutCause::unsupported_dtype("structured"),
        Some(Value::Object(spec)) if edition == 3 => named(
            spec.get("name")
                .and_then(Value::as_str)
                .unwrap_or("extension"),
        ),
        _ => LeftOutCause::unreadable_document(file),
    }
}

/// The v3 data types that hold text or bytes: zarr-python 3's
/// `variable_length_utf8` (written `string` before 3.1),
/// `fixed_length_utf32`, `variable_length_bytes` and `null_terminated_bytes`.
/// `raw_bytes` is opaque bytes rather than text, and is left a type.
const V3_TEXT: &[&str] = &[
    "string",
    "variable_length_utf8",
    "fixed_length_utf32",
    "variable_length_bytes",
    "null_terminated_bytes",
];

/// The v2 object codecs that make an `|O` array strings, as zarr-python 2 and
/// xarray write them.
const V2_TEXT_CODECS: &[&str] = &["vlen-utf8", "vlen-bytes"];

/// Whether a dtype spelling names text: NumPy's `U` (unicode) and `S` / `a`
/// (bytes) kinds in v2, or its `O` kind with a string object codec, and
/// [`V3_TEXT`] in v3.
fn is_text(dtype: &str, edition: u8, document: &Value) -> bool {
    if edition == 3 {
        return V3_TEXT.contains(&dtype);
    }
    match dtype.chars().nth(1) {
        Some('U' | 'S' | 'a') => true,
        Some('O') => {
            let codec = |c: &Value| {
                c.get("id")
                    .and_then(Value::as_str)
                    .is_some_and(|id| V2_TEXT_CODECS.contains(&id))
            };
            document
                .get("filters")
                .and_then(Value::as_array)
                .is_some_and(|filters| filters.iter().any(codec))
                || document.get("compressor").is_some_and(codec)
        }
        _ => false,
    }
}

/// The two ways xarray keeps `_FillValue` somewhere core's CF rule would not
/// look, undone — see the module doc. Returns whether it gave the array a
/// `_FillValue` it does not state: a v2 array with a numeric `fill_value`
/// and no `_FillValue` among its own attributes (#1305), but for a `bool`
/// one, whose fill hides no stored value (#2699, [`fill_marks_unwritten`]).
fn present_fill_value(attributes: &mut Vec<Attribute>, meta: &ArrayMetadata, edition: u8) -> bool {
    if fill_is_presented(edition, attributes.iter().map(|a| a.name.as_str())) {
        if let Some(fill) = meta.fill_value()
            && !fill_marks_unwritten(meta)
        {
            attributes.push(Attribute::number("_FillValue", fill));
            return true;
        }
        return false;
    }
    let stated = attributes.iter().position(|a| a.name == "_FillValue");
    match (edition, stated) {
        (3, Some(at)) if meta.dtype().kind == ScalarKind::Float => {
            let decoded = attributes[at]
                .value
                .text()
                .and_then(crate::base64::decode)
                .and_then(|bytes| match bytes.len() {
                    8 => Some(f64::from_le_bytes(bytes.try_into().ok()?)),
                    4 => Some(f64::from(f32::from_le_bytes(bytes.try_into().ok()?))),
                    _ => None,
                });
            if let Some(value) = decoded {
                attributes[at] = Attribute::number("_FillValue", value);
            }
        }
        _ => {}
    }
    false
}

/// Whether an array of `edition` whose attributes are `names` has its
/// `fill_value` presented as its `_FillValue`: a v2 one that states no
/// `_FillValue` of its own. The one test [`present_fill_value`] and the
/// walk's `zarr.metadata.fill-value` finding share (#2663).
fn fill_is_presented<'a>(edition: u8, mut names: impl Iterator<Item = &'a str>) -> bool {
    edition == 2 && !names.any(|name| name == "_FillValue")
}

/// Whether `meta`'s `fill_value` stands only for the chunks the store never
/// wrote, which then read as missing, and is no value to mask: a v2 `bool`
/// array's (#2699). A flag has two values, and zarr-python 2 writes a fill
/// of `false` for a `bool` array by default, so taken as the
/// `_FillValue`, as xarray takes it, it hides half of the stored values.
/// The v2 spec calls `fill_value` the value "for uninitialized portions of
/// the array". [`fill_is_presented`] need not ask it: the walk's finding
/// about a presented fill is for a `float32` one that rounds to zero.
fn fill_marks_unwritten(meta: &ArrayMetadata) -> bool {
    meta.zarr_format() == 2 && meta.dtype().kind == ScalarKind::Bool
}

/// One v2 array as [`stated_fill_findings`] reads it.
struct StatedFill<'a> {
    /// Its description, with its attributes as stated.
    description: &'a ArrayDescription,
    meta: &'a ArrayMetadata,
    /// Whether its `fill_value` is presented as its `_FillValue`
    /// ([`present_fill_value`]).
    presented: bool,
    /// Its `.zarray`, which says whether its `fill_value` is a number that
    /// only rounds to zero, such as 1e-46 (#2663).
    document: &'a Value,
    /// The name the store lists it under.
    path: &'a str,
    /// What it states more exactly than its description holds it, for an
    /// `int64` or `uint64` array (#2772).
    exact: Option<&'a ExactStated>,
}

/// Whether a reference reads an array out of part of another file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InPart {
    /// It does not.
    No,
    /// It does, and holds at least one chunk of the array.
    Chunks,
    /// It does, and holds no chunk of the array, so every chunk reads as
    /// the `fill_value` (#2803).
    NoChunk,
}

/// Whether a reference reads the chunks of an array, under `prefix`, out
/// of part of another file, whose own read may keep a value its
/// `fill_value` masks (#2777, #2785). `first` is the key of its first chunk.
///
/// So it does when it reads any chunk of the array out of a byte range,
/// `[url, offset, length]`, as kerchunk writes a chunk of an HDF5, netCDF,
/// TIFF or GRIB file. Or when it holds every chunk of the array it holds
/// inline, or holds none, and reads some key out of a byte range: kerchunk
/// 0.2.10's `SingleHdf5ToZarr` writes a chunk shorter than its inline
/// threshold, 500 bytes by default, inline, beside the ranges of the rest
/// of the file, and writes no key for a chunk no one wrote, so a dataset
/// never written has none (#2803). It does not for an array with a chunk
/// that is a whole object, `[url]`, and no range: `single_zarr` refers so
/// to each chunk of a Zarr store, whose chunks read as that store's own read
/// reads them. Nor for a reference with no range at all, such as
/// `MultiZarrToZarr`'s over `single_zarr` references, which inlines each
/// chunk shorter than its threshold and keeps the others whole.
///
/// Reads no chunk: it asks only where each key is. The first chunk is
/// asked first, so a file's array, whose first chunk is most often a range,
/// lists no keys. `ranged` says, once for the store, whether the reference
/// reads any key out of a byte range.
fn reads_part_of_a_file(
    objects: &impl ObjectSource,
    prefix: &str,
    first: Option<&str>,
    ranged: &std::cell::OnceCell<bool>,
) -> InPart {
    let in_range = |key: &str| {
        objects
            .range_origin(key)
            .is_some_and(|origin| origin.length().is_some())
    };
    if first.is_some_and(in_range) {
        return InPart::Chunks;
    }
    let Ok(keys) = objects.list(prefix) else {
        return InPart::No;
    };
    // An inline chunk has no origin. An array with no chunk key at all is
    // read as an all-inline one.
    let (mut held, mut whole) = (false, false);
    for key in keys.iter().filter(|key| is_chunk_of(key, prefix)) {
        held = true;
        if let Some(origin) = objects.range_origin(key) {
            if origin.length().is_some() {
                return InPart::Chunks;
            }
            whole = true;
        }
    }
    let ranged = || {
        *ranged.get_or_init(|| {
            objects
                .list("")
                .is_ok_and(|keys| keys.iter().any(|key| in_range(key)))
        })
    };
    if whole || !ranged() {
        InPart::No
    } else if held {
        InPart::Chunks
    } else {
        InPart::NoChunk
    }
}

/// Whether the store key `key`, listed under an array's `prefix`, is no
/// metadata document: its last segment is no `.zarray`, `.zattrs`,
/// `.zgroup` or `.zmetadata`, which a v2 chunk key, made of digits, never
/// starts with.
fn is_chunk_of(key: &str, prefix: &str) -> bool {
    key.strip_prefix(prefix)
        .is_some_and(|rest| !leaf(rest).starts_with(".z"))
}

/// The findings of how a v2 array's `fill_value` is read beside its
/// attributes, which its document `key` states.
///
/// A `zarr.attributes.fill-value` finding when the array also states a
/// `_FillValue` attribute the CF rule uses as one or more values of the
/// type, none of them the fill (#2692). One that is no value of the type,
/// such as 40000 on an `int16`, masks nothing, and its own
/// `cf.attribute.value-of-type` finding says so. netCDF-C 4.9.3 reads such a store as a physical read here does,
/// masking the attribute's value, and xarray 2026.7.0 masks the
/// `fill_value` instead. The attribute is read as the rule reads it: a text
/// number (#2719), a `float32`'s nearest value (#2700), and on an
/// `_Unsigned` array the stored value an unsigned one stands for (#2718).
///
/// Returns whether the array may have a `zarr.reference.fill-value`
/// finding, over a kerchunk reference (`reference`): its `fill_value`
/// presented as the `_FillValue` is 0 or -0, but one that only rounds to
/// 0, which the walk reports. kerchunk writes 0 there for a plain HDF5
/// dataset that sets no fill, HDF5's default (#2777), and for a classic
/// netCDF variable whose `_FillValue` or `missing_value` is 0, dropping the
/// attribute. The reference still masks it, as xarray does. Its chunks
/// decide whether it has one ([`reads_part_of_a_file`]).
fn stated_fill_findings(
    array: &StatedFill<'_>,
    reference: bool,
    key: &dyn Fn() -> DocKey,
    found: &mut Found,
) -> bool {
    let StatedFill {
        description,
        meta,
        presented,
        document,
        path,
        exact,
    } = *array;
    let Some(fill) = meta.fill_value() else {
        return false;
    };
    let type_name = meta.dtype().v3_name();
    let located = crate::rules::array_named(path, true);
    if presented {
        // A fill that only rounds to 0 is no file's default, and the walk
        // already says it masks every stored zero.
        let zeroed = || {
            matches!(
                crate::metadata::fill_problem(document, 2),
                Some(crate::metadata::FillProblem::Zeroed { .. })
            )
        };
        return reference && fill == 0.0 && !zeroed();
    }
    let Some(stated) = description
        .attributes
        .iter()
        .find(|a| a.name == "_FillValue")
    else {
        return false;
    };
    // Only what the CF rule reads the attribute with: `_Unsigned` says
    // which stored value an unsigned `_FillValue` stands for.
    let read: Vec<Attribute> = description
        .attributes
        .iter()
        .filter(|a| a.name == "_FillValue" || a.name == "_Unsigned")
        .cloned()
        .collect();
    if matches!(
        description.element_type,
        ElementType::Int(64) | ElementType::Uint(64)
    ) {
        wide_fill_finding(array, &stated.value, &read, exact, key, found);
        return false;
    }
    let rule = fieldglass_core::array::CfUnpacking::from_typed_attributes(
        &description.element_type,
        &read,
    );
    let same = |a: f64, b: f64| a == b || (a.is_nan() && b.is_nan());
    // Only the values a stored value can be: one that is no value of the
    // type, such as 40000 on an `int16`, masks nothing, and its own
    // `cf.attribute.value-of-type` finding says so.
    let unused: Vec<f64> =
        fieldglass_core::array::CfUnpacking::out_of_type(&description.element_type, &read)
            .into_iter()
            .filter(|entry| entry.attribute() == "_FillValue" && entry.read_as().is_none())
            .map(|entry| entry.stated())
            .collect();
    // Sorted, so a `_FillValue` of a million entries is not compared with a
    // million unused ones each (#2789); `same` matches `NaN` with `NaN`.
    // `-0.0` is held as `0.0`, which `same` takes it for and `total_cmp`
    // does not.
    let unused_nan = unused.iter().any(|u| u.is_nan());
    let mut unused: Vec<f64> = unused
        .into_iter()
        .filter(|u| !u.is_nan())
        .map(|u| u + 0.0)
        .collect();
    unused.sort_unstable_by(f64::total_cmp);
    let is_unused = |value: f64| {
        if value.is_nan() {
            return unused_nan;
        }
        unused
            .binary_search_by(|u| u.total_cmp(&(value + 0.0)))
            .is_ok()
    };
    let used: Vec<f64> = rule
        .fill_values()
        .iter()
        .copied()
        .filter(|&value| !is_unused(value))
        .collect();
    let used = &used[..];
    let same = |value: f64| same(value, fill);
    if used.is_empty()
        || used.iter().copied().any(same)
        || !found.wants(&crate::rules::FILL_VALUE_ATTRIBUTE)
    {
        return false;
    }
    let shown = |value: f64| match meta.dtype().kind {
        ScalarKind::Bool if value == 0.0 => "false".to_string(),
        ScalarKind::Bool if value == 1.0 => "true".to_string(),
        _ => crate::rules::shown_number(value),
    };
    let stated = match &stated.value {
        AttributeValue::Text(text) if text.chars().count() <= SHOWN_TEXT => quoted(text),
        AttributeValue::Text(text) => format!("a text of {} characters", text.chars().count()),
        other => shown_values(other.numbers()),
    };
    let used = shown_values(used);
    found.push(crate::rules::fill_attribute_finding(
        &key(),
        located,
        type_name,
        &shown(fill),
        &stated,
        &used,
        !fill_marks_unwritten(meta),
    ));
    false
}

/// [`stated_fill_findings`]'s `zarr.attributes.fill-value` finding for an
/// `int64` or `uint64` array, whose `_FillValue` attribute, `stated`, the
/// rule reads out of `read`: its entries and the `fill_value` compared and
/// shown as the integers they state, `exact` holding those no `f64` is
/// (#2772). In `f64`, `i64::MAX` and the value below it are one number, so
/// a `_FillValue` of one beside a `fill_value` of the other would be taken
/// as agreeing.
fn wide_fill_finding(
    array: &StatedFill<'_>,
    stated: &AttributeValue,
    read: &[Attribute],
    exact: Option<&ExactStated>,
    key: &dyn Fn() -> DocKey,
    found: &mut Found,
) {
    let StatedFill {
        description,
        meta,
        document,
        path,
        ..
    } = *array;
    let sentinels = fieldglass_core::array::CfUnpacking::exact_sentinels(
        &description.element_type,
        read,
        |name, at| exact?.entry(name, at),
    );
    let fill = crate::metadata::exact_integer_fill(document, meta.dtype());
    let Some(fill) = fill.filter(|_| !sentinels.is_empty()) else {
        return;
    };
    if sentinels.contains(fill) || !found.wants(&crate::rules::FILL_VALUE_ATTRIBUTE) {
        return;
    }
    let stated = match stated {
        AttributeValue::Text(text) if text.chars().count() <= SHOWN_TEXT => quoted(text),
        AttributeValue::Text(text) => format!("a text of {} characters", text.chars().count()),
        other => shown_list(
            other.numbers().iter().enumerate().map(|(at, &value)| {
                exact
                    .and_then(|e| e.entry("_FillValue", at))
                    .map_or_else(|| crate::rules::shown_number(value), |w| w.to_string())
            }),
            other.numbers().len(),
        ),
    };
    let used = shown_list(
        sentinels.integers().map(|w| w.to_string()),
        sentinels.integers().count(),
    );
    found.push(crate::rules::fill_attribute_finding(
        &key(),
        crate::rules::array_named(path, true),
        meta.dtype().v3_name(),
        &fill.to_string(),
        &stated,
        &used,
        !fill_marks_unwritten(meta),
    ));
}

/// The most characters of a text `_FillValue` a finding quotes.
const SHOWN_TEXT: usize = 64;

/// The most values of a `_FillValue` a finding shows.
const SHOWN_VALUES: usize = 4;

/// `values` as a finding shows them, at most [`SHOWN_VALUES`] and a count
/// of the rest, so a crafted attribute of millions of numbers does not
/// make a finding of millions: `1, 2, 3, 4 and 96 more`.
fn shown_values(values: &[f64]) -> String {
    shown_list(
        values.iter().map(|&n| crate::rules::shown_number(n)),
        values.len(),
    )
}

/// [`shown_values`], of `count` values spelled by `values`, of which only
/// the first [`SHOWN_VALUES`] are spelled.
fn shown_list(values: impl Iterator<Item = String>, count: usize) -> String {
    let shown = values.take(SHOWN_VALUES).collect::<Vec<_>>().join(", ");
    match count.checked_sub(SHOWN_VALUES) {
        Some(rest) if rest > 0 => format!("{shown} and {rest} more"),
        _ => shown,
    }
}

/// What a chunk the store never wrote reads as: the array's fill value, or
/// missing when it states none of its type or when the fill only marks
/// what was never written ([`fill_marks_unwritten`]).
#[cfg(feature = "codecs")]
fn unwritten_value(meta: &ArrayMetadata) -> Option<f64> {
    if fill_marks_unwritten(meta) {
        None
    } else {
        meta.fill_value()
    }
}

/// The attributes CF defines as one string each, which a list of one string
/// stands for (#1630).
const CF_STRINGS: [&str; 2] = ["units", "calendar"];

/// A Zarr attribute object as the model's attributes, numbers kept as numbers.
fn attributes_of(object: &Map<String, Value>) -> Vec<Attribute> {
    object
        .iter()
        .map(|(name, value)| {
            // Python's bare NaN and infinities, read as the floats they
            // name, as zarr-python reads them (#2800).
            let number = |v: &Value| v.as_f64().or_else(|| Some(crate::json::non_finite(v)?.1));
            let value = match value {
                marked if crate::json::non_finite(marked).is_some() => {
                    AttributeValue::Numbers(number(marked).into_iter().collect())
                }
                Value::String(text) => AttributeValue::Text(text.clone()),
                // CF reads `units` and `calendar` as one string each, and a
                // NetCDF file's one-string list is that string, so a list of
                // one string is read as it (#1630). Only these two: any other
                // attribute keeps its JSON.
                Value::Array(items)
                    if CF_STRINGS.contains(&name.as_str())
                        && matches!(items.as_slice(), [one @ Value::String(_)]
                            if crate::json::non_finite(one).is_none()) =>
                {
                    AttributeValue::Text(items[0].as_str().unwrap_or_default().to_string())
                }
                Value::Number(n) => match n.as_f64() {
                    Some(v) => AttributeValue::Numbers(vec![v]),
                    None => AttributeValue::Opaque(n.to_string()),
                },
                Value::Array(items)
                    if !items.is_empty() && items.iter().all(|item| number(item).is_some()) =>
                {
                    AttributeValue::Numbers(items.iter().filter_map(number).collect())
                }
                // A boolean, a list of strings, a nested object: kept as the
                // store's own JSON so a host can still show it, a bare NaN
                // in it as written.
                other => AttributeValue::Opaque(crate::json::text(other)),
            };
            Attribute {
                name: name.clone(),
                value,
            }
        })
        .collect()
}

/// The model's element type for a Zarr dtype.
fn element_type(dtype: DType) -> ElementType {
    let bits = u8::try_from(dtype.size * 8).unwrap_or(u8::MAX);
    match dtype.kind {
        ScalarKind::Int => ElementType::Int(bits),
        ScalarKind::Uint => ElementType::Uint(bits),
        ScalarKind::Float => ElementType::Float(bits),
        ScalarKind::Bool => ElementType::Other("bool".to_string()),
    }
}

#[cfg(feature = "codecs")]
/// The product of some extents, refused past [`MAX_REGION_ELEMENTS`].
fn element_count(extents: &[u64]) -> Result<usize, FieldglassError> {
    // Core's check, the one a NetCDF region read makes too, so both reach a
    // host as the same refusal (#942). `MAX_REGION_ELEMENTS` is its cap.
    Ok(fieldglass_core::array::field_element_count(extents)?)
}

/// What a read of the array `meta` describes refuses before it fetches a
/// chunk, for [`ArraySource::undecodable`] (#1136): the decode side not
/// building, which [`read`] builds first. `None` when it builds.
///
/// A chain of kerchunk's `grib` codec builds, and still refuses when the
/// store holds no decoder for it (#2065).
#[cfg(feature = "codecs")]
fn decode_refusal(meta: &ArrayMetadata, grib: GribRef<'_>) -> Option<FieldglassError> {
    match crate::ChunkDecoder::from_metadata(meta) {
        Err(refusal) => Some(refusal),
        Ok(decoder) if decoder.chain().grib().is_some() && grib.is_none() => {
            Some(crate::grib::no_grib_decoder())
        }
        Ok(_) => None,
    }
}

/// Without `codecs` every read refuses, with [`no_codecs`].
#[cfg(not(feature = "codecs"))]
fn decode_refusal(_meta: &ArrayMetadata, _grib: GribRef<'_>) -> Option<FieldglassError> {
    Some(no_codecs())
}

/// The code for [`decode_refusal`]'s refusal of `array`: the codec it names
/// as one this crate does not decode, metadata that does not parse, or
/// anything else unsupported.
fn refusal_cause(refusal: &FieldglassError, array: &StoredArray) -> LeftOutCause {
    let meta = &array.meta;
    #[cfg(feature = "codecs")]
    if let Some(codec) = crate::codec::refused_codec(refusal, meta.codecs()) {
        return LeftOutCause::unsupported_codec(codec);
    }
    // The codec is read, but its chunks are not decoded without a decoder,
    // which to a host is the same thing: this build cannot read `grib`.
    #[cfg(feature = "codecs")]
    if matches!(refusal.kind(), FieldglassError::UnsupportedSection(m) if m == crate::grib::NO_GRIB_DECODER)
    {
        return LeftOutCause::unsupported_codec("grib");
    }
    match refusal.kind() {
        FieldglassError::Parse(_) => LeftOutCause::unreadable_document(array_document(
            meta.zarr_format(),
            array.consolidated,
        )),
        _ => LeftOutCause::Unsupported,
    }
}

#[cfg(feature = "codecs")]
fn read<O: ObjectSource>(
    objects: &O,
    array: &StoredArray,
    region: &[Range<u64>],
    grib: GribRef<'_>,
    exact: Option<Exact<'_>>,
) -> Result<Vec<Option<f64>>, FieldglassError> {
    use crate::ChunkDecoder;

    let meta = &array.meta;
    let grid = meta.grid();
    // Rank and bounds are checked here, before anything is sized or fetched.
    let covering = grid.chunks_covering(region)?;
    let lens: Vec<u64> = region
        .iter()
        .map(|r| r.end.saturating_sub(r.start))
        .collect();
    let count = element_count(&lens)?;
    if covering.is_empty() {
        return Ok(Vec::new());
    }

    // Built per read rather than per array at open: an undecodable codec is
    // this array's failure, and a store full of arrays nobody reads should not
    // pay to build every chain.
    let decoder = ChunkDecoder::from_metadata(meta)?;
    // A chunk of kerchunk's `grib` codec is a GRIB message (#2065), decoded
    // by what the caller gave the store. Refused before anything is fetched.
    let grib = match decoder.chain().grib() {
        Some(_) => Some(grib.ok_or_else(crate::grib::no_grib_decoder)?),
        None => None,
    };
    let chunk_shape = grid.chunk_shape();
    let chunk_len = element_count(chunk_shape)?;
    let fill = match exact {
        Some(Exact { fill: true, .. }) => None,
        _ => unwritten_value(meta),
    };
    let sentinels = exact.map(|e| e.sentinels);

    // What the decode would refuse any stored chunk of this array as, past
    // the ceiling one chunk may decode to, known from the metadata (#2804).
    // It is given before the chunk is fetched or read: in place of naming it
    // for a host to fetch, and, for a source that holds it, once the source
    // says it is there. A chunk the store never wrote is the fill value, as
    // the HDF5 reader reads a chunk its index does not store.
    let mut too_large = decoder.check_ceiling().err();
    let keys = keys_of(array, &covering)?;
    let refs: Vec<&str> = keys.iter().map(String::as_str).collect();
    // A chunk the source was never given is not one the store left unwritten,
    // so it is not the fill value either (#1124). Named, all of them, so a host
    // fetches them in one round; for a shard given by range, the ranges
    // (#1123).
    // Asked once. A source that answers every key itself (a map, a directory)
    // names none, and then nothing below is built: the ranged path costs an
    // unsharded or whole-shard read nothing.
    let ranged = objects.unfetched(&refs);
    if !ranged.is_empty() {
        let owed = sharded::owed_of(objects, array, region, &covering, &keys, &ranged)?;
        // The keys as data, so a host fetches them and reads again (#1171).
        // One the store does not hold is given as absent (a 404). A chunk
        // the decode would refuse as too large is refused first, so a host
        // fetches nothing it cannot read (#2804).
        if !owed.is_empty() {
            if let Some(refusal) = too_large {
                return Err(refusal);
            }
            return Err(FieldglassError::not_fetched(sharded::Owed::keys(&owed)));
        }
    }
    objects.prefetch(&refs)?;
    // Owing nothing, a key the source does not hold whole is a shard it holds
    // by range, read by range.
    let by_range = if ranged.is_empty() {
        None
    } else {
        let sharded = sharded::Sharded::of(array)?.ok_or_else(|| {
            // `Parse`, not `NotFetched` as `PrefetchedObjects::get` would say:
            // `owed_of` just named nothing for this key, so the source
            // contradicted itself (#2667).
            FieldglassError::Parse(format!(
                "{} was given only by range, and is not a shard",
                quoted(&ranged[0])
            ))
        })?;
        let touched = sharded.touched(array, region)?;
        Some((sharded, touched))
    };

    let mut out = vec![fill; count];
    for (index, key) in covering.iter().zip(&keys) {
        // Once a chunk, or a shard (#1527).
        fieldglass_core::cancel::check()?;
        // Asked of the source's size for the key, which a reference document
        // states without a read.
        if too_large.is_some()
            && objects.object_size(key)?.is_some()
            && let Some(refusal) = too_large.take()
        {
            return Err(refusal);
        }
        if let Some(plan) = &by_range
            && ranged.contains(key)
        {
            sharded::read_ranged(
                objects,
                (&decoder, sentinels),
                plan,
                index,
                key,
                region,
                &mut out,
            )?;
            continue;
        }
        // Absent is the fill value, which `out` already holds.
        let Some(stored) = objects.get(key)? else {
            continue;
        };
        // The `grib` codec decodes to floats only (`GribCodec::check`), so
        // `exact`, which is a 64-bit integer array's, never meets it.
        let block = if let Some(grib) = grib {
            decoder.decode_grib_in(&stored, grib, Some(key), || objects.range_origin(key))?
        } else if decoder.is_sharded() {
            shard_block(&decoder, &stored, chunk_shape, fill, sentinels)?
        } else if let Some(sentinels) = sentinels {
            decoder
                .dtype()
                .read_masked(&decoder.decode(&stored)?, sentinels)?
        } else {
            // The decoded bytes are freed before the values are wrapped, so
            // the chunk is held twice at most, not three times (#743).
            decoder
                .decode_raw_values(&stored)?
                .into_iter()
                .map(Some)
                .collect()
        };
        if block.len() != chunk_len {
            return Err(FieldglassError::Parse(format!(
                "chunk {key} decoded to {}, not the {chunk_len} its shape holds",
                counted(block.len(), "element"),
                key = quoted(key)
            )));
        }
        let origin: Vec<u64> = index.iter().zip(chunk_shape).map(|(i, c)| i * c).collect();
        fieldglass_core::array::copy_block(&block, chunk_shape, &origin, region, &mut out);
    }
    Ok(out)
}

/// A read of `region` of an array of a kerchunk reference read at a longer
/// shape than its own (#2694): `held`, the part of it the array's own shape
/// holds, read as any region is, and the rest missing. A NetCDF-4 variable
/// written to fewer records than its unlimited dimension reads so, where
/// netCDF-C reads the records past its dataset as its fill value: the
/// reference does not say whether that fill is a `_FillValue` a reader
/// masks, and a v3 `fill_value` never is, so a fill there would be drawn
/// as data the file never held. What the array's last chunk holds past its
/// own shape is not read.
#[cfg(feature = "codecs")]
fn read_presented<O: ObjectSource>(
    objects: &O,
    array: &StoredArray,
    region: &[Range<u64>],
    held: &[Range<u64>],
    grib: GribRef<'_>,
    exact: Option<Exact<'_>>,
) -> Result<Vec<Option<f64>>, FieldglassError> {
    let lens: Vec<u64> = region
        .iter()
        .map(|r| r.end.saturating_sub(r.start))
        .collect();
    let mut out = vec![None; element_count(&lens)?];
    if out.is_empty() {
        return Ok(out);
    }
    let block = read(objects, array, held, grib, exact)?;
    if !block.is_empty() {
        let shape: Vec<u64> = held.iter().map(|r| r.end - r.start).collect();
        let origin: Vec<u64> = held.iter().map(|r| r.start).collect();
        fieldglass_core::array::copy_block(&block, &shape, &origin, region, &mut out);
    }
    Ok(out)
}

#[cfg(not(feature = "codecs"))]
fn read_presented<O: ObjectSource>(
    _objects: &O,
    _array: &StoredArray,
    _region: &[Range<u64>],
    _held: &[Range<u64>],
    _grib: GribRef<'_>,
    _exact: Option<Exact<'_>>,
) -> Result<Vec<Option<f64>>, FieldglassError> {
    Err(no_codecs())
}

/// One shard, as the full block of values it covers: each inner chunk it
/// holds in its place, and the fill value where it holds none.
///
/// The shard comes back in the array's own axis order, whatever a `transpose`
/// before the sharding codec stored it in (#1343), so the inner chunk shape is
/// read off it rather than off the codec, which states it in the stored order.
#[cfg(feature = "codecs")]
fn shard_block(
    decoder: &crate::ChunkDecoder,
    stored: &[u8],
    shard_shape: &[u64],
    fill: Option<f64>,
    exact: Option<&fieldglass_core::array::ExactSentinels>,
) -> Result<Vec<Option<f64>>, FieldglassError> {
    let shard = decoder.decode_shard(stored)?;
    let per_shard: Vec<u64> = shard.chunks_per_shard().iter().map(|&n| n as u64).collect();
    // A whole number of inner chunks per shard, none of them empty: the
    // decode checked the grid divides the shard.
    let inner: Vec<u64> = shard_shape
        .iter()
        .zip(&per_shard)
        .map(|(&extent, &per)| extent.checked_div(per).unwrap_or(0))
        .collect();
    let whole: Vec<Range<u64>> = shard_shape.iter().map(|&n| 0..n).collect();
    let mut out = vec![fill; element_count(shard_shape)?];
    for position in 0..shard.len() {
        let Some(bytes) = shard.chunk(position) else {
            continue;
        };
        let values = element_values(decoder.dtype(), bytes, exact)?;
        // The inner chunks are in the C order of the inner grid.
        let mut rest = position as u64;
        let mut origin = vec![0u64; per_shard.len()];
        for axis in (0..per_shard.len()).rev() {
            origin[axis] = (rest % per_shard[axis]) * inner[axis];
            rest /= per_shard[axis];
        }
        fieldglass_core::array::copy_block(&values, &inner, &origin, &whole, &mut out);
    }
    Ok(out)
}

#[cfg(not(feature = "codecs"))]
fn read<O: ObjectSource>(
    _objects: &O,
    _array: &StoredArray,
    _region: &[Range<u64>],
    _grib: GribRef<'_>,
    _exact: Option<Exact<'_>>,
) -> Result<Vec<Option<f64>>, FieldglassError> {
    Err(no_codecs())
}

/// What every read refuses with in a build without `codecs`.
#[cfg(not(feature = "codecs"))]
fn no_codecs() -> FieldglassError {
    FieldglassError::UnsupportedSection(
        "this build of fieldglass-zarr has no `codecs` feature, so it reads metadata \
         and cannot decode a chunk"
            .to_string(),
    )
}

#[cfg(all(test, feature = "codecs"))]
mod tests {
    use super::*;
    use fieldglass_core::array::copy_block;

    /// The objects of a kerchunk reference, as `fieldglass-fetchplan`'s
    /// `KerchunkObjects` serves them (#2694).
    #[derive(Debug)]
    struct Reference(fieldglass_core::bytes::MemoryObjects);

    impl ObjectSource for Reference {
        fn get(&self, key: &str) -> Result<Option<std::borrow::Cow<'_, [u8]>>, FieldglassError> {
            self.0.get(key)
        }

        fn list(&self, prefix: &str) -> Result<Vec<String>, FieldglassError> {
            self.0.list(prefix)
        }

        fn is_kerchunk_reference(&self) -> bool {
            true
        }
    }

    #[derive(Debug)]
    struct NoGrib;
    impl crate::GribDecode for NoGrib {
        fn decode(&self, _: crate::GribRequest<'_>) -> Result<crate::GribDecoded, FieldglassError> {
            unreachable!("no chunk is read")
        }
    }

    /// A store none of whose arrays names kerchunk's `grib` codec keeps no
    /// decoder, so giving one to every store allocates nothing and leaves an
    /// open store's measured size alone (#743, #2065). One that names it
    /// keeps it.
    #[test]
    fn a_grib_decoder_is_kept_only_by_a_store_that_uses_the_codec() {
        let plain = ZarrStore::open(consolidated(&[".zgroup", "t/.zarray"])).expect("opens");
        assert!(!plain.needs_grib_decoder());
        let plain = plain.with_grib_decoder(std::sync::Arc::new(NoGrib));
        assert!(plain.notes.is_none());
        let grib = fieldglass_core::bytes::MemoryObjects::from_iter([
            (".zgroup".to_string(), br#"{"zarr_format": 2}"#.to_vec()),
            (
                "t/.zarray".to_string(),
                br#"{"zarr_format": 2, "shape": [1], "chunks": [1], "dtype": "<f8",
                    "fill_value": null, "order": "C", "compressor": null,
                    "filters": [{"id": "grib", "var": "t"}]}"#
                    .to_vec(),
            ),
        ]);
        let store = ZarrStore::open(grib).expect("opens");
        assert!(store.needs_grib_decoder());
        let store = store.with_grib_decoder(std::sync::Arc::new(NoGrib));
        assert!(store.grib().is_some());
    }

    /// Holding a decoder must not cost a store the auto traits it had
    /// before it could hold one (#2065): `GribDecode` requires
    /// `RefUnwindSafe` for this.
    #[test]
    fn a_store_stays_unwind_safe_and_shareable() {
        fn auto<T: Send + Sync + std::panic::UnwindSafe + std::panic::RefUnwindSafe>() {}
        auto::<ZarrStore<fieldglass_core::bytes::MemoryObjects>>();
    }

    fn zarray() -> Value {
        serde_json::json!({"zarr_format": 2, "shape": [2, 2], "chunks": [2, 2],
            "dtype": "<i2", "fill_value": 0, "compressor": null, "filters": null,
            "order": "C"})
    }

    fn consolidated(keys: &[&str]) -> fieldglass_core::bytes::MemoryObjects {
        let metadata: Map<String, Value> = keys
            .iter()
            .map(|k| {
                let doc = if k.ends_with(".zarray") {
                    zarray()
                } else {
                    serde_json::json!({"zarr_format": 2})
                };
                ((*k).to_string(), doc)
            })
            .collect();
        let doc = serde_json::json!({"zarr_consolidated_format": 1, "metadata": metadata});
        fieldglass_core::bytes::MemoryObjects::from_iter([(
            ".zmetadata",
            doc.to_string().into_bytes(),
        )])
    }

    /// Each finding as `(rule, action, object)`, the three a test holds a
    /// repair to.
    fn found<O: ObjectSource>(store: &ZarrStore<O>) -> Vec<(&'static str, &'static str, String)> {
        store
            .findings()
            .iter()
            .map(|f| {
                (
                    f.rule().id(),
                    f.action().name(),
                    f.object().unwrap_or_default().to_string(),
                )
            })
            .collect()
    }

    /// Each finding about a v3 root's `consolidated_metadata` as `(rule,
    /// action, path)`: its object is the root's `zarr.json`, and the path is
    /// its `found`, as written (#2511).
    fn found_in_root<O: ObjectSource>(
        store: &ZarrStore<O>,
    ) -> Vec<(&'static str, &'static str, String)> {
        store
            .findings()
            .iter()
            .map(|f| {
                assert_eq!(f.object(), Some("zarr.json"), "{}", f.message());
                (
                    f.rule().id(),
                    f.action().name(),
                    f.found().unwrap_or_default().to_string(),
                )
            })
            .collect()
    }

    /// Each finding's message.
    fn said<O: ObjectSource>(store: &ZarrStore<O>) -> Vec<String> {
        store
            .findings()
            .iter()
            .map(|f| f.message().to_string())
            .collect()
    }

    fn open_with(documents: &[(&str, &str)]) -> ZarrStore<fieldglass_core::bytes::MemoryObjects> {
        ZarrStore::open(fieldglass_core::bytes::MemoryObjects::from_iter(
            documents
                .iter()
                .map(|(k, v)| ((*k).to_string(), v.as_bytes().to_vec())),
        ))
        .expect("opens")
    }

    /// A clash in a group is with the array of that group that gave the
    /// dimension its length first, not one in another group that gives it
    /// another length (#2389), and leaves the array on anonymous axes of its
    /// own with a note (#2459). Its note follows a note about attributes
    /// that are not an object, and then counts the loss.
    #[test]
    fn a_clash_in_a_group_is_with_the_array_that_gave_the_length() {
        let array = |len: u64, dim: &str, attributes: &str| {
            format!(
                r#"{{"zarr_format": 3, "node_type": "array", "shape": [{len}],
                "data_type": "int16", "chunk_grid": {{"name": "regular",
                "configuration": {{"chunk_shape": [{len}]}}}},
                "chunk_key_encoding": {{"name": "default"}}, "fill_value": 0,
                "codecs": [{{"name": "bytes", "configuration": {{"endian": "little"}}}}],
                "dimension_names": ["{dim}"], "attributes": {attributes}}}"#
            )
        };
        let store = open_with(&[
            ("zarr.json", r#"{"zarr_format": 3, "node_type": "group"}"#),
            ("g/zarr.json", r#"{"zarr_format": 3, "node_type": "group"}"#),
            ("top/zarr.json", &array(9, "x", "{}")),
            ("g/a/zarr.json", &array(4, "t", "{}")),
            ("g/b/zarr.json", &array(4, "x", "{}")),
            ("g/c/zarr.json", &array(4, "x", "{}")),
            ("g/d/zarr.json", &array(5, "x", "{}")),
            ("g/e/zarr.json", &array(6, "x", "[]")),
        ]);
        assert!(store.left_out().is_empty(), "{:?}", store.left_out());
        let dims = |name: &str| store.array(name).expect("listed").dimensions.clone();
        assert_eq!(dims("top"), ["x"]);
        assert_eq!(dims("g/c"), ["x"]);
        assert_eq!(dims("g/d"), ["phony_dim_0"]);
        assert_eq!(dims("g/e"), ["phony_dim_1"]);
        assert_eq!(
            store.attributes_not_read("g/d").as_deref(),
            Some(
                r#""dimension_names" not read: its dimension "x" has 4 values but this axis has 5, so its axes are unnamed."#
            )
        );
        assert_eq!(
            store.unread_attribute_names("g/d").map(|n| n.unnamed()),
            Some(0)
        );
        assert_eq!(
            store.attributes_not_read("g/e").as_deref(),
            Some(
                "the `attributes` of its zarr.json holds a list, not an object, so none of \
                 the attributes in it were read; \"dimension_names\" not read: its dimension \
                 \"x\" has 4 values but this axis has 6, so its axes are unnamed."
            )
        );
        assert_eq!(
            store.unread_attribute_names("g/e").map(|n| n.unnamed()),
            Some(1)
        );
        assert_eq!(store.attributes_not_read("g/c"), None);
    }

    /// Only a one-dimensional array of the group named after the dimension
    /// it names is its coordinate: not `y` on `t`, nor `g/b` for a root
    /// dimension spelled `g/b`, whose path it shares (#2459).
    #[test]
    fn a_coordinate_is_named_after_its_own_dimension() {
        let array = |len: u64, dim: &str| {
            format!(
                r#"{{"zarr_format": 3, "node_type": "array", "shape": [{len}],
                "data_type": "int16", "chunk_grid": {{"name": "regular",
                "configuration": {{"chunk_shape": [{len}]}}}},
                "chunk_key_encoding": {{"name": "default"}}, "fill_value": 0,
                "codecs": [{{"name": "bytes", "configuration": {{"endian": "little"}}}}],
                "dimension_names": ["{dim}"]}}"#
            )
        };
        let store = open_with(&[
            ("zarr.json", r#"{"zarr_format": 3, "node_type": "group"}"#),
            ("g/zarr.json", r#"{"zarr_format": 3, "node_type": "group"}"#),
            ("a/zarr.json", &array(3, "y")),
            ("b/zarr.json", &array(2, "g/b")),
            ("g/b/zarr.json", &array(6, "g/b")),
            ("y/zarr.json", &array(5, "t")),
        ]);
        let dims = |name: &str| store.array(name).expect("listed").dimensions.clone();
        assert_eq!(dims("a"), ["y"]);
        assert_eq!(dims("b"), ["g/b"]);
        assert_eq!(dims("y"), ["t"]);
        assert_eq!(store.attributes_not_read("a"), None);
        assert_eq!(store.attributes_not_read("b"), None);
    }

    /// A clashing array that sorts before an unnamed one does not take the
    /// unnamed one's `phony_dim_N`: its anonymous axes are numbered after
    /// every other array's, as NetCDF-4 numbers such a variable last, so
    /// `c` is `phony_dim_0` as when `b` was left out (#2459).
    #[test]
    fn a_clashing_array_is_numbered_after_the_unnamed_ones() {
        let array = |shape: &str, names: &str| {
            format!(
                r#"{{"zarr_format": 3, "node_type": "array", "shape": {shape},
                "data_type": "int16", "chunk_grid": {{"name": "regular",
                "configuration": {{"chunk_shape": {shape}}}}},
                "chunk_key_encoding": {{"name": "default"}}, "fill_value": 0,
                "codecs": [{{"name": "bytes", "configuration": {{"endian": "little"}}}}]
                {names}}}"#
            )
        };
        for (b, b_axes) in [
            (
                array("[5]", r#", "dimension_names": ["x"]"#),
                vec!["phony_dim_1"],
            ),
            (
                array("[5, 4]", r#", "dimension_names": ["x", "y"]"#),
                vec!["phony_dim_1", "phony_dim_2"],
            ),
        ] {
            let store = open_with(&[
                ("zarr.json", r#"{"zarr_format": 3, "node_type": "group"}"#),
                (
                    "a/zarr.json",
                    &array("[3]", r#", "dimension_names": ["x"]"#),
                ),
                ("b/zarr.json", &b),
                ("c/zarr.json", &array("[7]", "")),
            ]);
            let dims = |name: &str| store.array(name).expect("listed").dimensions.clone();
            assert_eq!(dims("a"), ["x"]);
            assert_eq!(dims("c"), ["phony_dim_0"]);
            assert_eq!(dims("b"), b_axes);
        }
    }

    /// One v2 array of [`short_axis_store`]: its name, shape, chunk shape,
    /// dimension names, `fill_value` and the values of its first chunk.
    type ShortAxisArray<'a> = (
        &'a str,
        &'a [u64],
        &'a [u64],
        &'a [&'a str],
        &'a str,
        &'a [i16],
    );

    /// The objects of a v2 store of `arrays`, each of `shape`, one chunk of
    /// `chunk`, on `names`, with `fill`, and its chunk of `values` when it
    /// has any. With `.zmetadata` and not a `.zgroup` and the arrays'
    /// documents when `consolidated`.
    fn short_axis_objects(
        arrays: &[ShortAxisArray<'_>],
        consolidated: bool,
    ) -> fieldglass_core::bytes::MemoryObjects {
        let mut documents = vec![(".zgroup".to_string(), serde_json::json!({"zarr_format": 2}))];
        let mut chunks = Vec::new();
        for (name, shape, chunk, names, fill, values) in arrays {
            let fill: Value = serde_json::from_str(fill).expect("JSON");
            documents.push((
                format!("{name}/.zarray"),
                serde_json::json!({
                    "zarr_format": 2, "shape": shape, "chunks": chunk, "dtype": "<i2",
                    "fill_value": fill, "order": "C", "compressor": null, "filters": null,
                }),
            ));
            documents.push((
                format!("{name}/.zattrs"),
                serde_json::json!({ "_ARRAY_DIMENSIONS": names }),
            ));
            if !values.is_empty() {
                let key = vec!["0"; shape.len()].join(".");
                chunks.push((
                    format!("{name}/{key}"),
                    values
                        .iter()
                        .flat_map(|v| v.to_le_bytes())
                        .collect::<Vec<u8>>(),
                ));
            }
        }
        let documents: Vec<(String, Vec<u8>)> = if consolidated {
            let metadata: Map<String, Value> = documents.into_iter().collect();
            let doc = serde_json::json!({"zarr_consolidated_format": 1, "metadata": metadata});
            vec![(".zmetadata".to_string(), doc.to_string().into_bytes())]
        } else {
            documents
                .into_iter()
                .map(|(key, doc)| (key, doc.to_string().into_bytes()))
                .collect()
        };
        fieldglass_core::bytes::MemoryObjects::from_iter(documents.into_iter().chain(chunks))
    }

    /// A kerchunk reference to the v2 store of `arrays`
    /// ([`short_axis_objects`]).
    fn short_axis_store(arrays: &[ShortAxisArray<'_>]) -> ZarrStore<Reference> {
        ZarrStore::open(Reference(short_axis_objects(arrays, false))).expect("opens")
    }

    /// Over a kerchunk reference, an array shorter on a dimension than
    /// another array of its group gives it, with no coordinate, is read at
    /// the longest length, missing past its own shape, whichever sorts
    /// first, with a finding (#2694). A NetCDF-4 variable written to fewer
    /// records than its unlimited dimension reaches a reference so. What
    /// its chunk holds past its own shape is not read.
    #[test]
    // A region over a one-dimensional array is a slice of one range.
    #[allow(clippy::single_range_in_vec_init)]
    fn a_shorter_axis_is_read_at_its_dimensions_length() {
        for (short, long) in [("a", "b"), ("b", "a")] {
            let store = short_axis_store(&[
                (short, &[2], &[4], &["t"], "null", &[1, 2, 99, 99]),
                (long, &[4], &[4], &["t"], "null", &[5, 6, 7, 8]),
            ]);
            let dims = |name: &str| store.array(name).expect("listed").dimensions.clone();
            assert_eq!(dims(short), ["t"], "{short}");
            assert_eq!(dims(long), ["t"], "{short}");
            assert_eq!(store.group().dimensions.len(), 1);
            assert_eq!(store.group().dimensions[0].length, 4);
            assert_eq!(store.attributes_not_read(short), None);
            assert_eq!(store.attributes_not_read(long), None);
            // The grid is the array's own.
            assert_eq!(
                store
                    .array(short)
                    .unwrap()
                    .chunk_grid
                    .as_ref()
                    .unwrap()
                    .shape(),
                [2]
            );
            assert_eq!(
                store.read_region(short, &[0..4]).unwrap(),
                [Some(1.0), Some(2.0), None, None]
            );
            assert_eq!(
                store.read_region(short, &[1..3]).unwrap(),
                [Some(2.0), None]
            );
            assert_eq!(store.read_region(short, &[2..4]).unwrap(), [None, None]);
            assert_eq!(store.read_region(short, &[3..4]).unwrap(), [None]);
            assert_eq!(store.read_region(short, &[2..2]).unwrap(), []);
            assert_eq!(
                store.read_region(long, &[0..4]).unwrap(),
                [Some(5.0), Some(6.0), Some(7.0), Some(8.0)]
            );
            assert!(matches!(
                store.read_region(short, &[0..5]),
                Err(FieldglassError::Array(
                    fieldglass_core::array::ArrayError::PointOutOfRange {
                        axis: 0,
                        index: 5,
                        extent: 4
                    }
                ))
            ));
            assert!(matches!(
                store.read_region(short, &[0..1, 0..1]),
                Err(FieldglassError::Array(
                    fieldglass_core::array::ArrayError::WrongRank {
                        expected: 1,
                        found: 2
                    }
                ))
            ));
            let keys = |region: &[Range<u64>]| -> Vec<String> {
                store
                    .chunk_keys(short, region)
                    .unwrap()
                    .into_iter()
                    .map(|(_, key)| key)
                    .collect()
            };
            assert_eq!(keys(&[0..4]), [format!("{short}/0")]);
            assert!(keys(&[2..4]).is_empty());
            assert!(keys(&[3..4]).is_empty());
            assert!(store.chunk_keys(short, &[0..5]).is_err());
            assert!(store.unfetched_keys_for(short, &[0..4]).unwrap().is_empty());
            assert!(store.unfetched_keys_for(short, &[0..5]).is_err());

            let findings = store.findings();
            assert_eq!(findings.len(), 1, "{findings:?}");
            let f = &findings[0];
            assert_eq!(f.rule(), &crate::rules::DIMENSION_LENGTH);
            assert_eq!(f.action(), ReaderAction::Repaired);
            assert_eq!(f.object(), Some(format!("{short}/.zarray").as_str()));
            assert_eq!(f.location().variable.as_deref(), Some(short));
            assert_eq!(f.found(), Some("2"));
            assert_eq!(f.used(), Some("4"));
            assert_eq!(
                f.message(),
                format!(
                    "the axis of \"{short}\" on its dimension \"t\" has 2 values in \
                     \"{short}/.zarray\", where the dimension has 4; it is read 4 long, \
                     and missing past its own values"
                )
            );
        }
    }

    /// Past its own shape an array of a reference reads missing, whatever
    /// fill value it states: `null`, a number, and a v3 `fill_value`, which
    /// is never a `_FillValue`, so a fill there would be drawn as data.
    #[test]
    fn a_shorter_axis_reads_missing_past_its_shape() {
        let past = [Some(1.0), Some(2.0), Some(3.0), Some(4.0), None, None];
        for fill in ["null", "-9"] {
            let store = short_axis_store(&[
                ("a", &[2, 2], &[2, 2], &["t", "y"], fill, &[1, 2, 3, 4]),
                ("b", &[3, 2], &[3, 2], &["t", "y"], "0", &[]),
            ]);
            assert_eq!(
                store.read_region("a", &[0..3, 0..2]).unwrap(),
                past,
                "{fill}"
            );
            assert_eq!(
                store.read_region("a", &[1..3, 1..2]).unwrap(),
                [Some(4.0), None],
                "{fill}"
            );
        }

        let array = |shape: &str| {
            format!(
                r#"{{"zarr_format": 3, "node_type": "array", "shape": {shape},
                "data_type": "int16", "chunk_grid": {{"name": "regular",
                "configuration": {{"chunk_shape": {shape}}}}},
                "chunk_key_encoding": {{"name": "default"}}, "fill_value": -9,
                "codecs": [{{"name": "bytes", "configuration": {{"endian": "little"}}}}],
                "dimension_names": ["t", "y"]}}"#
            )
            .into_bytes()
        };
        let store = ZarrStore::open(Reference(fieldglass_core::bytes::MemoryObjects::from_iter(
            [
                (
                    "zarr.json",
                    br#"{"zarr_format": 3, "node_type": "group"}"#.to_vec(),
                ),
                ("a/zarr.json", array("[2, 2]")),
                (
                    "a/c/0/0",
                    [1i16, 2, 3, 4]
                        .iter()
                        .flat_map(|v| v.to_le_bytes())
                        .collect(),
                ),
                ("b/zarr.json", array("[3, 2]")),
            ],
        )))
        .expect("opens");
        assert_eq!(store.read_region("a", &[0..3, 0..2]).unwrap(), past);
        // Within its own shape, a chunk never written is its fill, as ever.
        assert_eq!(
            store.read_region("b", &[0..1, 0..2]).unwrap(),
            [Some(-9.0), Some(-9.0)]
        );
        assert_eq!(
            store.findings()[0].object(),
            Some("a/zarr.json"),
            "{:?}",
            store.findings()
        );
    }

    /// A store that is not a reference reads as #2459 has it, whatever
    /// its arrays: the first array to name a dimension gives it its length,
    /// an array of another length is on anonymous axes with a note, and
    /// nothing is read past an array's own shape.
    #[test]
    // A region over a one-dimensional array is a slice of one range.
    #[allow(clippy::single_range_in_vec_init)]
    fn a_store_that_is_not_a_reference_keeps_its_own_lengths() {
        let arrays: [ShortAxisArray<'_>; 2] = [
            ("a", &[2], &[2], &["t"], "null", &[1, 2]),
            ("b", &[4], &[4], &["t"], "null", &[5, 6, 7, 8]),
        ];
        for consolidated in [false, true] {
            let store = ZarrStore::open(short_axis_objects(&arrays, consolidated)).unwrap();
            let dims = |name: &str| store.array(name).expect("listed").dimensions.clone();
            assert_eq!(dims("a"), ["t"]);
            assert_eq!(dims("b"), ["phony_dim_0"]);
            assert_eq!(
                store.attributes_not_read("b").as_deref(),
                Some(
                    r#"attribute "_ARRAY_DIMENSIONS" not read: its dimension "t" has 2 values but this axis has 4, so its axes are unnamed."#
                )
            );
            assert!(store.findings().is_empty(), "{:?}", store.findings());
            assert!(store.read_region("a", &[0..4]).is_err());
            assert!(store.chunk_keys("a", &[0..4]).is_err());
        }
    }

    /// A `phony_dim_N` stated on an axis other than `N` is a name the file
    /// gave, which kerchunk never writes, and proves the name real at any
    /// length: `b`'s and `c`'s placeholders share it, and the dimension
    /// takes the longest, 7, with a finding for each shorter array (#2694,
    /// #2746).
    #[test]
    fn a_name_off_its_own_axis_proves_a_phony_dim_real() {
        let store = short_axis_store(&[
            ("a", &[2, 5], &[2, 5], &["x", "phony_dim_0"], "null", &[]),
            ("b", &[5], &[5], &["phony_dim_0"], "null", &[]),
            ("c", &[7], &[7], &["phony_dim_0"], "null", &[]),
        ]);
        let dims = |name: &str| store.array(name).expect("listed").dimensions.clone();
        assert_eq!(dims("a"), ["x", "phony_dim_0"]);
        assert_eq!(dims("b"), ["phony_dim_0"]);
        assert_eq!(dims("c"), ["phony_dim_0"]);
        let mut lengths: Vec<_> = store
            .group()
            .dimensions
            .iter()
            .map(|d| (d.name.as_str(), d.length))
            .collect();
        lengths.sort_unstable();
        assert_eq!(lengths, [("phony_dim_0", 7), ("x", 2)]);
        let mut short: Vec<_> = store
            .findings()
            .iter()
            .map(|f| {
                (
                    f.rule().id().to_string(),
                    f.location().variable.clone().unwrap_or_default(),
                )
            })
            .collect();
        short.sort();
        let rule = |array: &str| ("zarr.dimension.length".to_string(), array.to_string());
        assert_eq!(short, [rule("a"), rule("b")]);
    }

    /// `phony_dim_1` on axis 2 is no placeholder of kerchunk's, which would
    /// be `phony_dim_2`, so it is kept, though nothing else in the group
    /// names it. `phony_dim_10` on axis 10, which nothing else names, is
    /// one, and is named by extent.
    #[test]
    fn only_an_axis_s_own_number_is_its_placeholder() {
        let store = short_axis_store(&[(
            "a",
            &[2, 3, 5],
            &[2, 3, 5],
            &["x", "y", "phony_dim_1"],
            "null",
            &[],
        )]);
        assert_eq!(
            store.array("a").expect("listed").dimensions,
            ["x", "y", "phony_dim_1"]
        );
        let mut names: Vec<String> = (0..10).map(|n| format!("d{n}")).collect();
        names.push("phony_dim_10".to_string());
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let store = short_axis_store(&[("a", &[1; 11], &[1; 11], &names, "null", &[])]);
        let mut expected = names[..10].to_vec();
        expected.push("phony_dim_0");
        assert_eq!(store.array("a").expect("listed").dimensions, expected);
    }

    /// A proof is its group's: `g/s` proves `phony_dim_1` real in `g`, and
    /// not in `h`, whose placeholders are named by extent, so `h/b` shares
    /// `h/a`'s second axis (#2746).
    #[test]
    fn a_phony_dim_proven_in_one_group_is_not_proven_in_another() {
        let store = short_axis_store(&[
            ("g/s", &[4], &[4], &["phony_dim_1"], "null", &[]),
            (
                "h/a",
                &[3, 4],
                &[3, 4],
                &["phony_dim_0", "phony_dim_1"],
                "null",
                &[],
            ),
            ("h/b", &[4], &[4], &["phony_dim_0"], "null", &[]),
        ]);
        let dims = |name: &str| store.array(name).expect("listed").dimensions.clone();
        assert_eq!(dims("g/s"), ["phony_dim_1"]);
        assert_eq!(dims("h/a"), ["phony_dim_0", "phony_dim_1"]);
        assert_eq!(dims("h/b"), ["phony_dim_1"]);
    }

    /// A name stated off its own axis proves it at any length, a longer
    /// placeholder as a shorter one: `s` is 2 and `a` 6 on it, which is
    /// then 6 long, `s` read missing past its 2, and so for `c` beside a
    /// whole chunk of `s`. A proof only by an array named after the
    /// dimension asks the length, unless its chunk is longer than it, which
    /// shows the dimension is unlimited (#2746).
    #[test]
    // A region over a one-dimensional array is a slice of one range.
    #[allow(clippy::single_range_in_vec_init)]
    fn an_extensible_proof_proves_a_phony_dim_at_any_length() {
        let store = short_axis_store(&[
            (
                "a",
                &[3, 6],
                &[3, 6],
                &["phony_dim_0", "phony_dim_1"],
                "null",
                &[],
            ),
            (
                "s",
                &[2],
                &[8],
                &["phony_dim_1"],
                "null",
                &[1, 2, 0, 0, 0, 0, 0, 0],
            ),
        ]);
        let dims = |name: &str| store.array(name).expect("listed").dimensions.clone();
        assert_eq!(dims("a"), ["phony_dim_0", "phony_dim_1"]);
        assert_eq!(dims("s"), ["phony_dim_1"]);
        assert_eq!(
            store.read_region("s", &[0..6]).unwrap(),
            [Some(1.0), Some(2.0), None, None, None, None]
        );
        let store = short_axis_store(&[
            (
                "c",
                &[3, 5],
                &[3, 5],
                &["phony_dim_0", "phony_dim_1"],
                "null",
                &[],
            ),
            ("s", &[2], &[2], &["phony_dim_1"], "null", &[]),
        ]);
        let dims = |name: &str| store.array(name).expect("listed").dimensions.clone();
        assert_eq!(dims("c"), ["phony_dim_0", "phony_dim_1"]);
        for (chunk, expected) in [(2, "phony_dim_1"), (8, "phony_dim_0")] {
            let store = short_axis_store(&[
                ("c", &[5], &[5], &["phony_dim_0"], "null", &[]),
                ("phony_dim_0", &[2], &[chunk], &["phony_dim_0"], "null", &[]),
            ]);
            assert_eq!(
                store.array("c").expect("listed").dimensions,
                [expected],
                "chunk {chunk}"
            );
            assert_eq!(
                store.array("phony_dim_0").expect("listed").dimensions,
                ["phony_dim_0"]
            );
        }
    }

    /// Every dimension of `store`'s tree, path-qualified, with its length.
    fn tree_dimensions<O: ObjectSource>(store: &ZarrStore<O>) -> Vec<(String, u64)> {
        let mut dims: Vec<_> = store
            .group()
            .dimensions_qualified()
            .into_iter()
            .map(|(name, d)| (name, d.length))
            .collect();
        dims.sort();
        dims
    }

    fn dim(name: &str, length: u64) -> (String, u64) {
        (name.to_string(), length)
    }

    /// Over a reference, a name alone in a group is the dimension of the
    /// nearest group that declares it, as kerchunk names a dimension scale
    /// of the root (#2751): `g/q` and `g/h/r` are on the root's `t`, which
    /// can grow, as the chunk of its coordinate is longer than it (#2776),
    /// and which is as long as the longest of them, though the root's `a`,
    /// which sorts first, gives it 1, and `g/s`, 2 long, reads missing
    /// past its shape, with a finding. `g/k`'s `z`, which no group above
    /// declares, is its own group's, and `g/h/b`'s too, though `g/h/b` sorts
    /// first: an enclosing group is read first.
    #[test]
    // A region over a one-dimensional array is a slice of one range.
    #[allow(clippy::single_range_in_vec_init)]
    fn a_name_alone_is_the_nearest_enclosing_groups_dimension() {
        let store = short_axis_store(&[
            ("a", &[1], &[1], &["t"], "null", &[]),
            ("t", &[2], &[4], &["t"], "null", &[10, 20, 99, 99]),
            ("g/q", &[3], &[3], &["t"], "null", &[]),
            ("g/s", &[2], &[2], &["t"], "null", &[1, 2]),
            ("g/h/r", &[4], &[4], &["t"], "null", &[]),
            ("g/k", &[5], &[5], &["z"], "null", &[]),
            ("g/h/b", &[5], &[5], &["z"], "null", &[]),
        ]);
        assert_eq!(tree_dimensions(&store), [dim("g/z", 5), dim("t", 4)]);
        let dims = |name: &str| store.array(name).expect("listed").dimensions.clone();
        for array in ["a", "t", "g/q", "g/s", "g/h/r"] {
            assert_eq!(dims(array), ["t"], "{array}");
        }
        assert_eq!(dims("g/h/b"), ["z"]);
        assert_eq!(
            store.read_region("g/s", &[0..4]).unwrap(),
            [Some(1.0), Some(2.0), None, None]
        );
        assert_eq!(
            store.read_region("t", &[0..4]).unwrap(),
            [Some(10.0), Some(20.0), None, None]
        );
        let mut short: Vec<_> = store
            .findings()
            .iter()
            .map(|f| f.location().variable.clone().unwrap_or_default())
            .collect();
        short.sort();
        assert_eq!(short, ["a", "g/q", "g/s", "t"]);
    }

    /// A name with a `/` is a path from the root, as kerchunk names a scale
    /// of a group (#2751): `g/y` is `g`'s `y`, from `g` and from `g/h`, and
    /// the coordinate `g/y` is on it. Stated in its own group's path, a name
    /// alone is that group's over the root's: `g/t` and `t` in `g` are one
    /// dimension, and `g/h/c`'s `t` is `g`'s too, the nearer.
    #[test]
    fn a_path_is_the_dimension_of_the_group_it_names() {
        let store = short_axis_store(&[
            ("t", &[2], &[2], &["t"], "null", &[]),
            ("g/y", &[3], &[3], &["g/y"], "null", &[]),
            ("x", &[2], &[2], &["x"], "null", &[]),
            ("g/w", &[3, 2], &[3, 2], &["g/y", "x"], "null", &[]),
            ("g/h/r", &[3], &[3], &["g/y"], "null", &[]),
            ("g/a", &[6], &[6], &["g/t"], "null", &[]),
            ("g/b", &[6], &[6], &["t"], "null", &[]),
            ("g/h/c", &[6], &[6], &["t"], "null", &[]),
        ]);
        assert_eq!(
            tree_dimensions(&store),
            [dim("g/t", 6), dim("g/y", 3), dim("t", 2), dim("x", 2)]
        );
        let dims = |name: &str| store.array(name).expect("listed").dimensions.clone();
        assert_eq!(dims("g/y"), ["y"]);
        assert_eq!(dims("g/w"), ["y", "x"]);
        assert_eq!(dims("g/h/r"), ["y"]);
        assert_eq!(dims("g/a"), ["t"]);
        assert_eq!(dims("g/b"), ["t"]);
        assert_eq!(dims("g/h/c"), ["t"]);
        // Nothing was repaired.
        assert!(store.findings().is_empty(), "{:?}", store.findings());
    }

    /// A path that names no group enclosing the array, or has an empty
    /// segment, is a name like any other, read as the store states it: the
    /// root's `g/z` and `/y`, `g`'s sibling `h/y`, and `g//y` and `g/` in
    /// `g`. As a name, `/y` in `g` is the root's, of one length (#2751).
    #[test]
    fn a_path_to_no_enclosing_group_is_a_name() {
        let store = short_axis_store(&[
            ("a", &[2], &[2], &["g/z"], "null", &[]),
            ("b", &[8], &[8], &["/y"], "null", &[]),
            ("g/b", &[3], &[3], &["h/y"], "null", &[]),
            ("g/c", &[4], &[4], &["g//y"], "null", &[]),
            ("g/d", &[8], &[8], &["/y"], "null", &[]),
            ("g/e", &[6], &[6], &["g/"], "null", &[]),
            ("h/f", &[7], &[7], &["x"], "null", &[]),
        ]);
        assert_eq!(
            tree_dimensions(&store),
            [
                dim("/y", 8),
                dim("g/g/", 6),
                dim("g/g//y", 4),
                dim("g/h/y", 3),
                dim("g/z", 2),
                dim("h/x", 7),
            ]
        );
        let dims = |name: &str| store.array(name).expect("listed").dimensions.clone();
        assert_eq!(dims("a"), ["g/z"]);
        assert_eq!(dims("g/b"), ["h/y"]);
    }

    /// A path past a nearer group that declares the same name is kept as
    /// stated, as the tree finds a name in the nearest group that has it
    /// and could not name the path's dimension (#2751): in `g/h/c`, `g/t`
    /// is hidden by `g/h`'s own `t`. A name alone in `g/h` is `g/h`'s.
    #[test]
    fn a_path_hidden_by_a_nearer_dimension_is_kept_as_stated() {
        let store = short_axis_store(&[
            ("t", &[2], &[2], &["t"], "null", &[]),
            ("g/a", &[5], &[5], &["g/t"], "null", &[]),
            ("g/h/b", &[3], &[3], &["g/h/t"], "null", &[]),
            ("g/h/c", &[5, 3], &[5, 3], &["g/t", "g/h/t"], "null", &[]),
            ("g/h/d", &[3], &[3], &["t"], "null", &[]),
        ]);
        let dims = |name: &str| store.array(name).expect("listed").dimensions.clone();
        assert_eq!(dims("g/a"), ["t"]);
        assert_eq!(dims("g/h/c"), ["g/t", "t"]);
        assert_eq!(dims("g/h/d"), ["t"]);
        assert_eq!(
            tree_dimensions(&store),
            [
                dim("g/h/g/t", 5),
                dim("g/h/t", 3),
                dim("g/t", 5),
                dim("t", 2)
            ]
        );
        assert!(store.findings().is_empty(), "{:?}", store.findings());
    }

    /// An array that names one dimension of an enclosing group for two axes
    /// of different lengths is on anonymous axes of its own group, with the
    /// note, and read at its own shape, whatever an enclosing group has by
    /// those anonymous names (#2751): `g/b` names the root's `t` for 2 and
    /// 3, and is not read 9 long on the root's `phony_dim_1`.
    #[test]
    fn a_clashing_array_is_on_anonymous_axes_of_its_own_group() {
        let store = short_axis_store(&[
            ("s", &[9], &[9], &["phony_dim_1"], "null", &[]),
            ("t", &[2], &[2], &["t"], "null", &[]),
            ("g/b", &[2, 3], &[2, 3], &["t", "t"], "null", &[]),
            ("g/q", &[3], &[3], &["t"], "null", &[]),
        ]);
        let dims = |name: &str| store.array(name).expect("listed").dimensions.clone();
        assert_eq!(dims("g/b"), ["phony_dim_0", "phony_dim_1"]);
        assert!(
            store
                .attributes_not_read("g/b")
                .is_some_and(|note| note.contains("for axes of 2 and 3 values")),
            "{:?}",
            store.attributes_not_read("g/b")
        );
        assert!(store.read_region("g/b", &[0..2, 0..3]).is_ok());
        assert!(store.read_region("g/b", &[0..2, 0..9]).is_err());
        assert!(
            store
                .findings()
                .iter()
                .all(|f| f.location().variable.as_deref() != Some("g/b")),
            "{:?}",
            store.findings()
        );
    }

    /// A `phony_dim_N` found in an enclosing group is reserved in every
    /// group from the array's own up to it, so none names an anonymous axis
    /// after it and hides it (#2751). The root's `s` proves `phony_dim_1`
    /// real, and `g/h/a` names it on axis 0, off its own axis, so the root's.
    /// `g`'s two anonymous extents then take `phony_dim_0` and
    /// `phony_dim_2`, not `phony_dim_1`.
    #[test]
    fn a_phony_dim_of_an_enclosing_group_is_no_anonymous_axis_between() {
        let store = short_axis_store(&[
            ("s", &[4], &[4], &["phony_dim_1"], "null", &[]),
            ("g/b", &[5], &[5], &["phony_dim_0"], "null", &[]),
            ("g/c", &[6], &[6], &["phony_dim_0"], "null", &[]),
            ("g/h/a", &[4], &[4], &["phony_dim_1"], "null", &[]),
        ]);
        let dims = |name: &str| store.array(name).expect("listed").dimensions.clone();
        assert_eq!(dims("g/h/a"), ["phony_dim_1"]);
        assert_eq!(
            tree_dimensions(&store),
            [
                dim("g/phony_dim_0", 5),
                dim("g/phony_dim_2", 6),
                dim("phony_dim_1", 4)
            ]
        );
    }

    /// A path that spells the tree path of a name another array states as
    /// it is, such as the root's `g/y`, is read as stated too, as before
    /// #2751, so no two dimensions share a path in the tree: `g/y`'s `g/y`
    /// is then `g`'s `g/y`, not `g`'s `y`, and `g/h/c`'s `g/h/z`, which
    /// `g/b`'s `h/z` spells, is `g/h`'s `g/h/z`. Nor does such a path
    /// declare a name for a group inside: `g/h/d`'s `y` is `g/h`'s.
    #[test]
    fn no_two_dimensions_share_a_path_in_the_tree() {
        let store = short_axis_store(&[
            ("a", &[2], &[2], &["g/y"], "null", &[]),
            ("g/y", &[3], &[3], &["g/y"], "null", &[]),
            ("g/b", &[4], &[4], &["h/z"], "null", &[]),
            ("g/h/c", &[5], &[5], &["g/h/z"], "null", &[]),
            ("g/h/d", &[6], &[6], &["y"], "null", &[]),
        ]);
        let dims = tree_dimensions(&store);
        assert_eq!(
            dims,
            [
                dim("g/g/y", 3),
                dim("g/h/g/h/z", 5),
                dim("g/h/y", 6),
                dim("g/h/z", 4),
                dim("g/y", 2)
            ]
        );
        let mut names: Vec<_> = dims.iter().map(|(name, _)| name).collect();
        names.dedup();
        assert_eq!(names.len(), dims.len(), "{dims:?}");
        assert!(store.findings().is_empty(), "{:?}", store.findings());
    }

    /// A finding for an axis shorter than a dimension of another group
    /// names the dimension by its path in the tree (#2751): `g/h/r` is 2 on
    /// `g`'s `y`, which `g/y` makes 3.
    #[test]
    fn a_short_axis_finding_names_the_dimension_by_its_path() {
        let store = short_axis_store(&[
            ("g/y", &[3], &[3], &["g/y"], "null", &[]),
            ("g/h/r", &[2], &[2], &["g/y"], "null", &[]),
        ]);
        let messages: Vec<String> = store
            .findings()
            .iter()
            .map(|f| f.message().to_string())
            .collect();
        assert_eq!(
            messages,
            [
                "the axis of \"g/h/r\" on its dimension \"g/y\" has 2 values in \
              \"g/h/r/.zarray\", where the dimension has 3; it is read 3 long, and \
              missing past its own values"
            ]
        );
    }

    /// A reference to a Zarr store with groups reads a name in a group as
    /// the dimension of that name in the group above it, as xarray's
    /// DataTree inherits one, where the store of its own gives each group a
    /// dimension of its own (#2751): `x` in `g` and `g/h` is the root's.
    #[test]
    fn a_reference_to_a_store_with_groups_shares_a_name_with_the_group_above() {
        let arrays: [ShortAxisArray<'_>; 3] = [
            ("x", &[3], &[3], &["x"], "null", &[]),
            ("g/a", &[3], &[3], &["x"], "null", &[]),
            ("g/h/b", &[3], &[3], &["x"], "null", &[]),
        ];
        let own = ZarrStore::open(short_axis_objects(&arrays, false)).unwrap();
        assert_eq!(
            tree_dimensions(&own),
            [dim("g/h/x", 3), dim("g/x", 3), dim("x", 3)]
        );
        let reference = short_axis_store(&arrays);
        assert_eq!(tree_dimensions(&reference), [dim("x", 3)]);
    }

    /// The axes each array of `store` is drawn on, by its path, each named
    /// and measured as the tree qualifies it.
    fn drawn_on<O: ObjectSource>(store: &ZarrStore<O>) -> Vec<(String, Vec<(String, u64)>)> {
        let mut drawn: Vec<_> = fieldglass_core::cf::renderable_arrays(store.group())
            .into_iter()
            .map(|a| {
                let dims = a.dims.into_iter().map(|d| (d.name, d.length)).collect();
                (a.name, dims)
            })
            .collect();
        drawn.sort();
        drawn
    }

    /// A reference to a Zarr store reads a name in a group as the group's
    /// own dimension when the group above gives it another length, as the
    /// store read as a directory does, and never lengthens the group
    /// above's arrays (#2776). xarray's DataTree refuses such a tree, as
    /// `g` is not aligned with the root. The root's `a` stays 3 long, with
    /// no finding, and `g/c` is drawn on `g/x`.
    #[test]
    // A region over a one-dimensional array is a slice of one range.
    #[allow(clippy::single_range_in_vec_init)]
    fn a_group_that_gives_a_name_another_length_keeps_its_own_dimension() {
        let c: Vec<i16> = (0..20).collect();
        let arrays: [ShortAxisArray<'_>; 3] = [
            ("a", &[3], &[3], &["x"], "null", &[1, 2, 3]),
            ("g/b", &[5], &[5], &["x"], "null", &[5, 6, 7, 8, 9]),
            ("g/c", &[5, 4], &[5, 4], &["x", "y"], "null", &c),
        ];
        let reference = short_axis_store(&arrays);
        let directory = ZarrStore::open(short_axis_objects(&arrays, false)).unwrap();
        let expected = [dim("g/x", 5), dim("g/y", 4), dim("x", 3)];
        assert_eq!(tree_dimensions(&reference), expected);
        assert_eq!(tree_dimensions(&directory), expected);
        assert!(
            reference.findings().is_empty(),
            "{:?}",
            reference.findings()
        );
        assert!(
            directory.findings().is_empty(),
            "{:?}",
            directory.findings()
        );
        let drawn = drawn_on(&reference);
        assert_eq!(drawn, drawn_on(&directory));
        let c_axes = &drawn.iter().find(|(name, _)| name == "g/c").unwrap().1;
        assert_eq!(c_axes, &[dim("g/x", 5), dim("g/y", 4)]);
        assert_eq!(
            reference.read_region("a", &[0..3]).unwrap(),
            [Some(1.0), Some(2.0), Some(3.0)]
        );
        assert!(reference.read_region("a", &[0..5]).is_err());
        for (name, shape, ..) in arrays {
            let region: Vec<_> = shape.iter().map(|&n| 0..n).collect();
            let dims = |store: &dyn ArraySource| store.array(name).unwrap().dimensions.clone();
            assert_eq!(dims(&reference), dims(&directory), "{name}");
            assert_eq!(
                reference.read_region(name, &region).unwrap(),
                directory.read_region(name, &region).unwrap(),
                "{name}"
            );
            assert_eq!(reference.attributes_not_read(name), None, "{name}");
        }
    }

    /// Over a reference, a group's name alone is compared with the nearest
    /// group above that declares it, not the root, and every axis of the
    /// group on it decides together (#2776): `g` gives `x` 5 where the root
    /// gives it 3, so `g/b`, 3 long, is on `g`'s `x` with `g/c` and reads
    /// missing past its shape, as two arrays of one group share a name over
    /// a reference (#2694). `g/h/d`'s `x` is `g`'s, whose length it has.
    /// `y`, 2 long in every group, is the root's.
    #[test]
    fn a_group_is_compared_with_the_nearest_group_that_declares_the_name() {
        let store = short_axis_store(&[
            ("a", &[3, 2], &[3, 2], &["x", "y"], "null", &[]),
            (
                "g/b",
                &[3, 2],
                &[3, 2],
                &["x", "y"],
                "null",
                &[1, 2, 3, 4, 5, 6],
            ),
            ("g/c", &[5, 2], &[5, 2], &["x", "y"], "null", &[]),
            ("g/h/d", &[5, 2], &[5, 2], &["x", "y"], "null", &[]),
        ]);
        assert_eq!(
            tree_dimensions(&store),
            [dim("g/x", 5), dim("x", 3), dim("y", 2)]
        );
        let drawn = drawn_on(&store);
        for (name, x) in [
            ("a", dim("x", 3)),
            ("g/b", dim("g/x", 5)),
            ("g/c", dim("g/x", 5)),
            ("g/h/d", dim("g/x", 5)),
        ] {
            let found = &drawn.iter().find(|(n, _)| n == name).unwrap().1;
            assert_eq!(found, &[x, dim("y", 2)], "{name}");
        }
        let mut b: Vec<Option<f64>> = (1..=6).map(|v| Some(f64::from(v))).collect();
        b.extend([None; 4]);
        assert_eq!(store.read_region("g/b", &[0..5, 0..2]).unwrap(), b);
        let short: Vec<_> = store
            .findings()
            .iter()
            .map(|f| f.location().variable.clone().unwrap_or_default())
            .collect();
        assert_eq!(short, ["g/b"]);
    }

    /// Over a reference, a name a path alone declares in a group above is
    /// compared at the length of the axes on that path (#2776): `g/h/r`'s
    /// `y`, 3 long, is `g`'s, and `g/h/s`'s `z`, 4 long where `g/u` gives
    /// `g/z` 2, is `g/h`'s own.
    #[test]
    fn a_name_a_path_declares_is_compared_at_the_paths_length() {
        let store = short_axis_store(&[
            ("g/y", &[3], &[3], &["g/y"], "null", &[]),
            ("g/u", &[2], &[2], &["g/z"], "null", &[]),
            ("g/h/r", &[3], &[3], &["y"], "null", &[]),
            ("g/h/s", &[4], &[4], &["z"], "null", &[]),
        ]);
        assert_eq!(
            tree_dimensions(&store),
            [dim("g/h/z", 4), dim("g/y", 3), dim("g/z", 2)]
        );
    }

    /// Over a reference, a group that keeps a name of its own for want of
    /// the length above hides the enclosing group's dimension of that name
    /// from a path, whichever array sorts first (#2776): `g/h`'s `y` is 5
    /// long where `g` gives `g/y` 2, so `g/h` has a `y` of its own, and the
    /// path `g/y` from `g/h` is kept as stated, as the tree finds `y` in
    /// `g/h` first.
    #[test]
    fn a_group_that_keeps_its_own_name_hides_a_path_to_the_one_above() {
        for (first, second) in [("g/h/a", "g/h/b"), ("g/h/b", "g/h/a")] {
            let store = short_axis_store(&[
                ("g/y", &[2], &[2], &["g/y"], "null", &[]),
                (first, &[5], &[5], &["y"], "null", &[]),
                (second, &[2], &[2], &["g/y"], "null", &[]),
            ]);
            assert_eq!(
                tree_dimensions(&store),
                [dim("g/h/g/y", 2), dim("g/h/y", 5), dim("g/y", 2)],
                "{first}"
            );
            let dims = |name: &str| store.array(name).expect("listed").dimensions.clone();
            assert_eq!(dims(second), ["g/y"], "{first}");
            assert!(store.findings().is_empty(), "{:?}", store.findings());
        }
    }

    /// Over a reference, a group shorter on a name than the group above
    /// keeps a dimension of its own too (#2776): the root's `x` stays 5,
    /// `g/b` is on a `g/x` of 3, and nothing is repaired.
    #[test]
    fn a_group_shorter_than_the_one_above_keeps_its_own_dimension() {
        let store = short_axis_store(&[
            ("a", &[5], &[5], &["x"], "null", &[]),
            ("g/b", &[3], &[3], &["x"], "null", &[]),
        ]);
        assert_eq!(tree_dimensions(&store), [dim("g/x", 3), dim("x", 5)]);
        assert!(store.findings().is_empty(), "{:?}", store.findings());
    }

    /// Over a reference, an axis that can grow on a name alone shares the
    /// name at any length in every group, not only its own and the one
    /// above, as a NetCDF-4 unlimited dimension is one for the whole file
    /// (#2776): `g1/q` can grow, so `g2/r` is on the root's `t` too. An axis
    /// that can grow on a path to the group above shares that group's
    /// dimension likewise: `g/h/s`'s `y` is `g`'s.
    #[test]
    fn a_name_that_can_grow_anywhere_is_shared_at_any_length() {
        let store = short_axis_store(&[
            ("v", &[2], &[2], &["t"], "null", &[]),
            ("g1/q", &[3], &[4], &["t"], "null", &[]),
            ("g2/r", &[3], &[3], &["t"], "null", &[]),
            ("g/y", &[2], &[4], &["g/y"], "null", &[]),
            ("g/h/s", &[3], &[3], &["y"], "null", &[]),
        ]);
        assert_eq!(tree_dimensions(&store), [dim("g/y", 3), dim("t", 3)]);
    }

    /// Over a reference, a name alone is the enclosing group's dimension at
    /// another length when an axis on it can grow, its chunk longer than
    /// it, as netCDF-C chunks a variable on an unlimited dimension: a
    /// NetCDF-4 file's variables of the root and of `g` on the root's
    /// unlimited `t` hold any number of records, and netCDF-C gives `t` the
    /// most (#2751, #2776). The axis may be the enclosing group's or the
    /// group's own. With neither, `g` has a `t` of its own.
    #[test]
    fn a_name_that_can_grow_is_the_enclosing_groups_at_any_length() {
        // (the root's `t`'s chunk, `g/q`'s chunk, the tree)
        let cases: [(u64, u64, &[_]); 3] = [
            (4, 3, &[dim("t", 3)]),
            (2, 4, &[dim("t", 3)]),
            (2, 3, &[dim("g/t", 3), dim("t", 2)]),
        ];
        for (root, own, tree) in cases {
            let store = short_axis_store(&[
                ("t", &[2], &[root], &["t"], "null", &[]),
                ("g/q", &[3], &[own], &["t"], "null", &[]),
            ]);
            assert_eq!(tree_dimensions(&store), tree, "{root} {own}");
        }
    }

    /// A store that is not a reference scopes a dimension to its group, as
    /// #2459 has it: `g/q`'s `t` is `g`'s, and `g/y`'s `g/y` is a name
    /// (#2751).
    #[test]
    fn a_store_that_is_not_a_reference_keeps_a_dimension_in_its_group() {
        let arrays: [ShortAxisArray<'_>; 3] = [
            ("t", &[2], &[2], &["t"], "null", &[]),
            ("g/q", &[3], &[3], &["t"], "null", &[]),
            ("g/y", &[4], &[4], &["g/y"], "null", &[]),
        ];
        let store = ZarrStore::open(short_axis_objects(&arrays, false)).unwrap();
        assert_eq!(
            tree_dimensions(&store),
            [dim("g/g/y", 4), dim("g/t", 3), dim("t", 2)]
        );
    }

    /// A store that is not a reference reads a `phony_dim_N` it states as
    /// the name it is, kerchunk's spelling or not (#2746): `b` gives
    /// `phony_dim_0` another length than `a`, so it is on anonymous axes
    /// with the note, as for any other name (#2459).
    #[test]
    fn a_store_that_is_not_a_reference_reads_phony_dim_as_a_name() {
        let arrays: [ShortAxisArray<'_>; 2] = [
            (
                "a",
                &[3, 4],
                &[3, 4],
                &["phony_dim_0", "phony_dim_1"],
                "null",
                &[],
            ),
            ("b", &[6], &[6], &["phony_dim_0"], "null", &[]),
        ];
        let store = ZarrStore::open(short_axis_objects(&arrays, false)).unwrap();
        let dims = |name: &str| store.array(name).expect("listed").dimensions.clone();
        assert_eq!(dims("a"), ["phony_dim_0", "phony_dim_1"]);
        assert_eq!(dims("b"), ["phony_dim_2"]);
        assert_eq!(
            store.attributes_not_read("b").as_deref(),
            Some(
                r#"attribute "_ARRAY_DIMENSIONS" not read: its dimension "phony_dim_0" has 3 values but this axis has 6, so its axes are unnamed."#
            )
        );
    }

    /// The shard plans of a sharded array a reference states shorter than
    /// its dimension take a region of the dimension's length and name only
    /// what the array's own shape holds, as [`ZarrStore::chunk_keys`] does
    /// (#2694). Its one shard is not in the store, so it holds no inner
    /// chunk and nothing is owed.
    #[cfg(feature = "codecs")]
    #[test]
    // A region over a one-dimensional array is a slice of one range.
    #[allow(clippy::single_range_in_vec_init)]
    fn a_shorter_sharded_axis_is_planned_at_its_dimensions_length() {
        let array = |shape: &str| {
            format!(
                r#"{{"zarr_format": 3, "node_type": "array", "shape": {shape},
                "data_type": "int16", "fill_value": 0,
                "chunk_grid": {{"name": "regular", "configuration": {{"chunk_shape": [2]}}}},
                "chunk_key_encoding": {{"name": "default"}},
                "codecs": [{{"name": "sharding_indexed", "configuration": {{"chunk_shape": [1],
                    "codecs": [{{"name": "bytes", "configuration": {{"endian": "little"}}}}],
                    "index_codecs": [{{"name": "bytes", "configuration": {{"endian": "little"}}}}]}}}}],
                "dimension_names": ["t"]}}"#
            )
            .into_bytes()
        };
        let store = ZarrStore::open(Reference(fieldglass_core::bytes::MemoryObjects::from_iter(
            [
                (
                    "zarr.json",
                    br#"{"zarr_format": 3, "node_type": "group"}"#.to_vec(),
                ),
                ("a/zarr.json", array("[2]")),
                ("b/zarr.json", array("[4]")),
            ],
        )))
        .expect("opens");
        let shards = |region: &[Range<u64>]| -> Vec<String> {
            store
                .shard_indexes("a", region)
                .unwrap()
                .expect("sharded")
                .into_iter()
                .map(|shard| shard.key)
                .collect()
        };
        assert_eq!(shards(&[0..4]), ["a/c/0"]);
        assert!(shards(&[2..4]).is_empty());
        assert_eq!(
            store.inner_chunk_ranges("a", &[0..4]).unwrap(),
            Some(Vec::new())
        );
        assert!(store.unfetched_for("a", &[0..4]).unwrap().is_empty());
        assert!(store.unfetched_keys_for("a", &[0..4]).unwrap().is_empty());
        assert!(store.shard_indexes("a", &[0..5]).is_err());
        assert!(store.inner_chunk_ranges("a", &[0..5]).is_err());
        assert!(store.unfetched_for("a", &[0..5]).is_err());
        assert_eq!(
            store.read_region("a", &[0..4]).unwrap(),
            [Some(0.0), Some(0.0), None, None]
        );
    }

    /// The finding of an array read from a reference's consolidated
    /// metadata names the document that holds it: the `.zmetadata`, or in
    /// v3 the root's `zarr.json`.
    #[test]
    // A region over a one-dimensional array is a slice of one range.
    #[allow(clippy::single_range_in_vec_init)]
    fn a_shorter_axis_in_consolidated_metadata_names_the_zmetadata() {
        let array = |shape: &str| {
            serde_json::from_str::<Value>(&format!(
                r#"{{"zarr_format": 3, "node_type": "array", "shape": {shape},
                "data_type": "int16", "fill_value": 0,
                "chunk_grid": {{"name": "regular", "configuration": {{"chunk_shape": {shape}}}}},
                "chunk_key_encoding": {{"name": "default"}},
                "codecs": [{{"name": "bytes", "configuration": {{"endian": "little"}}}}],
                "dimension_names": ["t"]}}"#
            ))
            .expect("JSON")
        };
        let root = serde_json::json!({
            "zarr_format": 3, "node_type": "group",
            "consolidated_metadata": {
                "kind": "inline", "must_understand": false,
                "metadata": {"a": array("[2]"), "b": array("[4]")},
            },
        });
        let store = ZarrStore::open(Reference(fieldglass_core::bytes::MemoryObjects::from_iter(
            [("zarr.json", root.to_string().into_bytes())],
        )))
        .unwrap();
        let findings = store.findings();
        assert_eq!(findings.len(), 1, "{findings:?}");
        assert_eq!(findings[0].object(), Some("zarr.json"));
        assert_eq!(store.read_region("a", &[0..4]).unwrap().len(), 4);

        let store = ZarrStore::open(Reference(short_axis_objects(
            &[
                ("a", &[2], &[2], &["t"], "null", &[1, 2]),
                ("b", &[4], &[4], &["t"], "null", &[]),
            ],
            true,
        )))
        .unwrap();
        let findings = store.findings();
        assert_eq!(findings.len(), 1, "{findings:?}");
        assert_eq!(findings[0].object(), Some(".zmetadata"));
        assert!(
            findings[0]
                .message()
                .contains(r#"has 2 values in the metadata entry "a/.zarray" of ".zmetadata""#),
            "{}",
            findings[0].message()
        );
    }

    /// kerchunk names an axis with no HDF5 dimension scale
    /// `phony_dim_{axis}`, so over a reference such a name shares no
    /// dimension: each axis is named by extent, as netCDF-C names it in the
    /// file, and nothing is read longer than its own shape (#2746). A
    /// sibling 2^62 long raises nothing.
    #[test]
    fn a_kerchunk_placeholder_shares_no_dimension_over_a_reference() {
        let huge = 1u64 << 62;
        let store = short_axis_store(&[
            (
                "a",
                &[3, 4],
                &[3, 4],
                &["phony_dim_0", "phony_dim_1"],
                "null",
                &[],
            ),
            ("b", &[6], &[6], &["phony_dim_0"], "null", &[]),
            (
                "c",
                &[2, 5],
                &[2, 5],
                &["phony_dim_0", "phony_dim_1"],
                "null",
                &[],
            ),
            (
                "d",
                &[2, 2],
                &[2, 2],
                &["phony_dim_0", "phony_dim_1"],
                "null",
                &[],
            ),
            ("e", &[huge], &[1024], &["phony_dim_0"], "null", &[]),
        ]);
        let dims = |name: &str| store.array(name).expect("listed").dimensions.clone();
        assert_eq!(dims("a"), ["phony_dim_0", "phony_dim_1"]);
        assert_eq!(dims("b"), ["phony_dim_2"]);
        assert_eq!(dims("c"), ["phony_dim_3", "phony_dim_4"]);
        assert_eq!(dims("d"), ["phony_dim_3", "phony_dim_5"]);
        assert_eq!(dims("e"), ["phony_dim_6"]);
        let lengths: Vec<u64> = store.group().dimensions.iter().map(|d| d.length).collect();
        assert_eq!(lengths, [3, 4, 6, 2, 5, 2, huge]);
        assert!(store.findings().is_empty(), "{:?}", store.findings());
        assert_eq!(store.read_region("d", &[0..2, 0..2]).unwrap().len(), 4);
        assert!(store.read_region("d", &[0..3, 0..2]).is_err());
    }

    /// Only the name kerchunk gives axis `N`, `phony_dim_N` with `N` as
    /// `format!` writes it, is its placeholder. Another axis's number, or
    /// `N` written otherwise, is a name the file gave, kept and shared,
    /// and no axis named by extent takes it. A placeholder whose name the
    /// group proves real so keeps it, at any length (#2746).
    #[test]
    fn only_kerchunks_own_spelling_on_its_own_axis_is_a_placeholder() {
        let store = short_axis_store(&[
            ("a", &[3], &[3], &["phony_dim_1"], "null", &[]),
            (
                "b",
                &[2, 3],
                &[2, 3],
                &["phony_dim_0", "phony_dim_1"],
                "null",
                &[],
            ),
            (
                "c",
                &[4, 5],
                &[4, 5],
                &["phony_dim_00", "phony_dim_01"],
                "null",
                &[],
            ),
            (
                "d",
                &[4, 7],
                &[4, 7],
                &["phony_dim_+0", "phony_dim_1"],
                "null",
                &[],
            ),
            ("e", &[8; 11], &[8; 11], &["phony_dim_10"; 11], "null", &[]),
        ]);
        let dims = |name: &str| store.array(name).expect("listed").dimensions.clone();
        // On axis 0, `phony_dim_1` is a name: it is not kerchunk's.
        assert_eq!(dims("a"), ["phony_dim_1"]);
        // `a` proves `phony_dim_1` real, so `b`'s axis 1 keeps it; its axis
        // 0 is a placeholder, named by extent.
        assert_eq!(dims("b"), ["phony_dim_0", "phony_dim_1"]);
        assert_eq!(dims("c"), ["phony_dim_00", "phony_dim_01"]);
        // `a` proves `phony_dim_1` at any length, so `d`'s axis 1, 7 long,
        // keeps it too, and the dimension is 7.
        assert_eq!(dims("d"), ["phony_dim_+0", "phony_dim_1"]);
        // Axis 10's `phony_dim_10` is a placeholder, but the other ten
        // prove the name real at 8, so all eleven are on one dimension.
        assert_eq!(dims("e"), ["phony_dim_10"; 11]);
        let mut lengths: Vec<_> = store
            .group()
            .dimensions
            .iter()
            .map(|d| (d.name.as_str(), d.length))
            .collect();
        lengths.sort_unstable();
        assert_eq!(
            lengths,
            [
                ("phony_dim_+0", 4),
                ("phony_dim_0", 2),
                ("phony_dim_00", 4),
                ("phony_dim_01", 5),
                ("phony_dim_1", 7),
                ("phony_dim_10", 8),
            ]
        );
        // `a` and `b` are read 7 long on `phony_dim_1`.
        let mut short: Vec<_> = store
            .findings()
            .iter()
            .map(|f| {
                (
                    f.rule().id().to_string(),
                    f.location().variable.clone().unwrap_or_default(),
                )
            })
            .collect();
        short.sort();
        let rule = |array: &str| ("zarr.dimension.length".to_string(), array.to_string());
        assert_eq!(short, [rule("a"), rule("b")]);
        for name in ["a", "b", "c", "d", "e"] {
            assert_eq!(store.attributes_not_read(name), None, "{name}");
        }
    }

    /// A coordinate fixes no length over a reference: its dimension is as
    /// long as the longest array on it, and the coordinate, like any array
    /// shorter than that, is read at that length, missing past its own
    /// values (#2746), as netCDF-C reads a NetCDF-4 coordinate written to
    /// fewer records than its unlimited dimension.
    #[test]
    // A region over a one-dimensional array is a slice of one range.
    #[allow(clippy::single_range_in_vec_init)]
    fn a_coordinate_shorter_than_its_dimension_is_read_at_its_length() {
        let store = short_axis_store(&[
            ("a", &[2], &[2], &["t"], "null", &[1, 2]),
            ("b", &[5], &[5], &["t"], "null", &[]),
            ("t", &[4], &[4], &["t"], "null", &[7, 8, 9, 10]),
            // After the coordinate, which gives `t` no length of its own.
            ("u", &[6], &[6], &["t"], "null", &[]),
        ]);
        for name in ["a", "b", "t", "u"] {
            let array = store.array(name).expect("listed");
            assert_eq!(array.dimensions, ["t"], "{name}");
            assert_eq!(store.attributes_not_read(name), None, "{name}");
        }
        assert_eq!(
            store
                .group()
                .dimensions
                .iter()
                .map(|d| (d.name.as_str(), d.length))
                .collect::<Vec<_>>(),
            [("t", 6)]
        );
        assert_eq!(
            store.read_region("t", &[0..6]).unwrap(),
            [Some(7.0), Some(8.0), Some(9.0), Some(10.0), None, None]
        );
        let mut short: Vec<_> = store
            .findings()
            .iter()
            .map(|f| {
                (
                    f.rule().id().to_string(),
                    f.location().variable.clone().unwrap_or_default(),
                )
            })
            .collect();
        short.sort();
        let rule = |array: &str| ("zarr.dimension.length".to_string(), array.to_string());
        assert_eq!(short, [rule("a"), rule("b"), rule("t")]);
    }

    /// Over a reference only an array that names one dimension for two
    /// axes of other lengths gives no dimension its length, and is on
    /// anonymous axes. An axis longer than its coordinate is no clash
    /// there: `c` raises `x` to 6 and `t` to 9, and `a` and `x` are read
    /// at those lengths.
    #[test]
    fn only_a_dimension_named_for_two_lengths_clashes_over_a_reference() {
        let store = short_axis_store(&[
            ("a", &[2], &[2], &["t"], "null", &[]),
            ("b", &[3, 9], &[3, 9], &["t", "t"], "null", &[]),
            ("c", &[6, 9], &[6, 9], &["x", "t"], "null", &[]),
            ("x", &[3], &[3], &["x"], "null", &[]),
        ]);
        let dims = |name: &str| store.array(name).expect("listed").dimensions.clone();
        assert_eq!(dims("a"), ["t"]);
        assert_eq!(dims("b"), ["phony_dim_0", "phony_dim_1"]);
        assert_eq!(dims("c"), ["x", "t"]);
        assert_eq!(dims("x"), ["x"]);
        let length = |name: &str| {
            store
                .group()
                .dimensions
                .iter()
                .find(|d| d.name == name)
                .map(|d| d.length)
        };
        assert_eq!((length("t"), length("x")), (Some(9), Some(6)));
        assert_eq!(
            store.attributes_not_read("b").as_deref(),
            Some(
                r#"attribute "_ARRAY_DIMENSIONS" not read: it names its dimension "t" for axes of 3 and 9 values, so its axes are unnamed."#
            )
        );
        let found: Vec<_> = store
            .findings()
            .iter()
            .map(|f| f.location().variable.clone().unwrap_or_default())
            .collect();
        assert_eq!(found, ["a", "x"], "{:?}", store.findings());
    }

    /// The arrays of each group of `store`, path-qualified, in the order
    /// the store lists them.
    fn listed(store: &ZarrStore<Reference>) -> Vec<String> {
        store
            .group()
            .arrays_qualified()
            .into_iter()
            .map(|(name, _)| name)
            .collect()
    }

    /// Over a reference, an `_nc4_non_coord_` array whose first axis states
    /// its group's dimension of the shorter name keeps its stored name, at
    /// any rank: netCDF-C makes such a variable that dimension's coordinate
    /// variable, under its own name, so the prefix says the reference left
    /// out a scale of that name, which kerchunk does for one never written
    /// (#2833). On a later axis, or on an enclosing group's dimension of
    /// the name, the prefix comes off, as netCDF-C writes those.
    #[test]
    fn a_reference_keeps_the_prefix_on_an_array_on_its_own_names_dimension() {
        let store = short_axis_store(&[
            (
                "_nc4_non_coord_x",
                &[3, 2],
                &[3, 2],
                &["x", "y"],
                "null",
                &[],
            ),
            ("g/_nc4_non_coord_x", &[3], &[3], &["g/x"], "null", &[]),
            ("h/_nc4_non_coord_x", &[3], &[3], &["x"], "null", &[]),
            (
                "_nc4_non_coord_y",
                &[3, 2],
                &[3, 2],
                &["x", "y"],
                "null",
                &[],
            ),
        ]);
        assert_eq!(
            listed(&store),
            ["_nc4_non_coord_x", "y", "g/_nc4_non_coord_x", "h/x"]
        );
        // Each on the axes it states.
        let axes = |name: &str| store.array(name).expect("listed").dimensions.clone();
        assert_eq!(axes("_nc4_non_coord_x"), ["x", "y"]);
        assert_eq!(axes("y"), ["x", "y"]);
        assert_eq!(axes("g/_nc4_non_coord_x"), ["x"]);
        assert_eq!(axes("h/x"), ["x"]);
        // An axis whose stated list does not fit the shape is not stated.
        let store =
            short_axis_store(&[("_nc4_non_coord_x", &[3, 2], &[3, 2], &["x"], "null", &[])]);
        assert_eq!(listed(&store), ["x"]);
    }

    /// A renamed array is named in the order of its stored name, so its
    /// anonymous axes are numbered where netCDF-C numbers them, and a
    /// `zarr.reference.scale-axis` finding on an axis left unnamed names
    /// the number the axis has (#2833). `_nc4_non_coord_z` comes before
    /// `lat` stored, and after it listed.
    #[test]
    fn a_renamed_array_is_numbered_by_its_stored_name() {
        let store = short_axis_store(&[
            (
                "_nc4_non_coord_z",
                &[5],
                &[5],
                &["phony_dim_0"],
                "null",
                &[],
            ),
            ("lat", &[3, 7], &[3, 7], &["lat", "lat"], "null", &[]),
        ]);
        assert_eq!(listed(&store), ["lat", "z"]);
        let axes = |name: &str| store.array(name).expect("listed").dimensions.clone();
        assert_eq!(axes("z"), ["phony_dim_0"]);
        assert_eq!(axes("lat"), ["lat", "phony_dim_1"]);
        assert_eq!(scale_axis_findings(&store), ["lat 1 phony_dim_1"]);
        let dims: Vec<_> = store
            .group()
            .dimensions
            .iter()
            .map(|d| (d.name.as_str(), d.length))
            .collect();
        assert_eq!(dims, [("phony_dim_0", 5), ("lat", 3), ("phony_dim_1", 7)]);
    }

    /// Each `zarr.reference.scale-axis` finding of `store`: the array, the
    /// axis its message names, and the dimension it was read on, `-` for
    /// none, as `lat 1 lon`.
    fn scale_axis_findings(store: &ZarrStore<Reference>) -> Vec<String> {
        store
            .findings()
            .into_iter()
            .filter(|f| f.rule().id() == crate::rules::REFERENCE_SCALE_AXIS.id())
            .map(|f| {
                let axis: usize = f
                    .message()
                    .strip_prefix("axis ")
                    .and_then(|rest| rest.split(' ').next())
                    .and_then(|n| n.parse().ok())
                    .expect("the message names the axis");
                let array = f.location().variable.clone().unwrap_or_default();
                format!("{array} {axis} {}", f.used().unwrap_or("-"))
            })
            .collect()
    }

    /// The dimensions of the tree, path-qualified, and `array`'s axes, with
    /// what the store says it did not read of it.
    fn scale_axes(
        store: &ZarrStore<Reference>,
        array: &str,
    ) -> (Vec<(String, u64)>, Vec<String>, Option<String>) {
        let axes = store.array(array).expect("listed").dimensions.clone();
        (
            tree_dimensions(store),
            axes,
            store.attributes_not_read(array),
        )
    }

    /// kerchunk names every axis of a dimension scale after the scale, so a
    /// coordinate `lat(lat, lon)` states `["lat", "lat"]` (#2802). Its later
    /// axes are put on the one other dimension of the group of their
    /// length, whichever array sorts first, and no note is written. Before,
    /// `lat` was on two anonymous axes with a note of a clash.
    #[test]
    fn a_scale_named_after_itself_is_on_the_groups_dimension_of_its_length() {
        for other in ["a", "z"] {
            let store = short_axis_store(&[
                ("lat", &[3, 4], &[3, 4], &["lat", "lat"], "null", &[]),
                (other, &[3, 4], &[3, 4], &["lat", "lon"], "null", &[]),
            ]);
            assert_eq!(
                scale_axes(&store, "lat"),
                (
                    vec![dim("lat", 3), dim("lon", 4)],
                    vec!["lat".to_string(), "lon".to_string()],
                    None
                ),
                "{other}"
            );
            // The choice is by length alone, and said so.
            assert_eq!(scale_axis_findings(&store), ["lat 1 lon"]);
            assert_eq!(store.findings().len(), 1, "{:?}", store.findings());
        }
        // A square one: the dimension its first axis is on is not offered
        // to the second.
        let store = short_axis_store(&[
            ("lat", &[3, 3], &[3, 3], &["lat", "lat"], "null", &[]),
            ("v", &[3, 3], &[3, 3], &["lat", "lon"], "null", &[]),
        ]);
        assert_eq!(store.array("lat").unwrap().dimensions, ["lat", "lon"]);
        // A dimension is as long as its longest axis over a reference
        // (#2694), so `w`'s `lon` of 2, which can grow, is 4 long.
        let store = short_axis_store(&[
            ("lat", &[3, 4], &[3, 4], &["lat", "lat"], "null", &[]),
            ("v", &[3, 4], &[3, 4], &["lat", "lon"], "null", &[]),
            ("w", &[2], &[4], &["lon"], "null", &[]),
        ]);
        assert_eq!(store.array("lat").unwrap().dimensions, ["lat", "lon"]);
        // Each later axis takes its own, and none takes one an earlier axis
        // took: `s`'s third axis has no dimension of 3 left, and is
        // anonymous.
        let store = short_axis_store(&[
            ("s", &[2, 3, 3], &[2, 3, 3], &["s", "s", "s"], "null", &[]),
            ("x", &[3], &[3], &["x"], "null", &[]),
        ]);
        assert_eq!(
            scale_axes(&store, "s"),
            (
                vec![dim("phony_dim_0", 3), dim("s", 2), dim("x", 3)],
                vec!["s".to_string(), "x".to_string(), "phony_dim_0".to_string()],
                None
            )
        );
    }

    /// Where the group has no one dimension of a later axis's length, the
    /// axis keeps the scale's name when it has the first axis's length, as
    /// stated and read before #2802, and is anonymous otherwise: beside `x`
    /// and `y`, both 4 long, `lat`'s axis of 4 is anonymous, and at 4 x 4
    /// it is `lat` again. A dimension only a clashing array names is none
    /// of the group's: `q`'s names give no length.
    #[test]
    fn a_scale_named_after_itself_keeps_its_name_when_no_one_dimension_fits() {
        let two = |lat: &'static [u64]| {
            short_axis_store(&[
                ("a", &[4], &[4], &["x"], "null", &[]),
                ("b", &[4], &[4], &["y"], "null", &[]),
                ("lat", lat, lat, &["lat", "lat"], "null", &[]),
            ])
        };
        assert_eq!(
            two(&[3, 4]).array("lat").unwrap().dimensions,
            ["lat", "phony_dim_0"]
        );
        assert_eq!(two(&[3, 4]).attributes_not_read("lat"), None);
        // Left unnamed, and said so, with the anonymous dimension; kept
        // as stated out of two, and said so too.
        assert_eq!(scale_axis_findings(&two(&[3, 4])), ["lat 1 phony_dim_0"]);
        let said = |store: &ZarrStore<Reference>| store.findings()[0].message().to_string();
        assert!(
            said(&two(&[3, 4])).contains("more than one dimension has that length"),
            "{}",
            said(&two(&[3, 4]))
        );
        assert_eq!(
            two(&[4, 4]).array("lat").unwrap().dimensions,
            ["lat", "lat"]
        );
        assert_eq!(scale_axis_findings(&two(&[4, 4])), ["lat 1 lat"]);
        let store = short_axis_store(&[
            ("bad", &[4, 2], &[4, 2], &["q", "q"], "null", &[]),
            ("lat", &[3, 4], &[3, 4], &["lat", "lat"], "null", &[]),
        ]);
        assert_eq!(
            store.array("lat").unwrap().dimensions,
            ["lat", "phony_dim_0"]
        );
        assert!(store.attributes_not_read("bad").is_some());
        assert_eq!(scale_axis_findings(&store), ["lat 1 phony_dim_0"]);
        let found = store.findings();
        let unnamed = found
            .iter()
            .find(|f| f.rule().id() == crate::rules::REFERENCE_SCALE_AXIS.id())
            .expect("listed");
        assert!(
            unnamed.message().contains("no dimension has that length"),
            "{}",
            unnamed.message()
        );
        // A square scale alone keeps both axes on its own dimension, with
        // nothing to say, as no other dimension has the length.
        let store = short_axis_store(&[("t", &[3, 3], &[3, 3], &["t", "t"], "null", &[])]);
        assert_eq!(
            scale_axes(&store, "t"),
            (vec![dim("t", 3)], vec!["t".to_string(); 2], None)
        );
        assert!(store.findings().is_empty());
    }

    /// In a group, kerchunk names a scale's axes after its path, `g/lat`,
    /// and its later axis is put on the dimension of that length an array
    /// of the group is on, here the root's `lon`. A bare `["lat", "lat"]`
    /// in `g` is not kerchunk's naming of a scale, and is read as stated:
    /// at 3 x 4 a clash, with its note, as before #2802. So is an array
    /// that names another dimension twice.
    #[test]
    fn only_an_array_named_after_its_own_path_is_a_scale_named_after_itself() {
        let store = short_axis_store(&[
            ("lon", &[4], &[4], &["lon"], "null", &[]),
            ("g/lat", &[3, 4], &[3, 4], &["g/lat", "g/lat"], "null", &[]),
            ("g/v", &[3, 4], &[3, 4], &["g/lat", "lon"], "null", &[]),
        ]);
        assert_eq!(
            scale_axes(&store, "g/lat"),
            (
                vec![dim("g/lat", 3), dim("lon", 4)],
                vec!["lat".to_string(), "lon".to_string()],
                None
            )
        );
        let drawn: Vec<_> = fieldglass_core::cf::renderable_arrays(store.group())
            .into_iter()
            .filter(|a| a.name == "g/lat")
            .map(|a| {
                a.dims
                    .into_iter()
                    .map(|d| (d.name, d.length))
                    .collect::<Vec<_>>()
            })
            .collect();
        assert_eq!(drawn, [vec![dim("g/lat", 3), dim("lon", 4)]]);
        // A dimension of the group that only an array of a group inside it
        // is on, by its path, is the group's all the same.
        let store = short_axis_store(&[
            ("g/h/r", &[2], &[2], &["g/y"], "null", &[]),
            ("g/lat", &[3, 2], &[3, 2], &["g/lat", "g/lat"], "null", &[]),
        ]);
        assert_eq!(
            scale_axes(&store, "g/lat"),
            (
                vec![dim("g/lat", 3), dim("g/y", 2)],
                vec!["lat".to_string(), "y".to_string()],
                None
            )
        );
        let clause = |name: &str| {
            format!(
                "attribute \"_ARRAY_DIMENSIONS\" not read: it names its dimension \"{name}\" for axes of 3 and 4 values, so its axes are unnamed."
            )
        };
        let store = short_axis_store(&[
            ("lon", &[4], &[4], &["lon"], "null", &[]),
            ("g/lat", &[3, 4], &[3, 4], &["lat", "lat"], "null", &[]),
            ("g/v", &[3, 4], &[3, 4], &["lat", "lon"], "null", &[]),
            ("b", &[3, 4], &[3, 4], &["t", "t"], "null", &[]),
        ]);
        let (_, axes, note) = scale_axes(&store, "g/lat");
        assert_eq!(axes, ["phony_dim_0", "phony_dim_1"]);
        assert_eq!(note, Some(clause("lat")));
        let (_, axes, note) = scale_axes(&store, "b");
        assert_eq!(axes, ["phony_dim_0", "phony_dim_1"]);
        assert_eq!(note, Some(clause("t")));
    }

    /// Read as a directory, a store is no kerchunk reference, and an array
    /// that names itself for two axes of two lengths is a clash (#2459).
    #[test]
    fn a_directory_store_reads_an_array_named_after_itself_as_stated() {
        let store = ZarrStore::open(short_axis_objects(
            &[
                ("lat", &[3, 4], &[3, 4], &["lat", "lat"], "null", &[]),
                ("v", &[3, 4], &[3, 4], &["lat", "lon"], "null", &[]),
            ],
            false,
        ))
        .expect("opens");
        assert_eq!(
            store.array("lat").unwrap().dimensions,
            ["phony_dim_0", "phony_dim_1"]
        );
        assert!(store.attributes_not_read("lat").is_some());
    }

    /// A v2 slash repair is a finding of what was read as what, and a key
    /// that collides is ignored with one. Nothing for a key spelled as the
    /// specs spell it. Each names the `.zmetadata` that holds the key, and
    /// the key in its message (#2577).
    #[test]
    fn a_v2_leading_slash_is_a_finding_and_a_collision_is_ignored_with_one() {
        let store = ZarrStore::open(consolidated(&["/v/.zarray"])).unwrap();
        assert_eq!(
            found(&store),
            [("zarr.key.path", "repaired", ".zmetadata".into())]
        );
        let f = &store.findings()[0];
        assert_eq!(
            (f.found(), f.used()),
            (Some("/v/.zarray"), Some("v/.zarray"))
        );
        assert_eq!(
            f.message(),
            "read the .zmetadata key \"/v/.zarray\" as \"v/.zarray\": a store path does not \
             begin with `/`"
        );

        let store = ZarrStore::open(consolidated(&["/v/.zarray", "v/.zarray"])).unwrap();
        assert_eq!(
            found(&store),
            [("zarr.key.path", "ignored", ".zmetadata".into())]
        );
        assert_eq!(store.findings()[0].found(), Some("/v/.zarray"));
        assert!(store.findings()[0].message().contains("ignored"));

        let store = ZarrStore::open(consolidated(&["v/.zarray"])).unwrap();
        assert!(store.findings().is_empty());

        // A control character in a key is escaped in `found` and `used`, as
        // a quoted name is (#2408).
        let store = ZarrStore::open(consolidated(&["/a\nb/.zarray"])).unwrap();
        let f = &store.findings()[0];
        assert_eq!(
            (f.found(), f.used()),
            (Some("/a\\nb/.zarray"), Some("a\\nb/.zarray"))
        );
    }

    /// A key that is only slashes names nothing: one finding, not one that it
    /// was read as the empty name followed by one dropping it.
    #[test]
    fn a_key_of_only_slashes_is_ignored_with_one_finding() {
        let store = ZarrStore::open(consolidated(&["v/.zarray", "/"])).unwrap();
        assert_eq!(
            found(&store),
            [("zarr.key.path", "ignored", ".zmetadata".into())]
        );
        assert_eq!(store.findings()[0].found(), Some("/"));
        assert!(
            store.findings()[0]
                .message()
                .contains("names no node of its own")
        );
    }

    /// A `zarr.json`, `.zgroup` or `.zarray` that states no `zarr_format` is
    /// read as the edition its file name fixes, and a `.zmetadata` that
    /// states no `zarr_consolidated_format` as 1, each a repair naming the
    /// key (#2291, #2338), whether the walk read the document from the store,
    /// from v3 consolidated metadata under a plain or a slashed path (#2338
    /// item 4), or from `.zmetadata`. One that states it is no repair. A v3
    /// consolidated document's key is the root's `zarr.json`, and its
    /// message names the path as written (#2511).
    #[test]
    fn a_missing_version_is_read_and_is_a_finding() {
        let format = |key: &str| ("zarr.metadata.zarr-format", "repaired", key.to_string());
        let walked = open_with(&[
            ("zarr.json", r#"{"node_type": "group"}"#),
            ("g/zarr.json", r#"{"node_type": "group"}"#),
        ]);
        assert_eq!(found(&walked), [format("zarr.json"), format("g/zarr.json")]);
        let f = &walked.findings()[0];
        assert_eq!((f.expected(), f.used()), (Some("3"), Some("3")));

        let consolidated = open_with(&[(
            "zarr.json",
            r#"{"zarr_format": 3, "node_type": "group", "consolidated_metadata":
                {"kind": "inline", "must_understand": false,
                 "metadata": {"g": {"node_type": "group"}, "/h": {"node_type": "group"}}}}"#,
        )]);
        assert_eq!(
            found(&consolidated),
            [format("zarr.json"), format("zarr.json")]
        );
        assert_eq!(
            said(&consolidated),
            [
                "the consolidated_metadata entry \"g\" of \"zarr.json\" states no zarr_format; \
                 read as 3, the edition of the zarr.json that holds it",
                "the consolidated_metadata entry \"/h\" of \"zarr.json\" states no zarr_format; \
                 read as 3, the edition of the zarr.json that holds it",
            ]
        );

        let zarray = r#"{"shape": [2], "chunks": [2], "dtype": "<i2", "fill_value": 0,
            "compressor": null, "filters": null, "order": "C"}"#;
        let v2 = open_with(&[
            (".zgroup", "{}"),
            ("g/.zgroup", "{}"),
            ("g/a/.zarray", zarray),
        ]);
        assert_eq!(
            found(&v2),
            [
                format(".zgroup"),
                format("g/.zgroup"),
                format("g/a/.zarray")
            ]
        );
        assert_eq!(v2.group().arrays_qualified()[0].0, "g/a");
        assert_eq!(v2.findings()[0].used(), Some("2"));

        let zmetadata = open_with(&[(
            ".zmetadata",
            r#"{"metadata": {".zgroup": {"zarr_format": 2}}}"#,
        )]);
        assert_eq!(
            found(&zmetadata),
            [("zarr.consolidated.format", "repaired", ".zmetadata".into())]
        );
        assert!(
            open_with(&[("zarr.json", r#"{"zarr_format": 3, "node_type": "group"}"#)])
                .findings()
                .is_empty()
        );
        assert!(
            open_with(&[(
                ".zmetadata",
                r#"{"zarr_consolidated_format": 1, "metadata": {".zgroup": {"zarr_format": 2}}}"#
            )])
            .findings()
            .is_empty()
        );
    }

    /// A root group whose `zarr_format` is refused is read as any group is
    /// (#2338): listed without its attributes, with a finding naming the
    /// document, and the arrays under it read, since each states its own. A
    /// v3 root's consolidated metadata is its document too, so the store is
    /// walked instead.
    #[test]
    fn a_refused_root_group_is_listed_without_its_attributes() {
        let zarray = zarray().to_string();
        let v2 = open_with(&[
            (".zgroup", r#"{"zarr_format": 3}"#),
            (".zattrs", r#"{"title": "t"}"#),
            ("a/.zarray", &zarray),
        ]);
        assert_eq!(
            found(&v2),
            [("zarr.metadata.zarr-format", "ignored", ".zgroup".into())]
        );
        assert!(
            v2.findings()[0]
                .message()
                .contains("this .zgroup states zarr_format 3")
        );
        assert_eq!(v2.group().arrays_qualified()[0].0, "a");
        assert!(v2.group().attributes.is_empty());
        assert!(v2.global_attributes_not_read().is_some());

        let array = serde_json::json!({"zarr_format": 3, "node_type": "array",
            "shape": [2], "data_type": "int16",
            "chunk_grid": {"name": "regular", "configuration": {"chunk_shape": [2]}},
            "chunk_key_encoding": {"name": "default"}, "fill_value": 0,
            "codecs": [{"name": "bytes", "configuration": {"endian": "little"}}]})
        .to_string();
        let v3 = open_with(&[
            (
                "zarr.json",
                r#"{"zarr_format": 4, "node_type": "group", "consolidated_metadata":
                    {"kind": "inline", "must_understand": false, "metadata": {"x": {}}}}"#,
            ),
            ("a/zarr.json", &array),
        ]);
        assert_eq!(
            found(&v3),
            [(
                "fieldglass.zarr.edition-limit",
                "ignored",
                "zarr.json".into()
            )]
        );
        assert_eq!(v3.group().arrays_qualified().len(), 1);
        assert_eq!(v3.group().arrays_qualified()[0].0, "a");
    }

    /// A v3 node with no `node_type`, or one v3 does not have, is read as a
    /// group, and the finding says what it stated (#2338).
    #[test]
    fn an_unknown_node_type_is_read_as_a_group_with_a_finding() {
        let store = open_with(&[
            ("zarr.json", r#"{"zarr_format": 3, "node_type": "group"}"#),
            ("a/zarr.json", r#"{"zarr_format": 3, "node_type": "Array"}"#),
            ("b/zarr.json", r#"{"zarr_format": 3}"#),
        ]);
        assert_eq!(
            found(&store),
            [
                ("zarr.metadata.node-type", "repaired", "a/zarr.json".into()),
                ("zarr.metadata.node-type", "repaired", "b/zarr.json".into()),
            ]
        );
        let f = store.findings();
        // The value bare, a JSON string without its quotes (#2408).
        assert_eq!((f[0].found(), f[0].used()), (Some("Array"), Some("group")));
        assert_eq!(f[1].found(), None);
        // Neither holds an array's keys, so nothing is left out.
        assert!(store.left_out().is_empty());

        // One that does is also left out by name, so a host's list of what
        // it could not show names it (#2338); the root's under its name.
        let array = r#"{"zarr_format": 3, "node_type": "Array", "shape": [2],
            "data_type": "int16"}"#;
        let store = open_with(&[
            ("zarr.json", r#"{"zarr_format": 3, "node_type": "group"}"#),
            ("a/zarr.json", array),
            (
                "a/b/zarr.json",
                r#"{"zarr_format": 3, "data_type": "int16"}"#,
            ),
            ("c/zarr.json", r#"{"zarr_format": 3, "node_type": "Array"}"#),
        ]);
        assert_eq!(found(&store).len(), 3);
        let left_out = store.left_out();
        let left: Vec<_> = left_out
            .iter()
            .map(|l| (l.name.as_str(), l.cause.clone(), l.reason.as_str()))
            .collect();
        assert_eq!(
            left,
            [
                (
                    "a",
                    LeftOutCause::unreadable_document("zarr.json"),
                    "its zarr.json describes an array but states node_type \"Array\", not \
                     \"array\", so it is read as a group"
                ),
                (
                    "a/b",
                    LeftOutCause::unreadable_document("zarr.json"),
                    "its zarr.json describes an array but states no node_type, so it is read \
                     as a group"
                ),
            ]
        );
        assert_eq!(store.group().groups[0].name, "a");
        let objects = fieldglass_core::bytes::MemoryObjects::from_iter([(
            "zarr.json".to_string(),
            array.as_bytes().to_vec(),
        )]);
        let named = ZarrStore::open_named(&objects, "s.zarr").expect("opens");
        assert_eq!(named.left_out()[0].name, "s.zarr");
    }

    /// Of two keys that repair to one name, the first is read and the other
    /// ignored, whether the store was walked or its v3 consolidated metadata
    /// read (#2402). A plain one always wins, which
    /// `kerchunk_object_source.rs` holds both readers to.
    #[test]
    fn of_two_repaired_keys_for_one_node_the_first_is_read() {
        let store = open_with(&[
            (".zgroup", r#"{"zarr_format": 2}"#),
            ("/t/.zarray", &zarray().to_string()),
            ("//t/.zarray", &zarray().to_string()),
        ]);
        assert_eq!(
            found(&store),
            [
                ("zarr.key.path", "repaired", "//t/.zarray".into()),
                ("zarr.key.path", "ignored", "/t/.zarray".into()),
            ]
        );
        let keys = store.chunk_keys("t", &[0..1, 0..1]).unwrap();
        assert_eq!(keys[0].1, "//t/0.0");

        // A v2 `.zmetadata` takes the same one. Its findings name it, and
        // each key in `found` (#2577).
        let store = ZarrStore::open(consolidated(&["/t/.zarray", "//t/.zarray"])).unwrap();
        assert_eq!(
            found(&store),
            [
                ("zarr.key.path", "repaired", ".zmetadata".into()),
                ("zarr.key.path", "ignored", ".zmetadata".into()),
            ]
        );
        let found = store.findings();
        let keys: Vec<_> = found.iter().map(|f| f.found()).collect();
        assert_eq!(keys, [Some("//t/.zarray"), Some("/t/.zarray")]);
        let keys = store.chunk_keys("t", &[0..1, 0..1]).unwrap();
        assert_eq!(keys[0].1, "//t/0.0");

        let array = serde_json::json!({"zarr_format": 3, "node_type": "array",
            "shape": [2], "data_type": "int16",
            "chunk_grid": {"name": "regular", "configuration": {"chunk_shape": [2]}},
            "chunk_key_encoding": {"name": "default"}, "fill_value": 0,
            "codecs": [{"name": "bytes", "configuration": {"endian": "little"}}]});
        let root = serde_json::json!({"zarr_format": 3, "node_type": "group",
            "consolidated_metadata": {"kind": "inline", "must_understand": false,
            "metadata": {"/v": array, "v": array, "a//b": array, "/a/b": array}}});
        let objects = fieldglass_core::bytes::MemoryObjects::from_iter([(
            "zarr.json",
            root.to_string().into_bytes(),
        )]);
        let store = ZarrStore::open(objects).unwrap();
        assert_eq!(
            found_in_root(&store),
            [
                ("zarr.key.path", "ignored", "/v".into()),
                ("zarr.key.path", "ignored", "a//b".into()),
            ]
        );
        let names: Vec<String> = store
            .group()
            .arrays_qualified()
            .into_iter()
            .map(|(name, _)| name)
            .collect();
        assert_eq!(names, ["v", "a/b"]);
    }

    /// Between two renamed directories a v3 walk reads the shallower, which
    /// it meets first, and a v2 store the name that sorts first. A twin
    /// stored inside an array's directory is never listed, so it has no
    /// finding (#2432).
    #[test]
    fn the_first_of_two_renamed_directories_is_the_walks_in_v3_and_the_names_in_v2() {
        let zarray = zarray().to_string();
        let array = r#"{"zarr_format": 3, "node_type": "array", "shape": [2],
            "data_type": "int16",
            "chunk_grid": {"name": "regular", "configuration": {"chunk_shape": [2]}},
            "chunk_key_encoding": {"name": "default"}, "fill_value": 0,
            "codecs": [{"name": "bytes", "configuration": {"endian": "little"}}]}"#;
        let store = open_with(&[
            ("zarr.json", r#"{"zarr_format": 3, "node_type": "group"}"#),
            ("//t/zarr.json", array),
            ("/t/zarr.json", array),
        ]);
        assert_eq!(
            found(&store),
            [
                ("zarr.key.path", "repaired", "/t/zarr.json".into()),
                ("zarr.key.path", "ignored", "//t/zarr.json".into()),
            ]
        );
        let region = 0..1;
        let keys = store
            .chunk_keys("t", std::slice::from_ref(&region))
            .unwrap();
        assert_eq!(keys[0].1, "/t/c/0");

        let store = open_with(&[
            (".zgroup", r#"{"zarr_format": 2}"#),
            ("//t/.zarray", &zarray),
            ("/t/.zarray", &zarray),
        ]);
        let keys = store.chunk_keys("t", &[0..1, 0..1]).unwrap();
        assert_eq!(keys[0].1, "//t/0.0");

        let store = open_with(&[
            (".zgroup", r#"{"zarr_format": 2}"#),
            ("t/.zarray", &zarray),
            ("t//.zarray", &zarray),
        ]);
        assert!(store.findings().is_empty());
    }

    /// Each finding as `(object, variable)`: where it is placed (#2476).
    fn placed<O: ObjectSource>(store: &ZarrStore<O>) -> Vec<(String, Option<String>)> {
        store
            .findings()
            .iter()
            .map(|f| {
                (
                    f.object().unwrap_or_default().to_string(),
                    f.location().variable.clone(),
                )
            })
            .collect()
    }

    /// A finding about a document the walk reads as an array's is at that
    /// array, by the name the store lists it under; one about the root's
    /// document or a group's, or a key the walk does not read, is at no
    /// variable. The object is the key either way (#2476).
    #[test]
    fn a_finding_about_an_arrays_document_is_at_the_array() {
        let at = |key: &str, array: Option<&str>| (key.to_string(), array.map(str::to_string));
        let zarray = r#"{"shape": [2], "chunks": [2], "dtype": "<i2", "fill_value": 0,
            "compressor": null, "filters": null, "order": "C"}"#;

        // v2, walked: the root's and a group's documents, and an array's.
        let v2 = open_with(&[
            (".zgroup", "{}"),
            ("g/.zgroup", "{}"),
            ("g/a/.zarray", zarray),
            ("g/a/.zattrs", "[]"),
            ("h/.zgroup", r#"{"zarr_format": 2}"#),
            ("h/.zattrs", "[]"),
        ]);
        assert_eq!(v2.group().arrays_qualified()[0].0, "g/a");
        assert_eq!(
            placed(&v2),
            [
                at(".zgroup", None),
                at("g/.zgroup", None),
                at("g/a/.zarray", Some("g/a")),
                at("g/a/.zattrs", Some("g/a")),
                at("h/.zattrs", None),
            ]
        );

        // A `.zarray` that is not JSON is still the array's: the node is
        // left out under that name, and its `.zattrs` is placed there.
        let unreadable = open_with(&[
            (".zgroup", r#"{"zarr_format": 2}"#),
            ("t/.zarray", "not json"),
            ("t/.zattrs", "[]"),
        ]);
        assert_eq!(unreadable.left_out()[0].name, "t");
        assert_eq!(placed(&unreadable), [at("t/.zattrs", Some("t"))]);

        // A renamed key is placed at the name it is read as; the twin that
        // is ignored is the document of no array.
        let renamed = open_with(&[
            (".zgroup", r#"{"zarr_format": 2}"#),
            ("/t/.zarray", zarray),
            ("//t/.zarray", zarray),
        ]);
        assert_eq!(
            placed(&renamed),
            [
                at("//t/.zarray", Some("t")),
                at("//t/.zarray", Some("t")),
                at("/t/.zarray", None),
            ]
        );
        // So it is from a `.zmetadata`, which is read the same way, and
        // which each finding names, with the key in `found` (#2577).
        let zmetadata = ZarrStore::open(consolidated(&["/t/.zarray", "g//.zgroup"])).unwrap();
        assert_eq!(
            placed(&zmetadata),
            [at(".zmetadata", Some("t")), at(".zmetadata", None)]
        );
        let found = zmetadata.findings();
        let keys: Vec<_> = found.iter().map(|f| f.found()).collect();
        assert_eq!(keys, [Some("/t/.zarray"), Some("g//.zgroup")]);

        // An array at the root has no name in the store, so its documents
        // are the root's.
        let root_array = open_with(&[(".zarray", zarray), (".zattrs", "[]")]);
        assert_eq!(
            placed(&root_array),
            [at(".zarray", None), at(".zattrs", None)]
        );

        // v3, walked.
        let array = r#"{"node_type": "array", "shape": [2], "data_type": "int16",
            "chunk_grid": {"name": "regular", "configuration": {"chunk_shape": [2]}},
            "chunk_key_encoding": {"name": "default"}, "fill_value": 0,
            "codecs": [{"name": "bytes", "configuration": {"endian": "little"}}],
            "attributes": []}"#;
        let v3 = open_with(&[
            ("zarr.json", r#"{"node_type": "group"}"#),
            ("a/zarr.json", array),
            (
                "g/zarr.json",
                r#"{"zarr_format": 3, "node_type": "group", "attributes": 1}"#,
            ),
            ("u/zarr.json", r#"{"zarr_format": 3, "node_type": "Array"}"#),
            ("/t/zarr.json", array),
        ]);
        assert_eq!(
            placed(&v3),
            [
                at("zarr.json", None),
                at("a/zarr.json", Some("a")),
                at("a/zarr.json", Some("a")),
                at("g/zarr.json", None),
                at("u/zarr.json", None),
                // A level below the others, being under `/`.
                at("/t/zarr.json", Some("t")),
                at("/t/zarr.json", Some("t")),
                at("/t/zarr.json", Some("t")),
            ]
        );

        // v3, consolidated: a path the walk repairs, of an array and of a
        // group, and documents that state no `zarr_format`.
        let root = format!(
            r#"{{"zarr_format": 3, "node_type": "group", "consolidated_metadata":
                {{"kind": "inline", "must_understand": false,
                 "metadata": {{"//v": {array}, "//g": {{"node_type": "group"}},
                 "//u": {{"zarr_format": 3, "node_type": "Array"}}}}}}}}"#
        );
        let consolidated = open_with(&[("zarr.json", &root)]);
        // A path's repair is the array's when its document is, as a walked
        // key's is (#2499); a group's is at no variable. Each names the
        // root's `zarr.json`, which holds them all (#2511).
        assert_eq!(
            placed(&consolidated),
            [
                at("zarr.json", None),
                at("zarr.json", None),
                at("zarr.json", Some("v")),
                at("zarr.json", None),
                at("zarr.json", None),
                at("zarr.json", Some("v")),
                at("zarr.json", Some("v")),
            ]
        );
    }

    /// An array whose metadata does not parse is named by the document its
    /// bytes came from: its own `.zarray` or `zarr.json` in a walked store,
    /// the `.zmetadata` that holds it (#2469), or the root `zarr.json`'s
    /// `consolidated_metadata` (#2511). That is so for a document left out at
    /// the open and for a codec chain refused later.
    #[test]
    fn an_unreadable_document_is_the_one_its_bytes_came_from() {
        let causes = |store: &ZarrStore<fieldglass_core::bytes::MemoryObjects>| {
            let mut left = store.left_out();
            left.extend(store.undecodable());
            left.into_iter()
                .map(|l| (l.name, l.cause))
                .collect::<Vec<_>>()
        };
        let named = |names: &[&str], document: &str| {
            names
                .iter()
                .map(|name| {
                    (
                        (*name).to_string(),
                        LeftOutCause::unreadable_document(document),
                    )
                })
                .collect::<Vec<_>>()
        };
        // `t`'s datetime has no unit, and `u`'s filters are no list, which
        // only building its codec chain refuses.
        let t = r#"{"zarr_format": 2, "shape": [2], "chunks": [2], "dtype": "<M8[]",
            "fill_value": 0, "compressor": null, "filters": null, "order": "C"}"#;
        let u = r#"{"zarr_format": 2, "shape": [2], "chunks": [2], "dtype": "<i2",
            "fill_value": 0, "compressor": null, "filters": 5, "order": "C"}"#;
        let walked = open_with(&[
            (".zgroup", r#"{"zarr_format": 2}"#),
            ("t/.zarray", t),
            ("u/.zarray", u),
        ]);
        let mut want = named(&["t"], ".zarray");
        if cfg!(feature = "codecs") {
            want.extend(named(&["u"], ".zarray"));
        }
        assert_eq!(causes(&walked), want);

        // The same documents in a `.zmetadata`, and no `t/.zarray` or
        // `u/.zarray` in the store.
        let zmetadata = format!(
            r#"{{"zarr_consolidated_format": 1, "metadata": {{
                ".zgroup": {{"zarr_format": 2}}, "t/.zarray": {t}, "u/.zarray": {u}}}}}"#
        );
        let consolidated = open_with(&[
            (".zgroup", r#"{"zarr_format": 2}"#),
            (".zmetadata", &zmetadata),
        ]);
        let mut want = named(&["t"], ".zmetadata");
        if cfg!(feature = "codecs") {
            want.extend(named(&["u"], ".zmetadata"));
        }
        assert_eq!(causes(&consolidated), want);

        // v3, walked and consolidated: the array's own `zarr.json`, and the
        // root's `consolidated_metadata`, which a store built from references
        // may hold no other `zarr.json` beside.
        let v = r#"{"zarr_format": 3, "node_type": "array", "shape": [2],
            "data_type": "int16", "chunk_grid": {"name": "regular",
            "configuration": {"chunk_shape": "two"}},
            "chunk_key_encoding": {"name": "default"}, "fill_value": 0,
            "codecs": [{"name": "bytes", "configuration": {"endian": "little"}}]}"#;
        let group = r#"{"zarr_format": 3, "node_type": "group"}"#;
        let walked = open_with(&[("zarr.json", group), ("v/zarr.json", v)]);
        assert_eq!(causes(&walked), named(&["v"], "zarr.json"));
        let root = format!(
            r#"{{"zarr_format": 3, "node_type": "group", "consolidated_metadata":
                {{"kind": "inline", "must_understand": false, "metadata": {{"v": {v}}}}}}}"#
        );
        let consolidated = open_with(&[("zarr.json", &root)]);
        assert_eq!(
            causes(&consolidated),
            named(&["v"], "consolidated_metadata")
        );

        // So for an entry whose codec chain is refused later, and one read as
        // a group as it states no node type. A root array is no entry: its
        // own document holds the consolidated metadata.
        let u = r#"{"zarr_format": 3, "node_type": "array", "shape": [2],
            "data_type": "int16", "chunk_grid": {"name": "regular",
            "configuration": {"chunk_shape": [2]}},
            "chunk_key_encoding": {"name": "default"}, "fill_value": 0, "codecs": 5}"#;
        let w = r#"{"zarr_format": 3, "shape": [2], "data_type": "int16"}"#;
        let root = format!(
            r#"{{"zarr_format": 3, "node_type": "group", "consolidated_metadata":
                {{"kind": "inline", "must_understand": false,
                  "metadata": {{"u": {u}, "w": {w}}}}}}}"#
        );
        let entries = open_with(&[("zarr.json", &root)]);
        let mut want = named(&["w"], "consolidated_metadata");
        if cfg!(feature = "codecs") {
            want.extend(named(&["u"], "consolidated_metadata"));
        }
        assert_eq!(causes(&entries), want);
        let root_array = v.replacen(
            "\"codecs\"",
            r#""consolidated_metadata": {"kind": "inline", "must_understand": false,
                "metadata": {}}, "codecs""#,
            1,
        );
        let root_array = open_with(&[("zarr.json", &root_array)]);
        assert_eq!(causes(&root_array), named(&[""], "zarr.json"));
    }

    /// A finding about an entry in a v3 root's `consolidated_metadata` names
    /// the root's `zarr.json` as its object, which is the store key its bytes
    /// are under, and the entry's path, as written, in its message (#2511).
    /// A store built from references may hold no `g/zarr.json` at all. Each
    /// is still placed at its array. A walked store names each node's own
    /// `zarr.json`.
    #[test]
    fn a_finding_about_a_v3_consolidated_entry_names_the_root_document() {
        let array = r#"{"node_type": "array", "shape": [2], "data_type": "int16",
            "chunk_grid": {"name": "regular", "configuration": {"chunk_shape": [2]}},
            "chunk_key_encoding": {"name": "default"}, "fill_value": 0,
            "codecs": [{"name": "bytes", "configuration": {"endian": "little"}}]}"#;
        let group = r#"{"zarr_format": 3, "node_type": "group", "attributes": 5}"#;
        let deep = vec!["d"; MAX_NODE_DEPTH + 1].join("/");
        let root = format!(
            r#"{{"zarr_format": 3, "node_type": "group", "consolidated_metadata":
                {{"kind": "inline", "must_understand": false, "metadata": {{
                "g": {group}, "a": {array}, "v": "oops", "//w": {{"zarr_format": 3}},
                "{deep}": {{"zarr_format": 3, "node_type": "group"}}}}}}}}"#
        );
        let store = open_with(&[("zarr.json", &root)]);
        let all: Vec<_> = store
            .findings()
            .iter()
            .map(|f| {
                (
                    f.rule().id(),
                    f.object().unwrap_or_default().to_string(),
                    f.location().variable.clone(),
                    f.message().to_string(),
                )
            })
            .collect();
        let entry =
            |path: &str| format!("the consolidated_metadata entry \"{path}\" of \"zarr.json\"");
        let at = |rule, variable: Option<&str>, message: String| {
            (
                rule,
                "zarr.json".to_string(),
                variable.map(str::to_string),
                message,
            )
        };
        assert_eq!(
            all,
            [
                at(
                    "zarr.key.path",
                    None,
                    "read the consolidated_metadata key \"//w\" as \"w\": a store path has no \
                     empty segment"
                        .to_string()
                ),
                at(
                    "zarr.metadata.zarr-format",
                    Some("a"),
                    format!(
                        "{} states no zarr_format; read as 3, the edition of the \
                         zarr.json that holds it",
                        entry("a")
                    )
                ),
                at(
                    "fieldglass.zarr.depth-limit",
                    None,
                    format!(
                        "ignored {}: the group's path has 129 segments, more than the 128 this \
                         reader reads",
                        entry(&deep)
                    )
                ),
                at(
                    "zarr.attributes.object",
                    None,
                    format!(
                        "the attributes in {} are a number, not an object, so none of them were \
                         read",
                        entry("g")
                    )
                ),
                at(
                    "zarr.metadata.zarr-format",
                    None,
                    format!(
                        "{} is not read (Zarr metadata states no `zarr_format`), so the group is \
                         listed without its attributes",
                        entry("v")
                    )
                ),
                at(
                    "zarr.metadata.node-type",
                    None,
                    format!("{} states no node_type; read as a group", entry("//w"))
                ),
            ]
        );

        // Walked, the same documents are each node's own.
        let walked = open_with(&[
            ("zarr.json", r#"{"zarr_format": 3, "node_type": "group"}"#),
            ("g/zarr.json", group),
            ("a/zarr.json", array),
        ]);
        assert_eq!(
            found(&walked),
            [
                (
                    "zarr.metadata.zarr-format",
                    "repaired",
                    "a/zarr.json".into()
                ),
                ("zarr.attributes.object", "ignored", "g/zarr.json".into()),
            ]
        );
        assert_eq!(
            said(&walked)[0],
            "\"a/zarr.json\" states no zarr_format; read as 3, the only edition that writes a \
             zarr.json"
        );
    }

    /// v2 documents, by store key, behind every finding a walk makes of a
    /// `.zmetadata` entry or its key (#2577).
    fn zmetadata_entries() -> Vec<(String, String)> {
        let array = r#"{"zarr_format": 2, "shape": [2], "chunks": [2], "dtype": "<i2",
            "compressor": null, "fill_value": 0, "order": "C", "filters": null}"#;
        let deep = vec!["d"; MAX_NODE_DEPTH + 1].join("/");
        [
            (".zgroup", "{}"),
            ("a/.zarray", &array.replace(r#""zarr_format": 2, "#, "")),
            ("g/.zgroup", r#"{"zarr_format": 2}"#),
            ("g/.zattrs", "5"),
            ("v/.zgroup", r#"{"zarr_format": 3}"#),
            ("/t/.zarray", array),
            ("t/u/.zarray", array),
            ("x/.zarray", array),
            ("x//.zarray", array),
            (&format!("{deep}/.zgroup"), r#"{"zarr_format": 2}"#),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
    }

    /// A finding about an entry of a v2 `.zmetadata`, or its key, names the
    /// `.zmetadata` as its object, and the entry's store key in its message
    /// (#2577), as a v3 entry names the root's `zarr.json` (#2511). The walk
    /// reads the documents from there, so in a store that holds only the
    /// `.zmetadata` no key of the store holds the entry on its own. A store
    /// that also holds each document under its own key says the same, as
    /// those are not read. A walked store names each document's own key.
    #[test]
    fn a_finding_about_a_zmetadata_entry_names_the_zmetadata() {
        let entries = zmetadata_entries();
        let mut metadata: serde_json::Map<String, Value> = entries
            .iter()
            .map(|(k, v)| (k.clone(), serde_json::from_str(v).expect("JSON")))
            .collect();
        metadata.insert("//".to_string(), serde_json::json!({}));
        let zmetadata = serde_json::json!({ "metadata": metadata }).to_string();
        let all = |store: &ZarrStore<fieldglass_core::bytes::MemoryObjects>| {
            store
                .findings()
                .iter()
                .map(|f| {
                    (
                        f.rule().id(),
                        f.object().unwrap_or_default().to_string(),
                        f.location().variable.clone(),
                        f.message().to_string(),
                    )
                })
                .collect::<Vec<_>>()
        };
        let entry = |key: &str| format!("the metadata entry \"{key}\" of \".zmetadata\"");
        let at = |rule, variable: Option<&str>, message: String| {
            (
                rule,
                ".zmetadata".to_string(),
                variable.map(str::to_string),
                message,
            )
        };
        let deep = format!("{}/.zgroup", vec!["d"; MAX_NODE_DEPTH + 1].join("/"));
        let expected = [
            at(
                "zarr.consolidated.format",
                None,
                "\".zmetadata\" states no zarr_consolidated_format; read as 1, the only version"
                    .to_string(),
            ),
            at(
                "zarr.key.path",
                None,
                "ignored the .zmetadata key \"//\": it names no node of its own".to_string(),
            ),
            at(
                "zarr.metadata.zarr-format",
                None,
                format!(
                    "{} states no zarr_format; read as 2, the only edition that writes a .zgroup",
                    entry(".zgroup")
                ),
            ),
            at(
                "zarr.key.path",
                Some("t"),
                "read the .zmetadata key \"/t/.zarray\" as \"t/.zarray\": a store path does not \
                 begin with `/`"
                    .to_string(),
            ),
            at(
                "zarr.metadata.zarr-format",
                Some("a"),
                format!(
                    "{} states no zarr_format; read as 2, the only edition that writes a .zarray",
                    entry("a/.zarray")
                ),
            ),
            at(
                "fieldglass.zarr.depth-limit",
                None,
                format!(
                    "ignored {}: the group's path has 129 segments, more than the 128 this \
                     reader reads",
                    entry(&deep)
                ),
            ),
            at(
                "zarr.attributes.object",
                None,
                format!(
                    "the attributes in {} are a number, not an object, so none of them were read",
                    entry("g/.zattrs")
                ),
            ),
            at(
                "zarr.key.path",
                None,
                "ignored the .zmetadata key \"t/u/.zarray\": it is below the array \"t\", and an \
                 array has no children"
                    .to_string(),
            ),
            at(
                "zarr.metadata.zarr-format",
                None,
                format!(
                    "{} is not read (this .zgroup states zarr_format 3, not 2), so the group is \
                     listed without its attributes",
                    entry("v/.zgroup")
                ),
            ),
            at(
                "zarr.key.path",
                None,
                "ignored the .zmetadata key \"x//.zarray\": read as \"x/.zarray\", it names a \
                 node another key already gave"
                    .to_string(),
            ),
        ];
        let only = open_with(&[(".zmetadata", &zmetadata)]);
        assert_eq!(all(&only), expected);

        // Beside the documents under their own keys, the walk still reads
        // the `.zmetadata`, and says the same.
        let mut both: Vec<(&str, &str)> = vec![(".zmetadata", &zmetadata)];
        both.extend(entries.iter().map(|(k, v)| (k.as_str(), v.as_str())));
        assert_eq!(all(&open_with(&both)), expected);

        // Without it, each document is read from its own key, which its
        // finding names.
        let walked: Vec<(&str, &str)> = entries
            .iter()
            .filter(|(k, _)| {
                ["", "a/", "g/"]
                    .iter()
                    .any(|d| k.strip_prefix(d).is_some_and(|f| !f.contains('/')))
            })
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        let walked = open_with(&walked);
        assert_eq!(
            found(&walked),
            [
                ("zarr.metadata.zarr-format", "repaired", ".zgroup".into()),
                ("zarr.metadata.zarr-format", "repaired", "a/.zarray".into()),
                ("zarr.attributes.object", "ignored", "g/.zattrs".into()),
            ]
        );
        assert_eq!(
            said(&walked)[2],
            "the attributes in \"g/.zattrs\" are a number, not an object, so none of them were read"
        );

        // An array's note names its `.zattrs`, which the entry is keyed by,
        // and its finding is at the array.
        let array = &entries[5].1;
        let zmetadata = format!(
            r#"{{"zarr_consolidated_format": 1, "metadata": {{".zgroup": {{"zarr_format": 2}},
                "a/.zarray": {array}, "a/.zattrs": 5}}}}"#
        );
        let store = open_with(&[(".zmetadata", &zmetadata)]);
        assert_eq!(
            store.attributes_not_read("a").as_deref(),
            Some(
                "its .zattrs holds a number, not an object, so none of the attributes in it were read"
            )
        );
        assert_eq!(
            all(&store),
            [at(
                "zarr.attributes.object",
                Some("a"),
                format!(
                    "the attributes in {} are a number, not an object, so none of them were read",
                    entry("a/.zattrs")
                ),
            )]
        );
        // So does the root group's note when its `.zgroup` is refused.
        let refused = r#"{"metadata": {".zgroup": {"zarr_format": 3}}}"#;
        let store = open_with(&[(".zmetadata", refused)]);
        assert_eq!(
            store.global_attributes_not_read().as_deref(),
            Some(
                "its .zgroup is not read (this .zgroup states zarr_format 3, not 2), so none of \
                 its attributes were read"
            )
        );
    }

    /// An array in a v3 root's `consolidated_metadata` whose `attributes` is
    /// not an object says its entry is what held them, since it has no
    /// `zarr.json` of its own (#2511).
    #[test]
    fn an_entrys_unread_attributes_name_the_entry() {
        let array = r#"{"zarr_format": 3, "node_type": "array", "shape": [2],
            "data_type": "int16", "attributes": 5,
            "chunk_grid": {"name": "regular", "configuration": {"chunk_shape": [2]}},
            "chunk_key_encoding": {"name": "default"}, "fill_value": 0,
            "codecs": [{"name": "bytes", "configuration": {"endian": "little"}}]}"#;
        let root = format!(
            r#"{{"zarr_format": 3, "node_type": "group", "consolidated_metadata":
                {{"kind": "inline", "must_understand": false, "metadata": {{"a": {array}}}}}}}"#
        );
        let store = open_with(&[("zarr.json", &root)]);
        assert_eq!(
            store.attributes_not_read("a").as_deref(),
            Some(
                "the `attributes` of its entry in the root's consolidated_metadata holds a \
                 number, not an object, so none of the attributes in it were read"
            )
        );
        let walked = open_with(&[
            ("zarr.json", r#"{"zarr_format": 3, "node_type": "group"}"#),
            ("a/zarr.json", array),
        ]);
        assert_eq!(
            walked.attributes_not_read("a").as_deref(),
            Some(
                "the `attributes` of its zarr.json holds a number, not an object, so none of \
                 the attributes in it were read"
            )
        );
    }

    /// Every refusal of a v3 `consolidated_metadata` entry calls it the
    /// entry: it has no `zarr.json` of its own to be "this zarr.json". The
    /// same documents walked are still worded as their files (#2579).
    #[test]
    fn a_refusal_of_a_consolidated_entry_names_the_entry() {
        let array = |format: u8, data_type: &str| {
            format!(
                r#"{{"zarr_format": {format}, "node_type": "array", "shape": [2],
                    "data_type": "{data_type}", "chunk_grid": {{"name": "regular",
                    "configuration": {{"chunk_shape": [2]}}}},
                    "chunk_key_encoding": {{"name": "default"}}, "fill_value": 0,
                    "codecs": [{{"name": "bytes"}}]}}"#
            )
        };
        // An element type no edition reads, so the code is checked against the
        // same entry read with one that is.
        let y = array(2, "string");
        let w = r#"{"zarr_format": 3, "shape": [2], "data_type": "int16"}"#.to_string();
        let grid = array(3, "int16").replace("chunk_grid", "grid");
        let kind = array(3, "int16").replace("data_type", "kind");
        let codecs = array(3, "int16").replace("\"codecs\"", "\"chain\"");
        let r = r#"{"zarr_format": 2, "node_type": "group"}"#.to_string();
        let documents = [
            ("codecs", codecs),
            ("grid", grid),
            ("kind", kind),
            ("r", r),
            ("w", w),
            ("y", y),
        ];
        let entries: Vec<String> = documents
            .iter()
            .map(|(name, document)| format!("\"{name}\": {document}"))
            .collect();
        let root = format!(
            r#"{{"zarr_format": 3, "node_type": "group", "consolidated_metadata":
                {{"kind": "inline", "must_understand": false, "metadata": {{{}}}}}}}"#,
            entries.join(",")
        );
        let consolidated = open_with(&[("zarr.json", &root)]);

        let keys: Vec<String> = documents
            .iter()
            .map(|(name, _)| format!("{name}/zarr.json"))
            .collect();
        let mut files = vec![("zarr.json", r#"{"zarr_format": 3, "node_type": "group"}"#)];
        files.extend(
            keys.iter()
                .zip(&documents)
                .map(|(key, (_, document))| (key.as_str(), document.as_str())),
        );
        let walked = open_with(&files);

        let reasons = |store: &ZarrStore<fieldglass_core::bytes::MemoryObjects>| {
            let mut left = store.left_out();
            left.sort_by(|a, b| a.name.cmp(&b.name));
            left.into_iter()
                .map(|l| (l.name, l.reason, l.cause))
                .collect::<Vec<_>>()
        };
        let want = |document: &str, its: &str, this: &str, lacking: &str| {
            [
                (
                    "codecs",
                    format!("parse error: {lacking} states no `codecs`"),
                ),
                (
                    "grid",
                    format!("parse error: {lacking} states no `chunk_grid`"),
                ),
                (
                    "kind",
                    format!("parse error: {lacking} states no `data_type`"),
                ),
                (
                    "w",
                    format!(
                        "{its} describes an array but states no node_type, so it is read as \
                         a group"
                    ),
                ),
                (
                    "y",
                    format!("parse error: {this} states zarr_format 2, not 3"),
                ),
            ]
            .map(|(name, reason)| {
                (
                    name.to_string(),
                    reason,
                    LeftOutCause::unreadable_document(document),
                )
            })
            .to_vec()
        };
        assert_eq!(
            reasons(&consolidated),
            want(
                "consolidated_metadata",
                "its entry in the root's consolidated_metadata",
                "this entry",
                "this entry"
            )
        );
        assert_eq!(
            reasons(&walked),
            want(
                "zarr.json",
                "its zarr.json",
                "this zarr.json",
                "Zarr v3 zarr.json"
            )
        );

        let refused = |store: &ZarrStore<fieldglass_core::bytes::MemoryObjects>| {
            said(store)
                .into_iter()
                .find(|m| m.contains("zarr_format 2"))
                .expect("a finding of the group")
        };
        assert_eq!(
            refused(&consolidated),
            "the consolidated_metadata entry \"r\" of \"zarr.json\" is not read (this entry \
             states zarr_format 2, not 3), so the group is listed without its attributes"
        );
        assert_eq!(
            refused(&walked),
            "\"r/zarr.json\" is not read (this zarr.json states zarr_format 2, not 3), so the \
             group is listed without its attributes"
        );
    }

    /// A group the reader refuses notes which document was not read: its
    /// own, or its entry in the root's `consolidated_metadata` (#2511).
    #[test]
    fn a_refused_groups_note_names_its_entry() {
        let note = |key: DocKey| {
            let why = FieldglassError::Parse("bad".into());
            match refused_group(&why, &key, &mut Found::default()) {
                Node::Group { unread, .. } => unread.unwrap(),
                _ => panic!("a refused group is a group"),
            }
        };
        assert_eq!(
            note(DocKey::Entry("g".into())),
            "its entry in the root's consolidated_metadata is not read (bad), so none of its \
             attributes were read"
        );
        assert_eq!(
            note(DocKey::Stored("g/zarr.json".into())),
            "its zarr.json is not read (bad), so none of its attributes were read"
        );
        assert_eq!(
            note(DocKey::Stored("g/.zgroup".into())),
            "its .zgroup is not read (bad), so none of its attributes were read"
        );
    }

    /// Of two v3 consolidated paths that both need a repair, the first by
    /// path, compared byte by byte, is read, whether or not it begins with
    /// the spec's `/` (#2469 note 1).
    #[test]
    fn of_two_v3_paths_that_need_a_repair_the_first_by_path_is_read() {
        let array = |length: u64| {
            serde_json::json!({"zarr_format": 3, "node_type": "array",
                "shape": [length], "data_type": "int16",
                "chunk_grid": {"name": "regular", "configuration": {"chunk_shape": [1]}},
                "chunk_key_encoding": {"name": "default"}, "fill_value": 0,
                "codecs": [{"name": "bytes", "configuration": {"endian": "little"}}]})
        };
        let open = |metadata: serde_json::Value| {
            let root = serde_json::json!({"zarr_format": 3, "node_type": "group",
                "consolidated_metadata": {"kind": "inline", "must_understand": false,
                "metadata": metadata}});
            open_with(&[("zarr.json", &root.to_string())])
        };
        let length = |store: &ZarrStore<fieldglass_core::bytes::MemoryObjects>, name: &str| {
            store.stored(name).unwrap().meta.grid().shape()[0]
        };
        // `!` sorts before `/`, so the path without a leading `/` is first.
        let store = open(serde_json::json!({"/!//x": array(2), "!//x": array(3)}));
        assert_eq!(
            found_in_root(&store),
            [
                ("zarr.key.path", "repaired", "!//x".into()),
                ("zarr.key.path", "ignored", "/!//x".into()),
            ]
        );
        assert_eq!(length(&store, "!/x"), 3);
        // And `/` sorts before `a`, so here the path with one is.
        let store = open(serde_json::json!({"/a//b": array(2), "a//b": array(3)}));
        assert_eq!(
            found_in_root(&store),
            [
                ("zarr.key.path", "repaired", "/a//b".into()),
                ("zarr.key.path", "ignored", "a//b".into()),
            ]
        );
        assert_eq!(length(&store, "a/b"), 2);
    }

    /// An array has no children, in consolidated metadata as in a walk: a
    /// node listed below an array, or below a root array, is ignored with a
    /// `zarr.key.path` finding, as a walk ignores a directory renamed below
    /// one (#2415, #2469 note 2). The array named is the shallowest. A node
    /// below a group, or one that only shares a prefix with an array, is
    /// read.
    #[test]
    fn consolidated_metadata_lists_no_node_below_an_array() {
        let array = serde_json::json!({"zarr_format": 3, "node_type": "array",
            "shape": [2], "data_type": "int16",
            "chunk_grid": {"name": "regular", "configuration": {"chunk_shape": [2]}},
            "chunk_key_encoding": {"name": "default"}, "fill_value": 0,
            "codecs": [{"name": "bytes", "configuration": {"endian": "little"}}]});
        let group = serde_json::json!({"zarr_format": 3, "node_type": "group"});
        let open = |root: serde_json::Value, metadata: serde_json::Value| {
            let mut root = root;
            root["consolidated_metadata"] = serde_json::json!({"kind": "inline",
                "must_understand": false, "metadata": metadata});
            open_with(&[("zarr.json", &root.to_string())])
        };
        let names = |store: &ZarrStore<fieldglass_core::bytes::MemoryObjects>| -> Vec<String> {
            let arrays = store.group().arrays_qualified();
            arrays.into_iter().map(|(name, _)| name).collect()
        };
        let ignored = |key: &str| ("zarr.key.path", "ignored", key.to_string());

        let store = open(
            group.clone(),
            serde_json::json!({"v": array, "/v/w": array, "v/x": group, "v//y": array,
                "v/x/z": array, "v-u": array, "g": group, "g/a": array,
                "g/a/b": group}),
        );
        assert_eq!(names(&store), ["v", "v-u", "g/a"]);
        // The plain paths first, then the others in the order read.
        assert_eq!(
            found_in_root(&store),
            [
                ignored("g/a/b"),
                ignored("v/x"),
                ignored("v/x/z"),
                ignored("/v/w"),
                ignored("v//y"),
            ]
        );
        let messages: Vec<String> = store
            .findings()
            .iter()
            .map(|f| f.message().to_string())
            .collect();
        assert_eq!(
            messages[3],
            "ignored the consolidated_metadata key \"/v/w\": read as \"v/w\", it is below \
             the array \"v\", and an array has no children"
        );
        assert!(
            messages[0].contains("the array \"g/a\","),
            "{}",
            messages[0]
        );
        // `v/x/z` is below the group `v/x` and the array `v`, which is named.
        assert!(messages[2].contains("the array \"v\","), "{}", messages[2]);
        assert!(
            store
                .findings()
                .iter()
                .all(|f| f.location().variable.is_none())
        );
        assert!(store.left_out().is_empty());

        // Under a root array, every node is below it. The root is left out
        // for its version, and is still an array.
        for root in [array.clone(), {
            let mut root = array.clone();
            root["zarr_format"] = 4.into();
            root
        }] {
            let store = open(root, serde_json::json!({"t": array, "g": group}));
            assert_eq!(found_in_root(&store), [ignored("g"), ignored("t")]);
            assert_eq!(
                store.findings()[1].message(),
                "ignored the consolidated_metadata key \"t\": it is below the root, which is an \
                 array, and an array has no children"
            );
            assert!(!names(&store).contains(&"t".to_string()));
        }

        // Past a rule's cap they are counted.
        let many: Map<String, Value> = (0..150)
            .flat_map(|i| {
                [
                    (format!("t{i:03}"), array.clone()),
                    (format!("/u{i:03}"), array.clone()),
                ]
            })
            .collect();
        let store = open(array.clone(), Value::Object(many));
        let findings = store.findings();
        assert_eq!(findings.len(), fieldglass_core::FINDINGS_PER_RULE);
        assert_eq!(findings.last().map(|f| f.unlisted()), Some(200));
        assert_eq!(findings[0].object(), Some("zarr.json"));
        assert_eq!(findings[0].found(), Some("t000"));

        // An array as deep as the tree goes has no children either.
        let deepest = vec!["d"; MAX_NODE_DEPTH].join("/");
        let store = open(
            group.clone(),
            serde_json::json!({deepest.clone(): array, format!("{deepest}/e"): array}),
        );
        assert_eq!(names(&store), std::slice::from_ref(&deepest));
        assert_eq!(found_in_root(&store), [ignored(&format!("{deepest}/e"))]);
        assert!(store.left_out().is_empty());

        // v2's `.zmetadata` the same, for a plain key and a renamed one.
        // Each names the `.zmetadata`, and the key in `found` (#2577).
        let in_zmetadata = |store: &ZarrStore<_>| {
            store
                .findings()
                .iter()
                .map(|f| {
                    assert_eq!(f.object(), Some(".zmetadata"), "{}", f.message());
                    (
                        f.rule().id(),
                        f.action().name(),
                        f.found().unwrap_or_default().to_string(),
                    )
                })
                .collect::<Vec<_>>()
        };
        let ignored = |key: &str| ("zarr.key.path", "ignored", key.to_string());
        let store = ZarrStore::open(consolidated(&[
            ".zgroup",
            "t/.zarray",
            "t/u/.zarray",
            "t/g/.zgroup",
            "/t/v/.zarray",
            "t-u/.zarray",
        ]))
        .unwrap();
        assert_eq!(names(&store), ["t", "t-u"]);
        assert_eq!(
            in_zmetadata(&store),
            [
                ignored("/t/v/.zarray"),
                ignored("t/g/.zgroup"),
                ignored("t/u/.zarray"),
            ]
        );
        assert_eq!(
            store.findings()[2].message(),
            "ignored the .zmetadata key \"t/u/.zarray\": it is below the array \"t\", and an \
             array has no children"
        );
        let store = ZarrStore::open(consolidated(&[".zarray", "t/.zarray"])).unwrap();
        assert_eq!(names(&store), [""]);
        assert_eq!(in_zmetadata(&store), [ignored("t/.zarray")]);
        // So is a root array read from `/`, as one is when the root has no
        // document of its own (#2415).
        let slashed = ZarrStore::open(consolidated(&["/.zarray", "/t/.zarray"])).unwrap();
        assert_eq!(names(&slashed), [""]);
        assert_eq!(
            in_zmetadata(&slashed),
            [
                ("zarr.key.path", "repaired", "/.zarray".into()),
                ignored("/t/.zarray")
            ]
        );
        assert!(
            store.findings()[0]
                .message()
                .contains("below the root, which is an array"),
            "{}",
            store.findings()[0].message()
        );
    }

    /// A control character in a key ignored below an array is escaped in
    /// `found`, as in every other finding (#2408).
    #[test]
    fn a_key_ignored_below_an_array_is_escaped_in_found() {
        let zarray = zarray().to_string();
        let store = open_with(&[
            (".zgroup", r#"{"zarr_format": 2}"#),
            ("t/.zarray", &zarray),
            ("/t/a\nb/.zarray", &zarray),
        ]);
        assert_eq!(store.findings()[0].found(), Some("/t/a\\nb/.zarray"));
    }

    /// A v3 path is written with its slash, so reading it is no repair.
    #[test]
    fn a_v3_leading_slash_is_no_repair() {
        let array = serde_json::json!({"zarr_format": 3, "node_type": "array",
            "shape": [2], "data_type": "int16",
            "chunk_grid": {"name": "regular", "configuration": {"chunk_shape": [2]}},
            "chunk_key_encoding": {"name": "default"}, "fill_value": 0,
            "codecs": [{"name": "bytes", "configuration": {"endian": "little"}}]});
        let root = serde_json::json!({"zarr_format": 3, "node_type": "group",
            "consolidated_metadata": {"kind": "inline", "must_understand": false,
            "metadata": {"/v": array}}});
        let objects = fieldglass_core::bytes::MemoryObjects::from_iter([(
            "zarr.json",
            root.to_string().into_bytes(),
        )]);
        let store = ZarrStore::open(objects).unwrap();
        assert!(store.findings().is_empty());
        assert_eq!(store.group().arrays_qualified()[0].0, "v");
    }

    /// Only the one leading `/` of a v3 consolidated path is the spec's. A
    /// second is an empty segment, repaired as `a//b` is, and the spec's
    /// `/v` is read before it, wherever they sort (#2467). A path of only
    /// slashes names the root, which no entry gives.
    #[test]
    fn a_second_leading_slash_in_a_v3_path_is_a_repair() {
        let array = serde_json::json!({"zarr_format": 3, "node_type": "array",
            "shape": [2], "data_type": "int16",
            "chunk_grid": {"name": "regular", "configuration": {"chunk_shape": [2]}},
            "chunk_key_encoding": {"name": "default"}, "fill_value": 0,
            "codecs": [{"name": "bytes", "configuration": {"endian": "little"}}]});
        let open = |metadata: serde_json::Value| {
            let root = serde_json::json!({"zarr_format": 3, "node_type": "group",
                "consolidated_metadata": {"kind": "inline", "must_understand": false,
                "metadata": metadata}});
            ZarrStore::open(fieldglass_core::bytes::MemoryObjects::from_iter([(
                "zarr.json",
                root.to_string().into_bytes(),
            )]))
            .unwrap()
        };
        let names = |store: &ZarrStore<fieldglass_core::bytes::MemoryObjects>| -> Vec<String> {
            let arrays = store.group().arrays_qualified();
            arrays.into_iter().map(|(name, _)| name).collect()
        };

        let store = open(serde_json::json!({"//v": array}));
        assert_eq!(names(&store), ["v"]);
        assert_eq!(
            found_in_root(&store),
            [("zarr.key.path", "repaired", "//v".into())]
        );
        let finding = &store.findings()[0];
        assert_eq!(finding.used(), Some("v"));
        assert!(
            finding
                .message()
                .ends_with("a store path has no empty segment"),
            "{}",
            finding.message()
        );
        let region = 0..1;
        let keys = store
            .chunk_keys("v", std::slice::from_ref(&region))
            .unwrap();
        assert_eq!(keys[0].1, "v/c/0");

        let store = open(serde_json::json!({"//v": array, "/v": array}));
        assert_eq!(names(&store), ["v"]);
        assert_eq!(
            found_in_root(&store),
            [("zarr.key.path", "ignored", "//v".into())]
        );

        // `v` is still read before both.
        let store = open(serde_json::json!({"//v": array, "/v": array, "v": array}));
        assert_eq!(
            found_in_root(&store),
            [
                ("zarr.key.path", "ignored", "/v".into()),
                ("zarr.key.path", "ignored", "//v".into()),
            ]
        );

        let store = open(serde_json::json!({"//": array, "///": array}));
        assert!(names(&store).is_empty());
        assert_eq!(
            found_in_root(&store),
            [
                ("zarr.key.path", "ignored", "//".into()),
                ("zarr.key.path", "ignored", "///".into()),
            ]
        );
    }

    /// The root group's note is the global one; another group's, and an
    /// array's, are findings naming the document, as the root's is too.
    #[test]
    fn attributes_that_are_not_an_object_are_findings() {
        let store = open_with(&[
            (
                "zarr.json",
                r#"{"zarr_format": 3, "node_type": "group", "attributes": {}}"#,
            ),
            (
                "g/zarr.json",
                r#"{"zarr_format": 3, "node_type": "group", "attributes": []}"#,
            ),
        ]);
        assert_eq!(store.global_attributes_not_read(), None);
        assert_eq!(
            found(&store),
            [("zarr.attributes.object", "ignored", "g/zarr.json".into())]
        );
        let f = &store.findings()[0];
        assert_eq!(
            (f.found(), f.expected()),
            (Some("a list"), Some("an object"))
        );

        let v2 = open_with(&[
            (".zgroup", r#"{"zarr_format": 2}"#),
            (".zattrs", "7"),
            ("v/.zarray", &zarray().to_string()),
            ("v/.zattrs", "null"),
        ]);
        assert!(v2.global_attributes_not_read().is_some());
        assert!(v2.attributes_not_read("v").is_some());
        assert_eq!(
            found(&v2),
            [
                ("zarr.attributes.object", "ignored", ".zattrs".into()),
                ("zarr.attributes.object", "ignored", "v/.zattrs".into()),
            ]
        );
        // Each `found` is the value bare where there is one, and its kind
        // only where no one value is (#2408).
        assert_eq!(v2.findings()[0].found(), Some("7"));
        assert_eq!(v2.findings()[1].found(), Some("null"));

        let group = |attributes: &str| {
            format!(r#"{{"zarr_format": 3, "node_type": "group", "attributes": {attributes}}}"#)
        };
        let scalars = open_with(&[
            ("zarr.json", group("{}").as_str()),
            ("s/zarr.json", group(r#""units""#).as_str()),
            ("t/zarr.json", group("true").as_str()),
            ("u/zarr.json", group("2.5").as_str()),
            ("v/zarr.json", group(r#"{"a": 1}"#).as_str()),
        ]);
        let shown: Vec<_> = scalars
            .findings()
            .iter()
            .map(|f| {
                (
                    f.object().map(str::to_string),
                    f.found().map(str::to_string),
                )
            })
            .collect();
        assert_eq!(
            shown,
            [
                (Some("s/zarr.json".into()), Some("units".into())),
                (Some("t/zarr.json".into()), Some("true".into())),
                (Some("u/zarr.json".into()), Some("2.5".into())),
            ]
        );
    }

    /// `unread_attribute_names` is `Some` exactly when `attributes_not_read`
    /// is, as the trait promises.
    #[test]
    fn the_unread_names_agree_with_the_note() {
        let objects = fieldglass_core::bytes::MemoryObjects::from_iter([
            (".zgroup", br#"{"zarr_format": 2}"#.to_vec()),
            ("g/.zgroup", br#"{"zarr_format": 2}"#.to_vec()),
            ("g/v/.zarray", zarray().to_string().into_bytes()),
            ("g/v/.zattrs", b"[]".to_vec()),
            ("g/w/.zarray", zarray().to_string().into_bytes()),
        ]);
        let store = ZarrStore::open(objects).unwrap();
        for name in ["g/v", "g/w", "nothing"] {
            assert_eq!(
                store.unread_attribute_names(name).is_some(),
                store.attributes_not_read(name).is_some(),
                "{name}"
            );
        }
        assert!(store.attributes_not_read("g/v").is_some());
        assert_eq!(store.unread_attribute_names("g/v").unwrap().unnamed(), 1);
    }

    /// Copying a block into a region takes exactly the intersection, in the
    /// right places, for a block that straddles the region's corner.
    #[test]
    fn a_block_copies_only_its_intersection_with_the_region() {
        // A 2x3 block at (2, 3), values 0..6, into the region rows 1..3,
        // columns 4..7 of some larger array.
        let block: Vec<Option<f64>> = (0..6).map(|v| Some(f64::from(v))).collect();
        let region = [1..3, 4..7];
        let mut out = vec![None; 6];
        copy_block(&block, &[2, 3], &[2, 3], &region, &mut out);
        // Only row 2 of the array (the block's first row) is in the region,
        // and within it columns 4 and 5 (block columns 1 and 2).
        assert_eq!(out, vec![None, None, None, Some(1.0), Some(2.0), None]);
    }

    /// A rank-0 array is one value, and a region over it has no axes.
    #[test]
    fn a_zero_dimensional_block_is_its_one_value() {
        let mut out = vec![None];
        copy_block(&[Some(7.0)], &[], &[], &[], &mut out);
        assert_eq!(out, vec![Some(7.0)]);
    }

    /// A metadata document that is not JSON is named by its store key in
    /// double quotes, as the other store-key messages are (#1648).
    #[test]
    fn a_document_that_is_not_json_names_its_key_in_double_quotes() {
        let store =
            fieldglass_core::bytes::MemoryObjects::from_iter([("zarr.json", b"not json".to_vec())]);
        let err = ZarrStore::open(&store).unwrap_err();
        assert!(
            err.to_string().contains("\"zarr.json\" is not JSON"),
            "{err}"
        );
    }

    /// A name is quoted as it was typed (#1659): a decomposed name, from a
    /// directory made on an HFS+ volume, is not written with `\u{301}`, and
    /// a name with a zero-width space shows it.
    #[test]
    fn an_array_asked_for_by_a_decomposed_name_is_quoted_as_typed() {
        let objects = fieldglass_core::bytes::MemoryObjects::from_iter([(
            "zarr.json",
            br#"{"zarr_format":3,"node_type":"group"}"#.to_vec(),
        )]);
        let store = ZarrStore::open(&objects).unwrap();
        let err = store.chunk_keys("tempe\u{301}rature", &[]).unwrap_err();
        assert!(
            err.to_string()
                .contains("no array is called \"tempe\u{301}rature\""),
            "{err}"
        );
        let err = store.chunk_keys("a\u{200b}b", &[]).unwrap_err();
        assert!(err.to_string().contains("called \"a\\u{200b}b\""), "{err}");
    }

    /// The cap applies to the product, checked, not to any one extent.
    #[test]
    fn a_region_past_the_cap_is_refused_before_it_is_allocated() {
        assert!(element_count(&[1 << 13, 1 << 13]).is_ok());
        assert!(element_count(&[1 << 14, 1 << 14]).is_err());
        assert!(element_count(&[u64::MAX, 2]).is_err());
        assert_eq!(element_count(&[]).unwrap(), 1);
    }

    /// A v3 walk that meets a renamed directory starts again from the
    /// root's findings, so what it said of the directories before is said
    /// once (#2415).
    #[test]
    fn a_walk_started_again_says_each_finding_once() {
        let store = open_with(&[
            ("zarr.json", r#"{"node_type": "group"}"#),
            ("a/zarr.json", r#"{"node_type": "group"}"#),
            (
                "/b/zarr.json",
                r#"{"zarr_format": 3, "node_type": "group"}"#,
            ),
            ("c/zarr.json", "not json"),
        ]);
        assert_eq!(
            found(&store),
            [
                ("zarr.metadata.zarr-format", "repaired", "zarr.json".into()),
                (
                    "zarr.metadata.zarr-format",
                    "repaired",
                    "a/zarr.json".into()
                ),
                ("zarr.key.path", "repaired", "/b/zarr.json".into()),
            ]
        );
        let names: Vec<&str> = store
            .group()
            .groups
            .iter()
            .map(|g| g.name.as_str())
            .collect();
        assert_eq!(names, ["a", "b"]);
        let left: Vec<(String, LeftOutCause)> = store
            .left_out()
            .into_iter()
            .map(|l| (l.name, l.cause))
            .collect();
        assert_eq!(
            left,
            [(
                "c".to_string(),
                LeftOutCause::unreadable_document("zarr.json")
            )]
        );
    }

    /// [`node_findings`] reads only the two editions. A `.zgroup` that is not
    /// JSON is a finding, as it is to a walk; a `zarr.json` that is not is
    /// its node left out, which is no finding (#2415).
    #[test]
    fn node_findings_reads_two_editions_and_says_what_a_walk_says() {
        let count = |edition, body: &'static str| {
            node_findings("g/", edition, Passed::Read, |key| {
                (key == "g/zarr.json" || key == "g/.zgroup")
                    .then(|| serde_json::from_str(body).map_err(|e| e.to_string()))
            })
            .len()
        };
        assert_eq!((count(3, "{}"), count(2, "{}")), (2, 1));
        assert_eq!((count(3, "not JSON"), count(2, "not JSON")), (0, 1));
        assert_eq!((count(1, "{}"), count(4, "{}")), (0, 0));
    }
}

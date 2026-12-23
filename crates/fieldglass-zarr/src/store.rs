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
//! and then reads them. An absent chunk is the fill value — a sparse array is a
//! normal one — and a chunk at a ragged edge is stored full-size, so only the
//! part inside the region is copied out.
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
//!   default, and 0° is a real longitude (#1305).
//! * **Zarr v3 float `_FillValue`s are base64.** xarray writes the bytes of a
//!   little-endian float, because JSON has no NaN. They are decoded to the
//!   number, or a `-9999` sentinel would never match a stored `-9999`.
//!
//! # What fails, and how far
//!
//! An array whose codec this crate does not decode is listed like any other,
//! and reading it fails. [`ArraySource::undecodable`] names it, with that
//! failure and the codec, from its metadata (#1136). An array whose document does not parse, or that
//! gives a shared dimension a second length, is left out of the tree and named
//! in [`ArraySource::left_out`] — one bad array is not a reason to refuse the
//! store, which is the failure #550 fixed for HDF5.
//!
//! A node whose attributes are not a JSON object is listed without them, and
//! [`ArraySource::attributes_not_read`] and
//! [`ArraySource::global_attributes_not_read`] say so (#1970). A consolidated
//! v2 key that begins with `/` is read without it.

use fieldglass_core::quoted;
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;

use fieldglass_core::FieldglassError;
use fieldglass_core::array::{
    ArrayDescription, ArraySource, Attribute, AttributeValue, Dimension, ElementType, Group,
    LeftOut, LeftOutCause, PhonyDimensions, UnreadAttributeNames,
};
use fieldglass_core::bytes::ObjectSource;
use serde_json::{Map, Value};

use crate::dtype::{DType, ScalarKind};
use crate::metadata::{ArrayMetadata, check_edition, stated_version};

/// The most elements one region read — or one chunk it decodes — will hold.
///
/// An alias of [`fieldglass_core::MAX_FIELD_POINTS`], which is where the number
/// and the reasoning live: an array's shape and chunk shape are numbers out of a
/// document somebody else wrote, so they are allocation instructions an attacker
/// controls, and one field of them is what a reader materializes. The name stays
/// because it is public API. `u64` because the products compared against it are.
///
/// Today's value, which a release may change.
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
/// The walk descends into a directory only when it is not an array, so a
/// well-formed store costs one listing per *group* — a handful. A store whose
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
}

/// What a store holds to decode kerchunk's `grib` codec with.
#[cfg(feature = "codecs")]
type Grib = Option<std::sync::Arc<dyn crate::GribDecode>>;
/// Without `codecs` no chunk is decoded, so there is nothing to hold: the
/// type is always `None`.
#[cfg(not(feature = "codecs"))]
type Grib = Option<std::convert::Infallible>;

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
    /// Why an array's attributes were not read, by the name
    /// [`Group::arrays_qualified`] gives it.
    unread: BTreeMap<String, String>,
    /// The same for the root group, which is what
    /// [`ArraySource::global_attributes_not_read`] is about.
    global: Option<String>,
    /// The same for every other group, by path. Kept, but no host shows it
    /// until #2003's findings channel carries it.
    groups: BTreeMap<String, String>,
    /// Metadata keys the walk repaired or ignored, likewise.
    repairs: Vec<String>,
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
    },
    Array {
        document: Value,
        attributes: Map<String, Value>,
        unread: Option<String>,
        edition: u8,
    },
}

/// What [`open_named`](ZarrStore::open_named) read before building the tree.
struct Walked {
    nodes: BTreeMap<String, Node>,
    repairs: Vec<String>,
}

impl<O: ObjectSource> ZarrStore<O> {
    /// Walk the store `objects` holds, either edition, consolidated or not.
    ///
    /// # Errors
    ///
    /// A root that holds none of `zarr.json`, `.zmetadata`, `.zgroup` or
    /// `.zarray`, a root document that is not JSON, or a failure of the
    /// source. A root group, or a `.zmetadata`, whose `zarr_format` or
    /// `zarr_consolidated_format` is not one this crate reads is refused as
    /// [`FieldglassError::Parse`] when no edition defines it for that
    /// document (a `zarr.json` stating 2 included, as a `.zgroup` stating 3
    /// is) and [`FieldglassError::UnsupportedSection`] when it may be a newer
    /// one. A `zarr.json` that states no `zarr_format` is read as 3, and a
    /// `.zmetadata` that states no `zarr_consolidated_format` as 1.
    /// A malformed *array* is not an error here: it is left out and named in
    /// [`ArraySource::left_out`]. A group below the root whose version is
    /// refused is listed without its attributes.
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
            v2_consolidated_nodes(&consolidated)?
        } else if objects.get(".zgroup")?.is_some() || objects.get(".zarray")?.is_some() {
            v2_listed_nodes(&objects)?
        } else {
            return Err(FieldglassError::WrongLayout(
                "this store holds no zarr.json, .zmetadata, .zgroup or .zarray at its root, \
                 so it is not a Zarr store"
                    .to_string(),
            ));
        };
        let (root, arrays, problems, notes) = build(walked, root_name);
        Ok(Self {
            objects,
            root,
            arrays,
            problems,
            notes,
            undecodable: std::sync::OnceLock::new(),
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

    /// The metadata keys the walk repaired or ignored, each as a sentence
    /// saying which and why (#1970). Empty for nearly every store.
    ///
    /// A consolidated v2 key that begins with `/`, such as `/v/.zarray`, is
    /// read as `v/.zarray`, so the array's name, its entry and its chunk keys
    /// agree, and the repair is listed here. A key that names a document an
    /// earlier key already named, once the `/` is gone, is ignored, and that
    /// is listed here too. Not public: no host shows it until #2003.
    #[allow(dead_code)] // read by the tests, and by #2003's findings channel
    pub(crate) fn metadata_repairs(&self) -> &[String] {
        self.notes.as_ref().map_or(&[], |n| &n.repairs)
    }

    /// Why a group other than the root opened without its attributes.
    #[allow(dead_code)] // likewise
    pub(crate) fn group_attributes_not_read(&self, path: &str) -> Option<&str> {
        self.notes.as_ref()?.groups.get(path).map(String::as_str)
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
    /// An array this store does not read, a region of the wrong rank or past
    /// the array's shape, and a region touching more chunks than one plan may
    /// hold.
    pub fn chunk_keys(
        &self,
        array: &str,
        region: &[Range<u64>],
    ) -> Result<Vec<(Vec<u64>, String)>, FieldglassError> {
        let stored = self.stored(array)?;
        let covering = stored.meta.grid().chunks_covering(region)?;
        let keys = keys_of(stored, &covering)?;
        Ok(covering.into_iter().zip(keys).collect())
    }

    /// The array a read or a plan asks for, or why the store holds no readable
    /// one by that name.
    fn stored(&self, array: &str) -> Result<&StoredArray, FieldglassError> {
        self.arrays.get(array).ok_or_else(|| {
            let why = self
                .problems
                .iter()
                .find(|l| l.name == array)
                .map_or_else(String::new, |l| format!(": {}", l.reason));
            FieldglassError::Parse(format!(
                "this store holds no readable array {array}{why}",
                array = quoted(array)
            ))
        })
    }
}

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

    /// The arrays left out of [`ArraySource::group`], each with why: a
    /// document that does not parse, a type this crate does not read, or a
    /// dimension given two lengths. One shape for every container (#709).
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
    /// [`LeftOutCause::UnreadableMetadata`]; anything else the chain refuses,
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
                            cause: refusal_cause(&refusal, &stored.meta),
                        })
                    })
                    .collect()
            })
            .clone()
    }

    /// Why an array opened without its attributes: its `.zattrs` or its
    /// `zarr.json` `attributes` holds something that is not an object, which
    /// both editions require (#1970). The array is kept, since its data is
    /// still readable, and these are what is missing from its description.
    fn attributes_not_read(&self, array: &str) -> Option<String> {
        self.notes.as_ref()?.unread.get(array).cloned()
    }

    /// The same for the root group. Another group's is kept, but not shown
    /// until #2003.
    fn global_attributes_not_read(&self) -> Option<String> {
        self.notes.as_ref()?.global.clone()
    }

    /// Which attributes were lost is not known, since the document that held
    /// them was not an object, but that some were is: `Some` exactly when
    /// [`attributes_not_read`](Self::attributes_not_read) is, with one
    /// unnamed loss, so a time axis is not dated on what is left of it.
    fn unread_attribute_names(&self, array: &str) -> Option<UnreadAttributeNames> {
        self.notes
            .as_ref()?
            .unread
            .contains_key(array)
            .then(|| UnreadAttributeNames::new(Vec::new(), Vec::new(), 1))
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
        read(&self.objects, self.stored(array)?, region, self.grib())
    }
}

/// Read and parse one JSON document, or `None` when the store does not hold
/// the key.
fn document<O: ObjectSource>(objects: &O, key: &str) -> Result<Option<Value>, FieldglassError> {
    objects
        .get(key)?
        .map(|bytes| {
            serde_json::from_slice(&bytes).map_err(|e| {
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
            let kind = match other {
                Value::Null => "null",
                Value::Bool(_) => "a boolean",
                Value::Number(_) => "a number",
                Value::String(_) => "a string",
                Value::Array(_) => "a list",
                Value::Object(_) => unreachable!("matched above"),
            };
            (
                Map::new(),
                Some(format!(
                    "{what} holds {kind}, not an object, so none of the attributes in it were read"
                )),
            )
        }
    }
}

/// One v3 node's `zarr.json`, as a [`Node`].
fn v3_node(document: Value) -> Node {
    let is_array = document.get("node_type").and_then(Value::as_str) == Some("array");
    if !is_array && let Err(why) = check_edition(&document, 3) {
        return refused_group(&why, "zarr.json");
    }
    let (attributes, unread) = object(
        document.get("attributes"),
        "the `attributes` of its zarr.json",
    );
    if is_array {
        Node::Array {
            document,
            attributes,
            unread,
            edition: 3,
        }
    } else {
        // A group, or a node that says nothing. The latter is not a valid
        // v3 document, but reading it as an empty group lists the arrays
        // under it rather than refusing them for their parent's sake.
        Node::Group { attributes, unread }
    }
}

/// A v3 node's `document`, read as `zarr_format` 3 when it states none
/// (#2291): the key it sits under is `zarr.json`, which only v3 writes, so
/// the edition is not in doubt. The repair is noted in `repairs`, naming
/// `key`, and the node keeps its attributes, and an array its data. A
/// `zarr_format` that is present and wrong is not repaired; it is refused
/// as before. zarr-python 3.3.0 reads such a group without a word.
///
/// `key` is called only for that note, so a store whose documents all state
/// their edition builds no name for it (the perf gate counts allocations).
fn stated_v3(
    mut document: Value,
    key: impl FnOnce() -> String,
    repairs: &mut Vec<String>,
) -> Value {
    if let Value::Object(fields) = &mut document
        && !fields.contains_key("zarr_format")
    {
        fields.insert("zarr_format".to_string(), Value::from(3));
        repairs.push(format!(
            "read {key} as zarr_format 3: it states no `zarr_format`, and a zarr.json is v3's",
            key = key()
        ));
    }
    document
}

/// A group below the root whose `document` (`zarr.json` or `.zgroup`) is
/// refused for the `zarr_format` it states, `why` (#2291). Its attributes
/// are not read, and the group's note says so. An array states its own
/// `zarr_format` and is held to it, so the arrays under the group are read
/// or left out on their own. The root's document is checked before the walk
/// instead, and refuses the open: it is the store's edition.
fn refused_group(why: &FieldglassError, document: &str) -> Node {
    Node::Group {
        attributes: Map::new(),
        unread: Some(format!(
            "its {document} is not read ({why}), so none of its attributes were read"
        )),
    }
}

/// Every node of a v3 store: from the root's `consolidated_metadata` when it
/// has one, and by descending the store when it does not.
fn v3_nodes<O: ObjectSource>(objects: &O, root: Value) -> Result<Walked, FieldglassError> {
    let mut nodes = BTreeMap::new();
    let mut repairs = Vec::new();
    let root = stated_v3(root, || "zarr.json".to_string(), &mut repairs);
    // The root states the store's edition. A root array is held to it as
    // any array is, and left out; a root group that is refused leaves
    // nothing to read (#2291).
    if root.get("node_type").and_then(Value::as_str) != Some("array") {
        check_edition(&root, 3)?;
    }
    let consolidated = root
        .get("consolidated_metadata")
        .and_then(|c| c.get("metadata"))
        .and_then(Value::as_object)
        .cloned();
    nodes.insert(String::new(), v3_node(root));

    if let Some(entries) = consolidated {
        // The v3 core spec writes a node's path with a leading `/`, so `/v` is
        // the spec's own spelling of `v`, and is read as it without a word.
        // Those are held back until the plain ones are in, so that a plain
        // key wins a collision, and nothing is gathered for a store that has
        // none (the perf gate counts it, #743).
        let mut slashed = Vec::new();
        for (path, document) in entries {
            if path.starts_with('/') {
                slashed.push((path, document));
            } else {
                let document = stated_v3(
                    document,
                    || format!("consolidated_metadata entry {}", quoted(&path)),
                    &mut repairs,
                );
                nodes.insert(path, v3_node(document));
            }
        }
        for (path, document) in slashed {
            let Some(path) = unslashed(path, "consolidated_metadata", false, &mut repairs, |p| {
                nodes.contains_key(p)
            }) else {
                continue;
            };
            let document = stated_v3(
                document,
                || format!("consolidated_metadata entry {}", quoted(&path)),
                &mut repairs,
            );
            nodes.insert(path, v3_node(document));
        }
        return Ok(Walked { nodes, repairs });
    }

    // Unconsolidated: descend, rather than listing the store. See `Walk`.
    let mut arrays = BTreeSet::new();
    if matches!(nodes.get(""), Some(Node::Array { .. })) {
        arrays.insert(String::new());
    }
    let mut walk = Walk::new();
    while let Some(dirs) = walk.next_level(objects, &arrays)? {
        let keys: Vec<String> = dirs.iter().map(|dir| format!("{dir}zarr.json")).collect();
        prefetch_keys(objects, &keys)?;
        for (dir, key) in dirs.iter().zip(&keys) {
            let Some(document) = document(objects, key)? else {
                continue;
            };
            let path = dir.trim_end_matches('/').to_string();
            let node = v3_node(stated_v3(document, || key.clone(), &mut repairs));
            if matches!(node, Node::Array { .. }) {
                arrays.insert(path.clone());
            }
            nodes.insert(path, node);
        }
    }
    Ok(Walked { nodes, repairs })
}

/// A metadata key without its leading slashes (#1970).
///
/// Zarr's node paths are relative to the store root, so `/v` and `v` name the
/// same node, and a walk that kept the slash listed the node as `v` while its
/// chunk prefix stayed `/v/`. v3 writes its paths with the slash, so there it
/// is read without one silently; a v2 key has none (zarr-python's
/// `normalize_storage_path` strips it too), and with `note` the repair is
/// noted in `repairs`.
///
/// `None`, with a note in `repairs`, for a key that names no node of its own
/// once the slashes are gone, or one `taken` says an earlier key already
/// gave, which is ignored rather than replacing the earlier one.
fn unslashed(
    key: String,
    from: &str,
    note: bool,
    repairs: &mut Vec<String>,
    taken: impl Fn(&str) -> bool,
) -> Option<String> {
    let bare = key.trim_start_matches('/');
    if bare.is_empty() {
        repairs.push(format!(
            "ignored the {from} key {key}: it names no node of its own",
            key = quoted(&key)
        ));
        return None;
    }
    let bare = bare.to_string();
    if taken(&bare) {
        repairs.push(format!(
            "ignored the {from} key {key}: with its leading `/` removed it names {bare}, \
             which another key already gave",
            key = quoted(&key),
            bare = quoted(&bare)
        ));
        return None;
    }
    if note {
        repairs.push(format!(
            "read the {from} key {key} as {bare}: a store path does not begin with `/`",
            key = quoted(&key),
            bare = quoted(&bare)
        ));
    }
    Some(bare)
}

/// One level of an unconsolidated walk at a time.
///
/// The shape both editions share: start at the root, and descend into a
/// directory only when what was found there is *not* an array. That is what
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
    /// `arrays` holds the paths the levels so far turned out to be arrays,
    /// which is how the walk knows which directories not to descend into.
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
            if arrays.contains(parent.trim_end_matches('/')) {
                continue;
            }
            self.listed += 1;
            if self.listed > MAX_LISTED_DIRECTORIES {
                return Err(FieldglassError::WrongLayout(format!(
                    "this store's hierarchy has more than {MAX_LISTED_DIRECTORIES} \
                     directories that are not arrays, so it is not being walked further"
                )));
            }
            next.extend(
                objects
                    .list_children(&parent)?
                    .into_iter()
                    .filter(|key| key.ends_with('/')),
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

/// A v2 node from the documents its directory holds.
fn v2_node(zarray: Option<Value>, zattrs: Option<&Value>) -> Node {
    let (attributes, unread) = object(zattrs, "its .zattrs");
    match zarray {
        Some(document) => Node::Array {
            document,
            attributes,
            unread,
            edition: 2,
        },
        None => Node::Group { attributes, unread },
    }
}

/// The directory a v2 metadata key sits in, and which document it is.
fn v2_split(key: &str) -> Option<(&str, &str)> {
    let (dir, file) = match key.rsplit_once('/') {
        Some((dir, file)) => (dir, file),
        None => ("", key),
    };
    matches!(file, ".zgroup" | ".zarray" | ".zattrs").then_some((dir, file))
}

/// Which of a directory's three documents a v2 file name is.
fn v2_slot(file: &str) -> usize {
    match file {
        ".zgroup" => 0,
        ".zarray" => 1,
        _ => 2,
    }
}

/// The three documents of each v2 directory, gathered from `(key, document)`
/// pairs.
///
/// A key with a leading `/` is read without it (#1970), which `repairs` notes.
/// Those are held back until the plain keys are in, so a plain key wins a
/// collision, and a store with none gathers nothing extra.
fn v2_gather(
    documents: impl IntoIterator<Item = (String, Value)>,
) -> Result<Walked, FieldglassError> {
    let mut dirs: BTreeMap<String, [Option<Value>; 3]> = BTreeMap::new();
    let mut repairs = Vec::new();
    let mut slashed = Vec::new();
    for (key, value) in documents {
        if key.starts_with('/') {
            slashed.push((key, value));
        } else if let Some((dir, file)) = v2_split(&key) {
            dirs.entry(dir.to_string()).or_default()[v2_slot(file)] = Some(value);
        }
    }
    for (key, value) in slashed {
        let key = unslashed(key, ".zmetadata", true, &mut repairs, |bare| {
            v2_split(bare).is_some_and(|(dir, file)| {
                dirs.get(dir).is_some_and(|d| d[v2_slot(file)].is_some())
            })
        });
        let Some(key) = key else { continue };
        if let Some((dir, file)) = v2_split(&key) {
            dirs.entry(dir.to_string()).or_default()[v2_slot(file)] = Some(value);
        }
    }
    let mut nodes = BTreeMap::new();
    for (dir, [zgroup, zarray, zattrs]) in dirs {
        // A group's `.zgroup` states the edition, as an array's `.zarray`
        // does (#2291). The root's is the store's, and refuses the open.
        let refused = match (&zgroup, &zarray) {
            (Some(zgroup), None) => check_edition(zgroup, 2).err(),
            _ => None,
        };
        let node = match refused {
            Some(why) if dir.is_empty() => return Err(why),
            Some(why) => refused_group(&why, ".zgroup"),
            None => v2_node(zarray, zattrs.as_ref()),
        };
        nodes.insert(dir, node);
    }
    Ok(Walked { nodes, repairs })
}

/// Every node of a consolidated v2 store, out of its `.zmetadata`.
///
/// The document's `zarr_consolidated_format` is held to the one version
/// zarr-python defines, 1, by #1061's rule: 0 is no version, and damaged,
/// and one above 1 may be a newer one, and is not read (#2291). One that is
/// absent is read as 1, with a note in the repairs. zarr 2.18.3 refuses any
/// value but 1, absent included; zarr-python 3.3.0 does not read the field.
fn v2_consolidated_nodes(zmetadata: &Value) -> Result<Walked, FieldglassError> {
    // Absent, it is read as 1, the one version there is, and the repair is
    // noted: the key is `.zmetadata`, so the document's kind is not in doubt.
    let absent = zmetadata.get("zarr_consolidated_format").is_none();
    match stated_version(zmetadata, "zarr_consolidated_format") {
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
    let entries = zmetadata
        .get("metadata")
        .and_then(Value::as_object)
        .ok_or_else(|| {
            FieldglassError::Parse(".zmetadata holds no `metadata` object".to_string())
        })?;
    let mut walked = v2_gather(entries.clone())?;
    if absent {
        walked.repairs.push(
            "read .zmetadata as zarr_consolidated_format 1: it states none, and 1 is the only \
             version"
                .to_string(),
        );
    }
    Ok(walked)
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
    v2_gather(documents)
}

/// The metadata documents of every directory in one level, in one batch.
///
/// `arrays` gains the directories that hold a `.zarray`, so [`Walk`] knows
/// which of them not to descend into; the tree itself is built from
/// `documents` by [`v2_gather`], which is the one place that reads them.
fn read_v2_level<O: ObjectSource>(
    objects: &O,
    dirs: &[String],
    documents: &mut Vec<(String, Value)>,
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
        let mut no_zattrs = None;
        for key in chunk {
            let Some(value) = document(objects, key)? else {
                if key.ends_with(".zattrs") {
                    no_zattrs = Some(key.as_str());
                }
                continue;
            };
            if key.ends_with(".zarray") {
                arrays.insert(dir.trim_end_matches('/').to_string());
            }
            node |= key.ends_with(".zarray") || key.ends_with(".zgroup");
            documents.push((key.clone(), value));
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

/// What one group of the tree holds while it is being built.
#[derive(Debug, Default)]
struct GroupParts {
    attributes: Vec<Attribute>,
    dimensions: Vec<Dimension>,
    arrays: Vec<ArrayDescription>,
}

/// Make sure `path` and every group above it exist, so an array under a group
/// the store states no document for still has a place in the tree.
fn ensure_groups(groups: &mut BTreeMap<String, GroupParts>, path: &str) {
    let mut at = path;
    loop {
        groups.entry(at.to_string()).or_default();
        if at.is_empty() {
            return;
        }
        at = parent(at);
    }
}

/// The tree, the readable arrays, and the arrays left out, from the nodes.
fn build(
    walked: Walked,
    root_name: &str,
) -> (
    Group,
    BTreeMap<String, StoredArray>,
    Vec<LeftOut>,
    Option<Box<Notes>>,
) {
    let Walked { nodes, repairs } = walked;
    let mut notes = Notes {
        repairs,
        ..Notes::default()
    };
    let mut groups: BTreeMap<String, GroupParts> = BTreeMap::new();
    let mut arrays = BTreeMap::new();
    let mut problems = Vec::new();
    // One allocator per group, so an unnamed axis is shared only with arrays
    // beside it — the scope a named dimension has here too.
    let mut phony: BTreeMap<String, PhonyDimensions> = BTreeMap::new();
    ensure_groups(&mut groups, "");

    for (path, node) in &nodes {
        if let Node::Group { attributes, unread } = node {
            if let Some(why) = unread {
                if path.is_empty() {
                    notes.global = Some(why.clone());
                } else {
                    notes.groups.insert(path.clone(), why.clone());
                }
            }
            ensure_groups(&mut groups, path);
            if let Some(parts) = groups.get_mut(path) {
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

    for (path, node) in nodes {
        let Node::Array {
            document,
            attributes,
            unread,
            edition,
        } = node
        else {
            continue;
        };
        let home = parent(&path).to_string();
        // Where its chunks sit, which is the store's root for the root array
        // whatever it is called (#1468).
        // Built to its exact length, so boxing it does not reallocate.
        let prefix = if path.is_empty() {
            Box::default()
        } else {
            let mut prefix = String::with_capacity(path.len() + 1);
            prefix.push_str(&path);
            prefix.push('/');
            prefix.into_boxed_str()
        };
        let path = if path.is_empty() {
            root_key.clone()
        } else {
            path
        };
        ensure_groups(&mut groups, &home);
        let allocator = phony.entry(home.clone()).or_default();
        let (description, meta, presented_fill) =
            match describe(&path, &document, &attributes, edition, allocator) {
                Ok(described) => described,
                Err(why) => {
                    problems.push(LeftOut {
                        cause: cause_of(&why, &document, edition),
                        reason: why.to_string(),
                        name: path,
                    });
                    continue;
                }
            };

        // A dimension is shared by name across the group, so a second array
        // giving it another length is the one left out, not the group.
        let parts = groups.get_mut(&home).expect("ensured above");
        let shape = meta.grid().shape();
        let clash = description
            .dimensions
            .iter()
            .zip(shape)
            .find_map(|(name, length)| {
                parts
                    .dimensions
                    .iter()
                    .find(|d| &d.name == name && d.length != *length)
                    .map(|d| LeftOut {
                        name: path.clone(),
                        reason: format!(
                            "dimension {name} has length {length} here and {} in \
                             another array of this group",
                            d.length,
                            name = quoted(name)
                        ),
                        cause: LeftOutCause::DimensionClash {
                            dimension: name.clone(),
                        },
                    })
            });
        if let Some(left_out) = clash {
            problems.push(left_out);
            continue;
        }
        for (name, length) in description.dimensions.iter().zip(shape) {
            if !parts.dimensions.iter().any(|d| &d.name == name) {
                parts.dimensions.push(Dimension {
                    name: name.clone(),
                    length: *length,
                });
            }
        }
        parts.arrays.push(description);
        if let Some(why) = unread {
            notes.unread.insert(path.clone(), why);
        }
        arrays.insert(
            path,
            StoredArray {
                prefix,
                meta,
                presented_fill,
            },
        );
    }

    let notes = (notes.global.is_some()
        || !notes.groups.is_empty()
        || !notes.unread.is_empty()
        || !notes.repairs.is_empty())
    .then(|| Box::new(notes));
    (assemble("", &mut groups), arrays, problems, notes)
}

/// One group and everything under it, out of the flat map of parts.
fn assemble(path: &str, groups: &mut BTreeMap<String, GroupParts>) -> Group {
    let parts = groups.remove(path).unwrap_or_default();
    let children: Vec<String> = groups
        .keys()
        .filter(|candidate| !candidate.is_empty() && parent(candidate) == path)
        .cloned()
        .collect();
    Group {
        name: leaf(path).to_string(),
        attributes: parts.attributes,
        dimensions: parts.dimensions,
        arrays: parts.arrays,
        groups: children
            .iter()
            .map(|child| assemble(child, groups))
            .collect(),
    }
}

/// One array's description, the metadata a read needs and whether the
/// description presents a `_FillValue` the array does not state, or why none
/// of them can be had.
fn describe(
    path: &str,
    document: &Value,
    attributes: &Map<String, Value>,
    edition: u8,
    phony: &mut PhonyDimensions,
) -> Result<(ArrayDescription, ArrayMetadata, bool), FieldglassError> {
    let meta = ArrayMetadata::from_value(document, edition)?;
    let name = leaf(path).to_string();
    let rank = meta.grid().rank();

    // v3 states the names in the array document; v2 has none, and xarray's
    // convention is an `_ARRAY_DIMENSIONS` attribute. An axis left unnamed —
    // or every axis, when the list is the wrong length — is named the way
    // netCDF-C names an HDF5 dataset's anonymous axes (`phony_dim_N`, shared
    // by extent within the group), so a NetCDF file and a Zarr store of the
    // same shape present the same axes (#704).
    let stated: Vec<Option<String>> = {
        let names = match edition {
            3 => document.get("dimension_names"),
            _ => attributes.get("_ARRAY_DIMENSIONS"),
        }
        .and_then(Value::as_array)
        .filter(|names| names.len() == rank);
        (0..rank)
            .map(|axis| names.and_then(|n| n[axis].as_str()).map(str::to_string))
            .collect()
    };
    let unnamed: Vec<u64> = stated
        .iter()
        .zip(meta.grid().shape())
        .filter(|(name, _)| name.is_none())
        .map(|(_, length)| *length)
        .collect();
    let mut invented = phony.axes_for(&unnamed, &[]).into_iter();
    let dimensions = stated
        .into_iter()
        .map(|name| name.or_else(|| invented.next()).unwrap_or_default())
        .collect();

    let mut attributes = attributes_of(attributes);
    let presented_fill = present_fill_value(&mut attributes, &meta, edition);

    Ok((
        ArrayDescription {
            name,
            element_type: element_type(meta.dtype()),
            dimensions,
            attributes,
            chunk_grid: Some(meta.grid().clone()),
        },
        meta,
        presented_fill,
    ))
}

/// Why [`describe`] refused an array's document, as a code (#1129).
///
/// The metadata reader says which of its rules failed only in prose, so the
/// code is worked out here, and from the rule that refused the document
/// rather than from everything wrong with it. The reader checks in a fixed
/// order, so the element type is what refused it exactly when putting a type
/// it does decode in its place changes the answer. Then the type is named,
/// and text is told apart from the rest. Otherwise the refusal's own kind
/// decides: "not implemented" is something else this crate does not read,
/// and anything else is a document that does not parse.
fn cause_of(error: &FieldglassError, document: &Value, edition: u8) -> LeftOutCause {
    let key = if edition == 3 { "data_type" } else { "dtype" };
    if dtype_refused(error, document, edition, key) {
        return dtype_cause(document, edition, key);
    }
    if matches!(error, FieldglassError::UnsupportedSection(_)) {
        LeftOutCause::Unsupported
    } else {
        LeftOutCause::UnreadableMetadata
    }
}

/// Whether the element type is the rule that refused `document`: the same
/// document with a type this crate decodes in its place is refused
/// differently, or not at all.
fn dtype_refused(error: &FieldglassError, document: &Value, edition: u8, key: &str) -> bool {
    let Value::Object(fields) = document else {
        return false;
    };
    let mut replaced = fields.clone();
    let decoded = if edition == 3 { "float32" } else { "<f4" };
    replaced.insert(key.to_string(), Value::String(decoded.to_string()));
    match ArrayMetadata::from_value(&Value::Object(replaced), edition) {
        Ok(_) => true,
        Err(other) => other.to_string() != error.to_string(),
    }
}

/// The code for an element type that refused its document.
fn dtype_cause(document: &Value, edition: u8, key: &str) -> LeftOutCause {
    let named = |dtype: &str| {
        if is_text(dtype, edition, document) {
            LeftOutCause::Text
        } else {
            LeftOutCause::UnsupportedDtype {
                dtype: dtype.to_string(),
            }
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
                LeftOutCause::UnreadableMetadata
            }
        }
        // A v2 structured dtype is a list of fields, and a v3 type with
        // parameters an object naming itself: both valid, neither a number.
        Some(Value::Array(_)) if edition == 2 => LeftOutCause::UnsupportedDtype {
            dtype: "structured".to_string(),
        },
        Some(Value::Object(spec)) if edition == 3 => named(
            spec.get("name")
                .and_then(Value::as_str)
                .unwrap_or("extension"),
        ),
        _ => LeftOutCause::UnreadableMetadata,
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
/// and no `_FillValue` among its own attributes (#1305).
fn present_fill_value(attributes: &mut Vec<Attribute>, meta: &ArrayMetadata, edition: u8) -> bool {
    let stated = attributes.iter().position(|a| a.name == "_FillValue");
    match (edition, stated) {
        (2, None) => {
            if let Some(fill) = meta.fill_value() {
                attributes.push(Attribute::number("_FillValue", fill));
                return true;
            }
        }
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

/// The attributes CF defines as one string each, which a list of one string
/// stands for (#1630).
const CF_STRINGS: [&str; 2] = ["units", "calendar"];

/// A Zarr attribute object as the model's attributes, numbers kept as numbers.
fn attributes_of(object: &Map<String, Value>) -> Vec<Attribute> {
    object
        .iter()
        .map(|(name, value)| {
            let value = match value {
                Value::String(text) => AttributeValue::Text(text.clone()),
                // CF reads `units` and `calendar` as one string each, and a
                // NetCDF file's one-string list is that string, so a list of
                // one string is read as it (#1630). Only these two: any other
                // attribute keeps its JSON.
                Value::Array(items)
                    if CF_STRINGS.contains(&name.as_str())
                        && matches!(items.as_slice(), [Value::String(_)]) =>
                {
                    AttributeValue::Text(items[0].as_str().unwrap_or_default().to_string())
                }
                Value::Number(n) => match n.as_f64() {
                    Some(v) => AttributeValue::Numbers(vec![v]),
                    None => AttributeValue::Opaque(n.to_string()),
                },
                Value::Array(items) if !items.is_empty() && items.iter().all(Value::is_number) => {
                    AttributeValue::Numbers(items.iter().filter_map(Value::as_f64).collect())
                }
                // A boolean, a list of strings, a nested object: kept as the
                // store's own JSON so a host can still show it.
                other => AttributeValue::Opaque(other.to_string()),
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

/// The code for [`decode_refusal`]'s refusal of `meta`'s array: the codec it
/// names as one this crate does not decode, metadata that does not parse,
/// or anything else unsupported.
fn refusal_cause(refusal: &FieldglassError, meta: &ArrayMetadata) -> LeftOutCause {
    #[cfg(feature = "codecs")]
    if let Some(codec) = crate::codec::refused_codec(refusal, meta.codecs()) {
        return LeftOutCause::UnsupportedCodec { codec };
    }
    // The codec is read, but its chunks are not decoded without a decoder,
    // which to a host is the same thing: this build cannot read `grib`.
    #[cfg(feature = "codecs")]
    if matches!(refusal.kind(), FieldglassError::UnsupportedSection(m) if m == crate::grib::NO_GRIB_DECODER)
    {
        return LeftOutCause::UnsupportedCodec {
            codec: "grib".to_string(),
        };
    }
    #[cfg(not(feature = "codecs"))]
    let _ = meta;
    match refusal.kind() {
        FieldglassError::Parse(_) => LeftOutCause::UnreadableMetadata,
        _ => LeftOutCause::Unsupported,
    }
}

#[cfg(feature = "codecs")]
fn read<O: ObjectSource>(
    objects: &O,
    array: &StoredArray,
    region: &[Range<u64>],
    grib: GribRef<'_>,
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
    let fill = meta.fill_value();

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
        // One the store does not hold is given as absent (a 404).
        if !owed.is_empty() {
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
        if let Some(plan) = &by_range
            && ranged.contains(key)
        {
            sharded::read_ranged(objects, &decoder, plan, index, key, region, &mut out)?;
            continue;
        }
        // Absent is the fill value, which `out` already holds.
        let Some(stored) = objects.get(key)? else {
            continue;
        };
        let block = if let Some(grib) = grib {
            decoder.decode_grib(&stored, grib)?
        } else if decoder.is_sharded() {
            shard_block(&decoder, &stored, chunk_shape, fill)?
        } else {
            decoder
                .decode_raw_values(&stored)?
                .into_iter()
                .map(Some)
                .collect()
        };
        if block.len() != chunk_len {
            return Err(FieldglassError::Parse(format!(
                "chunk {key} decoded to {} elements, not the {chunk_len} its shape holds",
                block.len(),
                key = quoted(key)
            )));
        }
        let origin: Vec<u64> = index.iter().zip(chunk_shape).map(|(i, c)| i * c).collect();
        fieldglass_core::array::copy_block(&block, chunk_shape, &origin, region, &mut out);
    }
    Ok(out)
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
        let values: Vec<Option<f64>> = decoder
            .dtype()
            .read_values(bytes)?
            .into_iter()
            .map(Some)
            .collect();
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

    /// The notes of a v2 slash repair: what was read as what, and the key
    /// that collides, ignored. Nothing for a key spelled as the specs spell it.
    #[test]
    fn a_v2_leading_slash_is_noted_and_a_collision_is_ignored_with_a_reason() {
        let store = ZarrStore::open(consolidated(&["/v/.zarray"])).unwrap();
        let repairs = store.metadata_repairs();
        assert_eq!(repairs.len(), 1, "{repairs:?}");
        assert!(
            repairs[0].contains("\"/v/.zarray\"") && repairs[0].contains("\"v/.zarray\""),
            "{repairs:?}"
        );

        let store = ZarrStore::open(consolidated(&["/v/.zarray", "v/.zarray"])).unwrap();
        let repairs = store.metadata_repairs();
        assert_eq!(repairs.len(), 1, "{repairs:?}");
        assert!(
            repairs[0].contains("ignored") && repairs[0].contains("\"/v/.zarray\""),
            "{repairs:?}"
        );

        let store = ZarrStore::open(consolidated(&["v/.zarray"])).unwrap();
        assert!(store.metadata_repairs().is_empty());
    }

    /// A key that is only slashes names nothing: one reason, not a note that
    /// it was read as the empty name followed by dropping it.
    #[test]
    fn a_key_of_only_slashes_is_ignored_with_one_reason() {
        let store = ZarrStore::open(consolidated(&["v/.zarray", "/"])).unwrap();
        let repairs = store.metadata_repairs();
        assert_eq!(repairs.len(), 1, "{repairs:?}");
        assert!(
            repairs[0].contains("names no node of its own"),
            "{repairs:?}"
        );
    }

    /// A `zarr.json` that states no `zarr_format` is read as 3, and a
    /// `.zmetadata` that states no `zarr_consolidated_format` as 1, each
    /// noted as a repair naming the key (#2291). One that states it is no
    /// repair.
    #[test]
    fn a_missing_version_is_read_and_noted() {
        let with = |documents: &[(&str, &str)]| {
            let store = ZarrStore::open(fieldglass_core::bytes::MemoryObjects::from_iter(
                documents
                    .iter()
                    .map(|(k, v)| ((*k).to_string(), v.as_bytes().to_vec())),
            ))
            .expect("opens");
            store.metadata_repairs().to_vec()
        };
        let walked = with(&[
            ("zarr.json", r#"{"node_type": "group"}"#),
            ("g/zarr.json", r#"{"node_type": "group"}"#),
        ]);
        assert_eq!(
            walked,
            [
                "read zarr.json as zarr_format 3: it states no `zarr_format`, and a zarr.json \
                 is v3's",
                "read g/zarr.json as zarr_format 3: it states no `zarr_format`, and a \
                 zarr.json is v3's",
            ]
        );
        let consolidated = with(&[(
            "zarr.json",
            r#"{"zarr_format": 3, "node_type": "group", "consolidated_metadata":
                {"kind": "inline", "must_understand": false,
                 "metadata": {"g": {"node_type": "group"}}}}"#,
        )]);
        assert_eq!(consolidated.len(), 1, "{consolidated:?}");
        assert!(consolidated[0].contains("entry \"g\""), "{consolidated:?}");
        let zmetadata = with(&[(
            ".zmetadata",
            r#"{"metadata": {".zgroup": {"zarr_format": 2}}}"#,
        )]);
        assert_eq!(
            zmetadata,
            [
                "read .zmetadata as zarr_consolidated_format 1: it states none, and 1 is the \
              only version"
            ]
        );
        assert!(with(&[("zarr.json", r#"{"zarr_format": 3, "node_type": "group"}"#)]).is_empty());
        assert!(
            with(&[(
                ".zmetadata",
                r#"{"zarr_consolidated_format": 1, "metadata": {".zgroup": {"zarr_format": 2}}}"#
            )])
            .is_empty()
        );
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
        assert!(store.metadata_repairs().is_empty());
        assert_eq!(store.group().arrays_qualified()[0].0, "v");
    }

    /// The root group's note is the global one; another group's is kept apart.
    #[test]
    fn a_non_root_groups_note_is_not_the_global_one() {
        let objects = fieldglass_core::bytes::MemoryObjects::from_iter([
            (
                "zarr.json",
                br#"{"zarr_format": 3, "node_type": "group", "attributes": {}}"#.to_vec(),
            ),
            (
                "g/zarr.json",
                br#"{"zarr_format": 3, "node_type": "group", "attributes": []}"#.to_vec(),
            ),
        ]);
        let store = ZarrStore::open(objects).unwrap();
        assert_eq!(store.global_attributes_not_read(), None);
        assert!(store.group_attributes_not_read("g").is_some());
        assert_eq!(store.group_attributes_not_read(""), None);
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
                .contains("no readable array \"tempe\u{301}rature\""),
            "{err}"
        );
        let err = store.chunk_keys("a\u{200b}b", &[]).unwrap_err();
        assert!(err.to_string().contains("array \"a\\u{200b}b\""), "{err}");
    }

    /// The cap applies to the product, checked, not to any one extent.
    #[test]
    fn a_region_past_the_cap_is_refused_before_it_is_allocated() {
        assert!(element_count(&[1 << 13, 1 << 13]).is_ok());
        assert!(element_count(&[1 << 14, 1 << 14]).is_err());
        assert!(element_count(&[u64::MAX, 2]).is_err());
        assert_eq!(element_count(&[]).unwrap(), 1);
    }
}

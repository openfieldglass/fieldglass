//! NetCDF-4 dimension-scale resolution — the semantic layer that turns the raw
//! HDF5 object model into named, shared dimensions and per-variable ordered
//! dimension lists (#174, under #33; decision 0003).
//!
//! NetCDF-4 represents a shared dimension as an HDF5 **dimension scale**: a
//! dataset carrying `CLASS = "DIMENSION_SCALE"`, a `NAME`, and a `_Netcdf4Dimid`.
//! A dimension that also has coordinate values is a *coordinate variable* (its
//! `NAME` is the variable name); a dimension with no coordinate variable is a
//! char placeholder whose `NAME` begins with
//! `"This is a netCDF dimension but not a netCDF variable."`. Every *variable*
//! dataset carries a `DIMENSION_LIST` — a variable-length array of object
//! references, one per axis — that names its dimensions in order.
//!
//! This module reads that convention over the **whole file** — the root group
//! and every nested group, descended depth-first (#219) — and exposes it as
//! [`Hdf5Metadata`], shaped so the napi layer can build the same
//! dimensions / variables / attributes tables the classic backing produces.
//! Objects in nested groups carry a path-qualified name (`/PRODUCT/qa_value`);
//! a `DIMENSION_LIST` reference resolves to the referenced scale wherever it
//! lives in the tree.
//!
//! These things wrong with one dataset are kept to that dataset rather than
//! failing the file:
//!
//! - A damaged dataspace or datatype message: the dataset is skipped and
//!   listed in [`Hdf5Metadata::unsupported`] as
//!   [`LeftOutCause::UnreadableMetadata`] (#2331).
//! - A damaged object header (its signature, version, checksum, message
//!   framing or a continuation), damaged attribute storage, or a data
//!   layout that does not hold the dataset: the object is listed the same
//!   way, by its path (#2403). An object whose header does not read may have
//!   been a group, and nothing in it is listed; so is a nested group whose
//!   links do not read.
//! - A datatype outside the decoded subset: the dataset is skipped and listed
//!   in [`Hdf5Metadata::unsupported`], so a station-record file or a TROPOMI
//!   granule resolves everything but that variable (#550).
//! - A filter pipeline a read cannot undo, such as HDF5's scale-offset
//!   filter: the variable is still listed, and
//!   [`AttributesNotRead::undecodable`] names it with the refusal a read of
//!   it gives (#1855). So is one whose data layout a read does not take,
//!   such as a virtual dataset's, or whose values are stored in external
//!   files (#2444).
//! - Attributes that could not be read: the dataset is still described,
//!   without them, and [`AttributesNotRead`] names what it lacks and why
//!   (#1556, #1604, #1681).
//! - A `DIMENSION_LIST` that cannot be read for certain, such as a reference
//!   two global-heap objects answer to, one in a collection that overlaps
//!   another, a list that is not a vlen of object references, or one whose
//!   own dataspace does not parse (#2323), or one that names a scalar
//!   dataset marked a scale (#2412): the variable is kept on anonymous `phony_dim_N` axes rather
//!   than misread onto the wrong ones, and [`AttributesNotRead`] says its
//!   dimension list is damaged (#1695). A list that names a scale this build
//!   did not read is kept so too, with a note that does not call it damaged
//!   (#2260, #2273), and so is one that names a dataset left out for a
//!   damaged dataspace or datatype, with a note that names that dimension,
//!   and one that names a dimension of fixed length on an axis of another
//!   length, with a note that names both lengths (#2412). A scale left out as a variable for its type, such as a
//!   string coordinate variable, is still read as a dimension (#2273).
//!   A variable left out for its type still counts toward the length of an
//!   unlimited dimension it is on, as netCDF-C counts it (#2491), when
//!   netCDF-C reads a variable of its type and its `DIMENSION_LIST` names
//!   its axes for certain; one whose list does not is not counted, as a
//!   listed variable with such a list lengthens no named dimension.
//!
//! Damage to the superblock, its extension, the shared message table or the
//! root group still fails the file with a clear error, as does a failed read
//! of the source or a listing cap.
//!
//! Reference: HDF5 file format specification version 3; NetCDF User's Guide,
//! "NetCDF-4 File Format"; Unidata, "NetCDF-4 use of dimension scales".

use std::collections::{BTreeMap, HashMap, HashSet};

use super::attribute::{self, Hdf5Attribute, HeapText};
use super::dataset;
use super::dataspace::Dataspace;
use super::datatype::{self, VlenBase};
use super::global_heap;
use super::group::{self, ChildKind};
use super::object_header::{self, read_uint_le};
use super::source::{self, ClaimedRanges};
use super::values;
use super::{Hdf5Probe, root_group_address};
use crate::classic::NcType;
// The netCDF-C naming rule for anonymous axes, in core since #704 so the Zarr
// walker names an unnamed axis the same way.
use fieldglass_core::array::{
    ArrayError, LeftOutCause, PhonyDimensions, UnreadAttributeNames, without_non_coord_prefix,
};
use fieldglass_core::bytes::{ByteSource, checked_usize};
use fieldglass_core::{FieldglassError, FieldglassErrorLocation};

/// The `NAME` prefix netCDF-4 writes on a dimension scale that has **no**
/// coordinate variable. The real attribute appends padding and the dimension
/// length (e.g. `"…not a netCDF variable.         2"`), so match by prefix.
const PURE_DIMENSION_NAME_PREFIX: &str = "This is a netCDF dimension but not a netCDF variable.";

/// NetCDF-4 / HDF5 attributes that are machinery, not user metadata. Hidden from
/// the variable / global attribute tables so the view matches `ncdump -h`.
const HIDDEN_ATTRIBUTES: &[&str] = &[
    "CLASS",
    "NAME",
    "DIMENSION_LIST",
    "REFERENCE_LIST",
    "_Netcdf4Dimid",
    "_Netcdf4Coordinates",
    "_NCProperties",
];

/// One resolved NetCDF-4 dimension.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hdf5Dimension {
    /// The dimension's name, path-qualified when it lives in a nested group.
    pub name: String,
    /// The dimension's length. For an unlimited dimension, the longest extent
    /// of the variables on it, as netCDF-C gives it (#2433). A variable left
    /// out for its type counts when netCDF-C reads a variable of its type
    /// (a part of a user-defined type only as a committed datatype of the
    /// file), and its `DIMENSION_LIST` reads and names dimensions as long as
    /// its axes (#2491).
    pub length: u64,
    /// `true` for the unlimited (`H5S_UNLIMITED`) dimension — the record axis.
    pub is_unlimited: bool,
}

/// One resolved NetCDF-4 variable: a coordinate variable or a plain data
/// variable. Pure dimensions (placeholder scales with no values) are *not*
/// variables and appear only in [`Hdf5Metadata::dimensions`].
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq)]
pub struct Hdf5Variable {
    /// The variable's name, path-qualified when it lives in a nested group.
    /// That is its HDF5 path, but for a dataset whose last segment is
    /// longer than netCDF-C's prefix `_nc4_non_coord_` and starts with it:
    /// netCDF-C stores a variable named like a dimension it is not the
    /// coordinate variable of so, `x(t, x)` as `_nc4_non_coord_x`, and
    /// lists it without the prefix in any HDF5 file, as this does (#2768).
    /// The prefix is kept when the group has another dataset of the
    /// shorter name that is not a pure dimension, or an object of that name
    /// whose header was not read, so no two variables share a name.
    pub name: String,
    /// The variable's element type, mapped onto the classic vocabulary.
    /// [`NcType::Float16`], an HDF5 half, is the one name outside it.
    pub nc_type: NcType,
    /// Ordered dimension names, resolved from `DIMENSION_LIST` (or the scale's
    /// own name for a coordinate variable).
    pub dimensions: Vec<String>,
    /// User attributes, with the NetCDF-4 machinery attributes filtered out.
    pub attributes: Vec<Hdf5Attribute>,
    /// `true` when the variable is also a dimension scale (a coordinate variable).
    pub is_coordinate: bool,
    /// Index into [`crate::NetcdfReader::decode_variable_raw`] — the variable's
    /// position in the whole-file depth-first dataset list, *pure dimensions
    /// included*. This is a different index space from this variable's position in
    /// [`Hdf5Metadata::variables`] (which excludes pure dimensions), so the render
    /// path must use this field, not the `variables` index.
    pub decode_index: usize,
}

/// A dataset the reader could not describe, and why. It would have been a
/// variable: a station-record file or an OMI / TROPOMI granule stores one in an
/// HDF5 compound or variable-length datatype, which is outside the subset
/// this reader maps to an [`NcType`].
///
/// Reported rather than fatal (#550). One such dataset used to fail metadata
/// resolution for the whole file, so a host showed nothing instead of
/// everything but the one variable. A dataset whose dataspace or datatype
/// message is damaged lands here too (#2331), with the cause
/// [`LeftOutCause::UnreadableMetadata`], which tells "corrupt" from "not
/// implemented", and so does an object whose object header, attribute
/// storage or data layout is damaged, or a nested group whose links are
/// (#2403). Such an object may not be known to be a dataset: its reason
/// calls it an object, and says that if it was a group, nothing in it is
/// listed. Damage to the superblock, its extension or the shared message
/// table it locates, or the root group, still fails the file. Damage to one
/// message in the shared message heap leaves out only the datasets that
/// share it.
///
/// [`AttributesNotRead::undecodable`] uses this type too, for a variable
/// that is listed but whose filter pipeline (#1855), data layout or
/// external storage (#2444) a read cannot undo.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnsupportedVariable {
    /// The object's name, path-qualified when it lives in a nested group —
    /// the same spelling a decodable variable would carry. In
    /// [`Hdf5Metadata::unsupported`] it is usually a dataset's, but may be a
    /// nested group's whose links could not be read, or an object's whose
    /// header could not be, so its kind is not known (#2403).
    pub name: String,
    /// Why it was skipped, or, in [`AttributesNotRead::undecodable`], why a
    /// read of it fails, as the decoder phrased it (e.g.
    /// `"unsupported: HDF5 datatype class 6 (compound)"`, or the
    /// `"HDF5 filter id 6 is not supported …"` a scale-offset dataset gives).
    pub reason: String,
    /// Why, as a code a host can word for itself (#1129). In
    /// [`Hdf5Metadata::unsupported`] it is the datatype, when that is what
    /// was declined, [`LeftOutCause::UnreadableMetadata`] for a damaged
    /// dataspace or datatype message (#2331), or a damaged object header,
    /// attribute storage, data layout or group (#2403), and
    /// [`LeftOutCause::Unsupported`] for anything else.
    /// In [`AttributesNotRead::undecodable`] it is
    /// [`LeftOutCause::UnsupportedCodec`], naming the filter the read
    /// refuses (#1136; 0.6.2 gave `Unsupported` there),
    /// [`LeftOutCause::VirtualDataset`] for a virtual dataset,
    /// [`LeftOutCause::ExternalStorage`] for values stored in external
    /// files, and [`LeftOutCause::Unsupported`] for another data layout a
    /// read does not take (#2444). A text dataset is never named there: a
    /// read refuses it as text, which the listing names it as.
    pub cause: LeftOutCause,
    /// The index [`crate::NetcdfReader::decode_variable_raw`] and the other
    /// per-variable calls take for this dataset (#2059): its position in the
    /// whole-file depth-first dataset list, the index space of
    /// [`Hdf5Variable::decode_index`]. A dataset left out of
    /// [`Hdf5Metadata::variables`] keeps its slot there, so this is the one
    /// way to match it to that list or to ask the reader about it. Left out
    /// for its datatype or for damage, it is refused by every call that
    /// decodes one: a decode returns the refusal `reason` gives, as do
    /// [`crate::NetcdfReader::variable_shape`] and the fetch plans.
    /// [`crate::NetcdfReader::variable_storage`] reads no datatype, and
    /// describes it.
    pub decode_index: usize,
}

/// The fully resolved metadata for a NetCDF-4 / HDF5 file — every group,
/// descended depth-first — the HDF5 analog of the classic header, ready for
/// the napi `DatasetMeta`. Objects in nested groups carry a path-qualified name.
///
/// `variables` is sorted by name and **excludes** pure dimensions (placeholder
/// scales with no coordinate values). This is a different index space from
/// [`crate::NetcdfReader::decode_variable_raw`], which indexes *all* datasets
/// across the file, pure dimensions included; each [`Hdf5Variable`] therefore
/// carries its own [`Hdf5Variable::decode_index`], and the render path must use
/// that rather than the variable's position in this list.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq)]
pub struct Hdf5Metadata {
    /// Every dimension in the file, pure dimensions included.
    pub dimensions: Vec<Hdf5Dimension>,
    /// The root group's user attributes.
    pub global_attributes: Vec<Hdf5Attribute>,
    /// Every variable in the file, sorted by name and excluding pure
    /// dimensions — see the type doc for why the index space differs.
    pub variables: Vec<Hdf5Variable>,
    /// The datasets that were skipped because their datatype is outside the
    /// decoded subset, or their dataspace or datatype message is damaged
    /// (#2331), and the objects whose header, attribute storage, data layout
    /// or links are damaged (#2403), in the order they were met. Empty for a file every
    /// dataset of which resolved. A host should surface these: the file's
    /// remaining metadata is complete but for the attributes
    /// [`AttributesNotRead`] names, and this list is the difference between
    /// it and the file.
    pub unsupported: Vec<UnsupportedVariable>,
}

/// The attributes a listing could not read but whose objects it still
/// describes, each named with why (#1604).
///
/// A NetCDF-4 string attribute can be lost to a damaged global-heap entry, to
/// the string text one listing keeps (today 16 MiB), or to the cap on one heap
/// object (#1556, #1569). A release may change either limit. The variable is
/// still listed, without what it lost, as [`UnsupportedVariable`] promises:
/// only a datatype outside the decoded subset, or damage to the dataset's
/// own metadata (#2331, #2403), leaves a variable out (#1681).
/// So are the global attributes that did fit. This is where those losses are
/// named, so a host can say what it
/// shows the file without. A lost `units`, `calendar`, `_FillValue` or
/// `DIMENSION_LIST` changes what is drawn, so a host should show the note
/// beside the variable. A `DIMENSION_LIST` whose references are damaged is
/// named here too, and its variable is kept on anonymous axes (#1695). Its
/// note is the same whatever the damage, and says the variable's axes are
/// unnamed. So is one that names a dimension scale not read for a newer
/// version (#2260) or for another reason that is not damage, such as a
/// listing cap (#2273), with a note that says which and does not call the
/// file damaged. So is one that names a dimension left out for a damaged
/// dataspace or datatype, whose note names that dimension, and one that
/// names a dimension of fixed length on an axis of another length, whose
/// note gives both lengths; neither calls the list damaged (#2412).
///
/// The text is for the file's reader: a damaged entry reads "the file's
/// record of the text is damaged", without the parse error that says where
/// in the bytes. A cap names its limit.
///
/// The variables a read cannot decode for their filter pipeline, data layout
/// or external storage, though they are listed, are named here too, in
/// [`Self::undecodable`] (#1855, #2444).
///
/// Beside [`Hdf5Metadata`] and [`crate::DatasetView`] rather than a field of
/// each, because both are exhaustive structs a caller can build, and a new
/// field would break that caller in a patch release. Both describe the same
/// names, so one of these answers for either.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct AttributesNotRead {
    /// Which global attributes were not read, and why. A boxed `str`, with
    /// [`Self::undecodable`] boxed too, so this is the size it was before
    /// that field (#1855): it sits in every [`crate::NetcdfArrays`], and
    /// docs/performance.md counts the bytes of each open and the wasm pages
    /// of each read exactly.
    pub(crate) global: Option<Box<str>>,
    /// Each variable listed without some of its attributes: which, and why.
    pub(crate) variables: BTreeMap<String, String>,
    /// The same variables, under the same names, with what each lost by
    /// name (#1687). Filled with `variables`, one entry each, by
    /// [`Self::insert`].
    pub(crate) names: BTreeMap<String, UnreadAttributeNames>,
    /// The rarer facts, boxed together and `None` when there are none, as
    /// for nearly every file, for the size `global` says: the listed
    /// variables a read cannot decode for their filter pipeline (#1855), and
    /// the global attributes by name (#2059).
    pub(crate) extra: Option<Box<NotReadExtra>>,
}

/// What [`AttributesNotRead`] holds behind one pointer: see its `extra`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct NotReadExtra {
    /// The listed variables a read cannot decode for their filter pipeline
    /// (#1855), data layout or external storage (#2444), in name order. See
    /// [`AttributesNotRead::undecodable`].
    pub(crate) undecodable: Vec<UnsupportedVariable>,
    /// The global attributes not read, by name, set exactly when
    /// [`AttributesNotRead::global`] is (#2059).
    pub(crate) global_names: Option<UnreadAttributeNames>,
}

// The size it was before `undecodable` (now in `extra`), on every target:
// see `global`.
const _: () = assert!(
    size_of::<AttributesNotRead>()
        == size_of::<Option<String>>() + 2 * size_of::<BTreeMap<String, String>>()
);

impl AttributesNotRead {
    /// None lost but the global attributes `global` names, when it is set,
    /// with the note and the names together, so [`Self::global`] and
    /// [`Self::global_names`] answer for the same attributes.
    pub(crate) fn new(global: Option<(String, UnreadAttributeNames)>) -> Self {
        let Some((note, names)) = global else {
            return Self::default();
        };
        Self {
            global: Some(note.into_boxed_str()),
            extra: Some(Box::new(NotReadExtra {
                global_names: Some(names),
                ..NotReadExtra::default()
            })),
            ..Self::default()
        }
    }

    /// Record the listed variables a read cannot decode, in name order.
    fn set_undecodable(&mut self, undecodable: Vec<UnsupportedVariable>) {
        if undecodable.is_empty() {
            return;
        }
        self.extra.get_or_insert_default().undecodable = undecodable;
    }

    /// Record that `variable` was listed without some of its attributes: the
    /// note and the names together, so [`Self::variable`] and
    /// [`Self::variable_names`] answer for the same variables.
    pub(crate) fn insert(&mut self, variable: String, note: String, names: UnreadAttributeNames) {
        self.variables.insert(variable.clone(), note);
        self.names.insert(variable, names);
    }

    /// Which global attributes were not read, and why, or `None` when every
    /// one was. The file opens with the rest.
    pub fn global(&self) -> Option<&str> {
        self.global.as_deref()
    }

    /// Which global attributes were not read, by name (#2059): those left
    /// out, those kept only as their first element
    /// ([`UnreadAttributeNames::read_in_part`]), and a count of those whose
    /// names were not read. What a caller decides from, rather than reading
    /// the note. `Some` exactly when [`Self::global`] gives a note, which
    /// says why.
    pub fn global_names(&self) -> Option<&UnreadAttributeNames> {
        self.extra.as_ref()?.global_names.as_ref()
    }

    /// Why some of `variable`'s attributes are missing, by the name the view
    /// gives it (`/PRODUCT/x` for a nested one), or `None` when it lost none.
    pub fn variable(&self, variable: &str) -> Option<&str> {
        self.variables.get(variable).map(String::as_str)
    }

    /// Each variable listed without some of its attributes, in name order,
    /// with which attributes and why: the note [`Self::variable`] gives,
    /// which names a limited number under each reason (today eight, which a
    /// release may change).
    pub fn variables(&self) -> impl Iterator<Item = (&str, &str)> {
        self.variables
            .iter()
            .map(|(name, note)| (name.as_str(), note.as_str()))
    }

    /// Which of `variable`'s attributes are missing, by name, by the name
    /// the view gives it (#1687): every attribute, those kept only as their
    /// first element, and a count of those whose names were not read. A
    /// damaged `DIMENSION_LIST` is named here too. What a caller decides
    /// from, rather than reading the note. `Some` for exactly the variables
    /// [`Self::variable`] gives a note for.
    pub fn variable_names(&self, variable: &str) -> Option<&UnreadAttributeNames> {
        self.names.get(variable)
    }

    /// Each variable listed without some of its attributes, in name order,
    /// with what [`Self::variable_names`] gives for it (#1687). The same
    /// variables as [`Self::variables`].
    pub fn names(&self) -> impl Iterator<Item = (&str, &UnreadAttributeNames)> {
        self.names.iter().map(|(name, lost)| (name.as_str(), lost))
    }

    /// The variables the listing holds that a read refuses, in name order,
    /// each by the name the view gives it and with the error a read of it
    /// returns as `reason`, and its code as `cause`. One whose filter
    /// pipeline a read cannot undo (#1855) has
    /// [`LeftOutCause::UnsupportedCodec`] naming the filter (#1136): a
    /// filter this build does not decode, such as HDF5's n-bit or
    /// scale-offset, or an szip whose parameters it does not take. A virtual
    /// dataset has [`LeftOutCause::VirtualDataset`], one whose values are
    /// stored in external files [`LeftOutCause::ExternalStorage`], and one
    /// whose data layout message is of a version this build does not read
    /// [`LeftOutCause::Unsupported`] (#2444). A text dataset is not named,
    /// since a read refuses it as text first. Each is still in
    /// [`Hdf5Metadata::variables`] and the view, so every index is as it
    /// was; a host should not offer to draw one, and should show it in its
    /// place, saying why it can't be read.
    ///
    /// Found from each dataset's header and, for a filter it may refuse, the
    /// first block of its chunk index, without reading a chunk. A filtered
    /// variable nothing has been written to, or whose chunks in that block
    /// all skipped the filter, reads, and is not named for its filter. Here rather than in
    /// [`Hdf5Metadata`] for the reason this type is. Not counted by
    /// [`Self::is_empty`], which is about attributes.
    pub fn undecodable(&self) -> &[UnsupportedVariable] {
        self.extra
            .as_deref()
            .map_or(&[], |extra| &extra.undecodable)
    }

    /// Whether every attribute of everything described was read.
    pub fn is_empty(&self) -> bool {
        self.global.is_none() && self.variables.is_empty() && self.names.is_empty()
    }
}

/// A dimension scale, keyed in the table by its object-header address so a
/// `DIMENSION_LIST` reference can resolve back to its name.
#[derive(Clone)]
struct DimScale {
    name: String,
    /// Its link's [`GroupChild::order`](group::GroupChild::order), where
    /// netCDF-C reads it among its group's links (#2752).
    order: u32,
    length: u64,
    is_unlimited: bool,
    /// `_Netcdf4Dimid`, if present; else `None` (assigned by discovery order).
    dimid: Option<i64>,
    /// `false` for the pure-dimension placeholder (no coordinate variable).
    has_coordinate_values: bool,
}

/// Per-dataset facts gathered in one header walk, reused across both passes.
#[derive(Clone)]
struct DatasetInfo {
    address: u64,
    name: String,
    /// Its link's [`GroupChild::order`](group::GroupChild::order), where
    /// netCDF-C visits it among its group's links (#2752).
    order: u32,
    nc_type: NcType,
    /// The dataspace extents, one per axis. Kept whole rather than reduced to a
    /// rank because a dataset with no dimension scales has nowhere else to get
    /// its axis lengths from ([`PhonyDimensions`]).
    extents: Vec<u64>,
    /// Which of those axes the writer declared `H5S_UNLIMITED`, per axis.
    unlimited_axes: Vec<bool>,
    attributes: Vec<Hdf5Attribute>,
    scale: Option<DimScale>,
    /// The raw `DIMENSION_LIST`, read with the other attributes, for a dataset
    /// that is not itself a scale.
    dimension_list: Option<attribute::RawAttribute>,
}

#[cfg(test)]
/// Resolve the root group's dimensions, variables, and global attributes.
///
/// A dataset whose datatype is outside the decoded subset (compound, enum,
/// variable-length, opaque, array) is **skipped and recorded** in
/// [`Hdf5Metadata::unsupported`] rather than failing the file (#550) — and it
/// keeps its slot in the dataset list, because
/// [`crate::NetcdfReader::decode_variable_raw`] indexes that same list and
/// closing the gap would silently renumber every variable after it. A
/// dataset some of whose attributes were not read (string text past the
/// listing's budget (#1556), a damaged global-heap reference to it, or one
/// attribute message past the cap on one heap object (#1569)) is described
/// without them and still listed (#1681). The global attributes are read
/// before any dataset, and the file opens with the ones that fit. A variable
/// whose `DIMENSION_LIST` references cannot be read for certain is kept on
/// anonymous `phony_dim_N` axes, numbered after every other variable's
/// (#1695). [`resolve_with_unread`] names what all of those lost (#1604);
/// this drops that report. A dataset whose dataspace or datatype message
/// does not parse is skipped and recorded as well, with the cause
/// [`LeftOutCause::UnreadableMetadata`] (#2331), and so is an object whose
/// header, attribute storage or data layout does not, or a nested group
/// whose links do not (#2403). Any other failure still propagates.
pub(crate) fn resolve<S: ByteSource + ?Sized>(
    source: &S,
    probe: &Hdf5Probe,
) -> Result<Hdf5Metadata, FieldglassError> {
    resolve_with_unread(source, probe).map(|(meta, _)| meta)
}

/// [`resolve`], with the attributes it could not read on the objects it
/// describes: the global attributes that did not fit or were damaged, and
/// each variable's lost attributes (#1604, #1681). The same walk, so
/// asking costs nothing more.
pub(crate) fn resolve_with_unread<S: ByteSource + ?Sized>(
    source: &S,
    probe: &Hdf5Probe,
) -> Result<(Hdf5Metadata, AttributesNotRead), FieldglassError> {
    let mut unsupported = Vec::new();
    // The file ranges the listing has read: every object's dense attribute
    // storage is claimed in it, so objects sharing one store are refused
    // rather than each reading all of it (#921).
    let mut file = ClaimedRanges::default();
    // Every object's string attributes are read through one reader, so a
    // collection they share is scanned once and their text is held to one
    // budget (#1549).
    let mut text = HeapText::new(source, probe);
    // An object reached by two hard links is one object, described once and
    // listed under each name. Described again, its attribute storage would
    // be claimed twice.
    let mut seen: HashMap<u64, Result<usize, String>> = HashMap::new();
    // The code beside each declined object's reason (#1129). A map of its own
    // rather than a wider `seen` entry, so a file that declines nothing pays
    // nothing for it: `seen` is sized for every object, and this stays empty.
    let mut declined: HashMap<u64, LeftOutCause> = HashMap::new();
    // What each object whose attributes a listing cap or damage left unread
    // lost, and why (#1556, #1569, #1604), a map of its own for the reason
    // `declined` is. The object is still described (#1681): only a declined
    // datatype leaves one out, as `UnsupportedVariable` promises.
    let mut kept_without: HashMap<u64, (String, UnreadAttributeNames)> = HashMap::new();
    // Each variable whose filter pipeline (#1855), data layout or external
    // storage (#2444) a read cannot undo, and the read's refusal. It is
    // still described and still listed as a variable, as in 0.6.1, so its
    // slot, a coordinate variable's dimension
    // and every `phony_dim_N` number are as they were. Pass 3 names it in
    // `AttributesNotRead::undecodable`, the side report a new fact can join
    // without breaking a caller that builds `Hdf5Metadata`. A map of its
    // own, empty for a file that has none, as `declined` is.
    // With the refusal, its code: the filter it names (#1136), a virtual
    // dataset, external storage, or `Unsupported` (#2444).
    let mut read_refused: HashMap<u64, (String, LeftOutCause)> = HashMap::new();
    let mut datasets: Vec<Option<DatasetInfo>> = Vec::new();
    // The dimension scales, by address, and the datasets that may be scales
    // whose `CLASS` was not read for its version (#2260).
    let mut scales = Scales::default();
    // The dimension scales left out as variables for their type, such as a
    // string coordinate variable (#2273), each with its slot and address, in
    // slot order. Its dimension is still the file's, under the name of the
    // first link it is reached by. Empty, and unallocated, for a file that
    // has none.
    let mut declined_scales: Vec<(usize, u64, DimScale)> = Vec::new();
    // What names the dimensions of each dataset left out for its type,
    // which netCDF-C counts toward an unlimited dimension's length (#2491).
    // Empty, and unallocated, for a file that has none.
    let mut left_out_axes: Vec<LeftOutAxes> = Vec::new();
    let children = group::all_children(source, probe)?;
    // The shared message table, which a damaged one fails the file for,
    // before any object reads through it (#2331).
    super::shared::read_table_up_front(source, probe, file.shared())?;
    // The global attributes first, so they are charged to the text budget
    // before any variable is. One the budget leaves out is dropped, named in
    // the report beside the metadata (#1604), and the file opens with the
    // rest, as a variable past the budget is listed without what did not
    // fit, named in the same report (#1681). Read last, a file
    // whose variables had used the budget up would lose even a short
    // `Conventions`.
    let root = root_group_address(source, probe)?;
    let globals = attribute::message_bodies_in(source, root, probe, &mut file)?.parse(&mut text)?;
    let global_attributes = visible_attributes(&globals.attributes);
    let global_unread = globals
        .unread
        .as_ref()
        .map(|unread| (unread.brief_reason(), unread.names()));
    // Freed before the variables are walked, as the temporary it was before
    // #1604: held through the walk, the parsed listing raised the peak heap of
    // opening a NetCDF-4 file by its size (docs/performance.md).
    drop(globals);
    for child in children.dataset_slots() {
        // The slot the push of `datasets` below fills, which a dataset left
        // out keeps.
        let decode_index = datasets.len();
        // An object whose header could not be read is left out by its path,
        // as an object of unknown kind, and the rest of the file is read, as
        // libhdf5 opens every other object (#2403). It is no dimension
        // scale that is read, so a `DIMENSION_LIST` that names it is intact
        // and names a dimension left out, or one in a newer version.
        if child.kind == ChildKind::Unreadable {
            if let Some(unreadable) = children.unreadable(child.object_header_address) {
                let address = child.object_header_address;
                let cause = match unreadable.why() {
                    group::Why::Damaged(_) => {
                        scales
                            .left_out
                            .entry(address)
                            .or_insert_with(|| child.name.clone());
                        LeftOutCause::UnreadableMetadata
                    }
                    group::Why::Newer(_) => {
                        scales.unread_for_version.insert(address);
                        LeftOutCause::Unsupported
                    }
                    // Past what this reader holds: neither damage nor a
                    // newer version, so a list naming it is not read for a
                    // scale this build did not read.
                    group::Why::TooLarge { .. } => {
                        scales.not_read.insert(address);
                        LeftOutCause::Unsupported
                    }
                };
                unsupported.push(UnsupportedVariable {
                    name: child.name.clone(),
                    reason: unreadable_reason(unreadable),
                    cause,
                    decode_index,
                });
            }
            datasets.push(None);
            continue;
        }
        // An error that fails the file on this dataset's header names the
        // dataset, by its path, so the reader learns which one (#2340).
        let named = |e: FieldglassError| e.at(FieldglassErrorLocation::variable(&child.name));
        let described = match seen.get(&child.object_header_address) {
            Some(Ok(first)) => datasets[*first]
                .clone()
                .map(|info| info.renamed(&child.name)),
            Some(Err(reason)) => {
                unsupported.push(UnsupportedVariable {
                    name: child.name.clone(),
                    reason: reason.clone(),
                    cause: declined
                        .get(&child.object_header_address)
                        .cloned()
                        .unwrap_or(LeftOutCause::Unsupported),
                    decode_index,
                });
                None
            }
            None => match describe(source, probe, child.clone(), (&mut file, &mut text)) {
                // Damage to its dataspace or datatype leaves the one dataset
                // out, named, with the reason, and the rest of the file is
                // read, as libhdf5 opens every other object (#2331). It is
                // no dimension scale, and a `DIMENSION_LIST` that names it is
                // not read. The list itself is intact, so the note on its
                // variable names this dataset as left out rather than
                // calling the list damaged (#2412).
                //
                // Attribute storage past one of this reader's limits leaves
                // it out as one this build does not read (#2489), whose
                // reason says the file may be fine or damaged, and a list
                // naming it names a dimension not read.
                Ok(Err(e)) => {
                    let (reason, cause) = if matches!(e, FieldglassError::Parse(_)) {
                        scales
                            .left_out
                            .insert(child.object_header_address, child.name.clone());
                        (e.to_string(), LeftOutCause::UnreadableMetadata)
                    } else {
                        // Only attribute storage gives `describe` an error
                        // that is not damage.
                        scales.not_read.insert(child.object_header_address);
                        let reason = format!(
                            "the dataset's attribute storage is past a limit of this reader: {e}"
                        );
                        (reason, LeftOutCause::Unsupported)
                    };
                    seen.insert(child.object_header_address, Err(reason.clone()));
                    declined.insert(child.object_header_address, cause.clone());
                    unsupported.push(UnsupportedVariable {
                        name: child.name.clone(),
                        reason,
                        cause,
                        decode_index,
                    });
                    None
                }
                Ok(Ok((info, cut, refused))) => {
                    seen.insert(child.object_header_address, Ok(decode_index));
                    // A `CLASS` left out for a version this build does not
                    // read may make the dataset a dimension scale (#2260).
                    // Left out for a listing cap, or a shared message of a
                    // kind not read, it may make the dataset a scale too
                    // (#2273).
                    if info.scale.is_none() {
                        match unread_class(&info.attributes, cut.as_ref()) {
                            Declined::Newer => {
                                scales.unread_for_version.insert(info.address);
                            }
                            Declined::NotRead => {
                                scales.not_read.insert(info.address);
                            }
                            Declined::NotAScale | Declined::Scale(_) => {}
                        }
                    }
                    // A layout, external storage or pipeline a read cannot
                    // undo names the variable undecodable, with the read's
                    // own refusal, and leaves it listed (#1855, #2444).
                    if let Some(refused) = refused {
                        read_refused.insert(info.address, refused);
                    }
                    // The note is for the file's reader, so it takes the
                    // brief reason (#1604).
                    if let Some(cut) = cut {
                        kept_without.insert(
                            child.object_header_address,
                            (cut.brief_reason(), cut.names()),
                        );
                    }
                    Some(info)
                }
                Err(e @ FieldglassError::UnsupportedSection(_)) => {
                    let reason = e.to_string();
                    let cause =
                        dataset::unsupported_cause(source, child.object_header_address, probe, &e)
                            .map_err(named)?
                            .unwrap_or(LeftOutCause::Unsupported);
                    seen.insert(child.object_header_address, Err(reason.clone()));
                    // Left out for a version above the newest, it may be a
                    // dimension scale, which a reference to it then cannot
                    // be called damaged for (#2260). Left out for anything
                    // else, such as its type, it may be a scale all the same,
                    // and its `CLASS` says (#2273).
                    if super::is_newer_version(&e) {
                        scales
                            .unread_for_version
                            .insert(child.object_header_address);
                    } else {
                        let (declined, axes) =
                            declined_scale(source, probe, child, (&mut file, &mut text))
                                .map_err(named)?;
                        left_out_axes.extend(axes);
                        match declined {
                            Declined::Scale(scale) => declined_scales.push((
                                decode_index,
                                child.object_header_address,
                                scale,
                            )),
                            Declined::Newer => {
                                scales
                                    .unread_for_version
                                    .insert(child.object_header_address);
                            }
                            Declined::NotRead => {
                                scales.not_read.insert(child.object_header_address);
                            }
                            Declined::NotAScale => {}
                        }
                    }
                    declined.insert(child.object_header_address, cause.clone());
                    unsupported.push(UnsupportedVariable {
                        name: child.name.clone(),
                        reason,
                        cause,
                        decode_index,
                    });
                    None
                }
                Err(other) => return Err(named(other)),
            },
        };
        datasets.push(described);
    }
    // The string attributes are all read. Their global-heap memo goes now, not
    // at return: a collection that both a string attribute and a
    // `DIMENSION_LIST` name would otherwise be held twice while the lists
    // resolve below (1.91 GB against 1.09 GB on 256 such 1 MB collections).
    drop(text);

    // Pass 1: a table from each scale's object-header address to its name, plus
    // the ordered dimension list. The anonymous axes are set up from the same
    // scales when a dataset first asks for one (#2752).
    for (address, scale) in scales_in_order(&datasets, &declined_scales) {
        scales.names.insert(address, scale);
    }
    let mut anonymous = Anonymous::new(&datasets, &declined_scales, &children);
    // Pass 2: resolve every dataset's ordered dimension names, in the order
    // netCDF-C's `rec_match_dimscales` visits them rather than the
    // depth-first order `datasets` arrives in: each group's child groups
    // first, each in full, then its own datasets, each group's links in
    // creation order where the group tracks it and in name order otherwise
    // (#2752). Only the anonymous fallback cares, but it cares exactly:
    // netCDF-C numbers the dimensions it invents in that order, and matching
    // it is what keeps `ncdump -h` and Fieldglass calling the same axis
    // `phony_dim_0`. Results are stored back against each dataset's own
    // position, so the decode order below is untouched.
    let mut by_name: Vec<(usize, &DatasetInfo)> = datasets
        .iter()
        .enumerate()
        .filter_map(|(index, d)| d.as_ref().map(|d| (index, d)))
        .collect();
    by_name.sort_by(|(_, a), (_, b)| {
        netcdf_c_order(a.visited(), b.visited(), Visit::GroupsFirst, &children)
    });
    let mut dimension_names: Vec<Vec<String>> = vec![Vec::new(); datasets.len()];
    // One scan of each global-heap collection, however many variables refer
    // into it (#921).
    let mut collections = global_heap::Collections::per_collection();
    // A variable whose `DIMENSION_LIST` is damaged is kept on anonymous axes
    // (#1695), and the note beside it says so. Its axes are numbered after
    // every other variable's. 0.6.0 read such a list onto named axes, so it
    // took no phony numbers there, and numbering it last leaves every other
    // variable's `phony_dim_N` as a read of the list would leave it. Its
    // axes join no dimension scale. A variable whose list was lost to a
    // listing cap is not deferred: 0.6.0 skipped that attribute too (#997)
    // and numbered the variable in turn, as #1688 keeps it, and the reader
    // cannot tell a lost list from none, so it is read as netCDF-C reads a
    // variable with no list (#2752).
    let mut later: Vec<(usize, &DatasetInfo)> = Vec::new();
    let mut damaged_lists: HashMap<u64, ListFault> = HashMap::new();
    for &(index, d) in &by_name {
        match resolve_variable_dimensions(
            source,
            probe,
            d,
            &scales,
            (&mut anonymous, &mut collections),
        )? {
            Ok(names) => dimension_names[index] = names,
            Err(fault) => {
                // A version or a structure a newer edition may define is not
                // damage, and the note does not call it so.
                let fault = match fault {
                    FieldglassError::UnsupportedSection(m) if m == UNREAD_SCALE => {
                        ListFault::NotRead
                    }
                    FieldglassError::UnsupportedSection(m) if m.starts_with(LEFT_OUT_SCALE) => {
                        ListFault::LeftOut(m[LEFT_OUT_SCALE.len()..].to_string())
                    }
                    FieldglassError::UnsupportedSection(m) if m.starts_with(LENGTH_MISMATCH) => {
                        ListFault::Length(m[LENGTH_MISMATCH.len()..].to_string())
                    }
                    FieldglassError::UnsupportedSection(_) => ListFault::Newer,
                    _ => ListFault::Damaged,
                };
                damaged_lists.insert(d.address, fault);
                later.push((index, d));
            }
        }
    }
    // Overlapping collections make both untrustworthy, but the overlap is
    // found only when the second is opened, after variables earlier in name
    // order took their names from the first. Those fall back too. Found by
    // a second walk rather than a list kept during the first, so a file
    // with no overlap allocates nothing for it (docs/performance.md).
    if collections.any_refused() {
        let o = probe.offset_size as usize;
        let deferred: HashSet<usize> = later.iter().map(|&(index, _)| index).collect();
        for &(index, d) in &by_name {
            let Some(raw) = d.dimension_list.as_ref().filter(|_| d.scale.is_none()) else {
                continue;
            };
            if deferred.contains(&index) {
                continue;
            }
            if list_collections(raw, o).any(|at| collections.is_refused(at)) {
                damaged_lists.insert(d.address, ListFault::Damaged);
                later.push((index, d));
            }
        }
        later.sort_by(|(_, a), (_, b)| {
            netcdf_c_order(a.visited(), b.visited(), Visit::GroupsFirst, &children)
        });
    }
    // Freed where the first walk used to consume it, so the peak heap of an
    // open is as before.
    drop(by_name);
    for (index, d) in later {
        dimension_names[index] = anonymous.get().axes(d, &d.extents, &d.unlimited_axes);
    }

    // Only an unlimited dimension reads it, so a file with none builds none,
    // and reads no list of a dataset left out. A file with no such list
    // allocates nothing for them either (docs/performance.md).
    let unlimited = scales_in_order(&datasets, &declined_scales).any(|(_, s)| s.is_unlimited);
    let left_out = if unlimited && !left_out_axes.is_empty() {
        left_out_axes_named(
            source,
            probe,
            &left_out_axes,
            (&scales, &children),
            file.shared(),
        )?
    } else {
        Vec::new()
    };
    drop(left_out_axes);
    let longest = if unlimited {
        let described = datasets
            .iter()
            .zip(&dimension_names)
            .filter_map(|(d, axes)| {
                d.as_ref()
                    .filter(|d| d.is_variable())
                    .map(|d| (d.extents.as_slice(), axes.as_slice()))
            });
        let left_out = left_out
            .iter()
            .map(|(extents, axes)| (extents.as_slice(), axes.as_slice()));
        longest_on_each_dimension(described.chain(left_out))
    } else {
        HashMap::new()
    };
    let dimensions = build_dimensions(
        scales_in_order(&datasets, &declined_scales),
        &longest,
        anonymous.dimensions(),
    );
    drop(anonymous);

    // Pass 3: classify each dataset. `datasets` is
    // in the same whole-file depth-first order `decode_variable_raw` indexes
    // (`hdf5_dataset_address` walks the same `Children::dataset_slots`), so
    // the enumerate position is the variable's decode index — recorded now because
    // it survives the by-name sort below, where the vector position no longer does.
    //
    // Each is listed by the name netCDF-C gives it, which for a variable
    // named like a dimension it is not the coordinate variable of is not
    // its HDF5 name (#2768), and so is a dataset left out.
    let listed = listed_names(source, probe, &children)?;
    for left_out in &mut unsupported {
        if let Some(name) = listed.get(&left_out.decode_index) {
            left_out.name.clone_from(name);
        }
    }
    let mut variables = Vec::new();
    let mut not_read = AttributesNotRead::new(global_unread);
    let mut undecodable = Vec::new();
    for (decode_index, d) in datasets.iter().enumerate() {
        // A skipped dataset holds its slot so the indices after it don't move.
        let Some(d) = d else { continue };
        // The pure-dimension placeholder is a dimension, not a variable. None
        // of its attributes are shown, so a cut there loses nothing and is
        // not named.
        if !d.is_variable() {
            continue;
        }
        let name = listed.get(&decode_index).unwrap_or(&d.name);
        // Named under each name it is listed by, one hard link or several.
        if let Some((reason, cause)) = read_refused.get(&d.address) {
            undecodable.push(UnsupportedVariable {
                name: name.clone(),
                reason: reason.clone(),
                cause: cause.clone(),
                decode_index,
            });
        }
        let dims = std::mem::take(&mut dimension_names[decode_index]);
        // Under every name it is listed by, one hard link or several.
        let (lost, mut names) = match kept_without.get(&d.address) {
            Some((lost, names)) => (Some(lost.clone()), names.clone()),
            None => (None, UnreadAttributeNames::default()),
        };
        // The attribute listing may have named `DIMENSION_LIST` already, with
        // its own reason (a datatype version it does not read): then it is
        // not named, or explained, a second time.
        let named = names.names().any(|n| n == "DIMENSION_LIST");
        let list_note = match damaged_lists.get(&d.address) {
            Some(_) if named => None,
            Some(ListFault::Damaged) => Some(DAMAGED_LIST.to_string()),
            Some(ListFault::LeftOut(dimension)) => Some(left_out_list_note(dimension)),
            Some(ListFault::Length(clause)) => Some(length_mismatch_note(clause)),
            Some(ListFault::Newer) => Some(NEWER_LIST.to_string()),
            Some(ListFault::NotRead) => Some(NOT_READ_LIST.to_string()),
            None => None,
        };
        let note = match (lost, &list_note) {
            (Some(lost), Some(list)) => {
                Some(format!("{}; {list}", attribute::without_period(&lost)))
            }
            (lost, list) => lost.or(list.clone()),
        };
        if list_note.is_some() {
            // An object's attribute names are its own, so none is both left
            // out and read in part.
            let part: Vec<String> = names.read_in_part().map(str::to_string).collect();
            let mut left: Vec<String> = names
                .names()
                .filter(|n| !part.iter().any(|p| p == n))
                .map(str::to_string)
                .collect();
            left.push("DIMENSION_LIST".to_string());
            names = UnreadAttributeNames::new(left, part, names.unnamed());
        }
        if let Some(note) = note {
            not_read.insert(name.clone(), note, names);
        }
        variables.push(Hdf5Variable {
            name: name.clone(),
            nc_type: d.nc_type,
            dimensions: dims,
            attributes: visible_attributes(&d.attributes),
            is_coordinate: d.scale.is_some(),
            decode_index,
        });
    }
    variables.sort_by(|a, b| a.name.cmp(&b.name));
    undecodable.sort_by(|a, b| a.name.cmp(&b.name));
    not_read.set_undecodable(undecodable);

    Ok((
        Hdf5Metadata {
            dimensions,
            global_attributes,
            variables,
            unsupported,
        },
        not_read,
    ))
}

/// The reason an object that could not be read is left out with (#2403):
/// what kept it from being read, then the decoder's own error. An object
/// whose header could not be read is of no known kind, so it is called an
/// object, and if it is a group, nothing in it is listed.
fn unreadable_reason(unreadable: &group::Unreadable) -> String {
    let e = unreadable.error();
    if unreadable.is_group() {
        let why = match unreadable.why() {
            group::Why::Damaged(_) => "the group's links are damaged",
            group::Why::Newer(_) => "the group's links are in a form this build does not read",
            // The limit's own error, after the colon, says the file may be
            // fine or damaged (#2472).
            group::Why::TooLarge { .. } => "the group's links are past a limit of this reader",
        };
        return format!("{why}, so nothing in it is listed: {e}");
    }
    let unknown = "so whether it is a dataset or a group is not known, and if it is a group, \
        nothing in it is listed";
    match unreadable.why() {
        group::Why::Damaged(_) => format!("the object's header is damaged, {unknown}: {e}"),
        group::Why::Newer(_) => {
            format!("the object's header is in a form this build does not read, {unknown}: {e}")
        }
        // Past one of this reader's limits on one header (#2489). A valid
        // file can pass it, and so can a damaged size or continuation, which
        // reads the same, so the file is said to be either (#2472).
        group::Why::TooLarge { what, limit } => {
            let past = if *what == object_header::CHUNKS {
                format!("has more than the {limit} chunks this reader follows in one header")
            } else if *what == object_header::MESSAGES {
                format!("has more than the {limit} messages this reader holds of one header")
            } else {
                format!(
                    "is larger than the {} MiB this reader holds of one header",
                    limit >> 20
                )
            };
            format!(
                "the object's header {past}, {unknown}. The file may be fine, or it may be \
                 damaged."
            )
        }
    }
}

/// What [`describe`] finds in one header: the dataset's facts, the attributes
/// a listing cap left out, and the refusal a read would meet, as the read
/// words it and as a code: its data layout or external storage (#2444), or
/// else its filter pipeline, with the filter that refuses (#1855, #1136).
type Described = (
    DatasetInfo,
    Option<attribute::Unread>,
    Option<(String, LeftOutCause)>,
);

/// What [`describe`] makes of one dataset's header: the dataset, described,
/// or, when its own metadata is damaged, the error that says how. Such a
/// dataset is left out, and the rest of the file is read (#2331). A `Result`
/// rather than an enum of its own, which would be as large as `Described` in
/// both arms.
type Outcome = Result<Described, FieldglassError>;

/// Gather one dataset's name, element type, rank, attributes, and — if it is a
/// dimension scale — its scale entry, from a single header walk.
///
/// The attributes are read once, dense storage claimed in `file`, string text
/// read through the listing's `text`, and the raw `DIMENSION_LIST` is taken
/// from the same read. Beside the facts, the attributes a listing cap left
/// out, if any (#1556), and for a variable, the refusal a read of it would
/// meet in its filter pipeline, if any (#1855), found in the same header.
///
/// A dataspace, datatype or data layout message that does not parse, or
/// attribute storage that does not (#2403), is the one dataset's damage, the
/// inner `Err` (#2331). Its header was read when its parent's links were
/// listed, so damage to that is met there ([`group::Children`]).
fn describe<S: ByteSource + ?Sized>(
    source: &S,
    probe: &Hdf5Probe,
    child: group::GroupChild,
    (file, text): (&mut ClaimedRanges, &mut HeapText<'_, S>),
) -> Result<Outcome, FieldglassError> {
    let header = probe.header(source, child.object_header_address)?;
    // The listing's shared message reads (#2290), so the table and heaps a
    // file shares its messages through are read once for the listing.
    let shape = match dataset::shape_in(source, probe, &header, file.shared()) {
        Ok(shape) => shape,
        Err(e @ FieldglassError::Parse(_)) => return Ok(Err(e)),
        Err(e) => return Err(e),
    };
    // A read refuses text before anything of its storage, and the listing
    // names a text dataset as text, so it gives no storage or filter
    // refusal for one. Otherwise a read refuses the layout or external
    // storage before it meets a filter, so that refusal is the one to give
    // (#2444).
    let refused = if values::holds_text(&shape.datatype) {
        None
    } else {
        shape.read_refusal.or_else(|| {
            values::filter_refusal(source, &header, probe, &shape.dataspace.dims, file.shared())
                .map(|(e, id)| {
                    let codec = super::filter::filter_name(id);
                    (e.to_string(), LeftOutCause::unsupported_codec(codec))
                })
        })
    };
    drop(header);
    // Damage to the attribute storage (the Attribute Info message, the
    // dense attributes' fractal heap or name index) is the dataset's too
    // (#2403). It is left out rather than read without its attributes, which
    // could be the `scale_factor` or `_FillValue` its values need.
    // Storage past one of this reader's limits on a size the file states
    // leaves the dataset out too, as one this reader does not read (#2489).
    let mut bodies =
        match attribute::message_bodies_in(source, child.object_header_address, probe, file) {
            Ok(bodies) => bodies,
            Err(e) => return attribute_storage_refusal(e).map(Err),
        };
    let attribute::Listed { attributes, unread } = match bodies.parse(text) {
        Ok(listed) => listed,
        Err(e) => return attribute_storage_refusal(e).map(Err),
    };

    let scale = scale_of(&child, &shape.dataspace, &attributes);
    // A coordinate variable's axis is itself; any other reads its list.
    let dimension_list = if scale.is_none() {
        attribute::raw_in_bodies(&bodies.messages, "DIMENSION_LIST", probe.length_size)?
    } else {
        None
    };

    let info = DatasetInfo {
        address: child.object_header_address,
        name: child.name,
        order: child.order,
        nc_type: shape.datatype.nc_type,
        // A missing max-dims block means no axis is extensible, so an absent
        // entry reads as bounded rather than defaulting the other way.
        unlimited_axes: (0..shape.dataspace.dims.len())
            .map(|axis| {
                shape
                    .dataspace
                    .max_dims
                    .get(axis)
                    .is_some_and(Option::is_none)
            })
            .collect(),
        extents: shape.dataspace.dims,
        attributes,
        scale,
        dimension_list,
    };
    // Only a variable has values to read; a pure dimension is never read.
    let refused = refused.filter(|_| info.is_variable());
    Ok(Ok((info, unread, refused)))
}

/// What reading a dataset's attribute storage failing with `e` leaves the
/// dataset out with: damage (#2403) or a limit of this reader on a size the
/// file states (#2489), as `Ok`. Any other error, such as a read that
/// failed, fails the listing, as `Err`.
fn attribute_storage_refusal(e: FieldglassError) -> Result<FieldglassError, FieldglassError> {
    match e {
        FieldglassError::Parse(e) => Ok(attribute_storage_damage(&e)),
        e if source::limit_of(&e).is_some() => Ok(e),
        e => Err(e),
    }
}

/// The error a dataset whose attribute storage is damaged is left out with
/// (#2403), `message` being what the storage's decoder said.
fn attribute_storage_damage(message: &str) -> FieldglassError {
    FieldglassError::Parse(format!(
        "the dataset's attribute storage is damaged: {message}"
    ))
}

/// The dimension scale a dataset named `name` is, from its dataspace and
/// attributes: one whose `CLASS` is `DIMENSION_SCALE` and whose dataspace has
/// at least one axis, or `None`.
///
/// The dimension's length is the scale's first axis. netCDF-C writes a
/// coordinate variable of more than one dimension, such as `char
/// time(time, strlen)` or `lat(lat, nv)`, as a scale of that rank, so one of
/// rank 2 or more is a dimension. A scalar has no axis to be one: it is
/// listed as the variable it is, and a `DIMENSION_LIST` naming it is
/// damaged, as one naming any other dataset is (#2412). Before, a scalar
/// one was a dimension of length 0, and a variable on it was listed with a 0
/// in place of its own extent.
fn scale_of(
    child: &group::GroupChild,
    dataspace: &Dataspace,
    attributes: &[Hdf5Attribute],
) -> Option<DimScale> {
    let attr = |name: &str| attributes.iter().find(|a| a.name == name);
    let is_scale = attr("CLASS").is_some_and(|a| a.value == "DIMENSION_SCALE");
    let &length = dataspace.dims.first()?;
    is_scale.then(|| {
        let placeholder =
            attr("NAME").is_some_and(|a| a.value.starts_with(PURE_DIMENSION_NAME_PREFIX));
        DimScale {
            name: child.name.clone(),
            order: child.order,
            length,
            // The dimension is the first axis, and so is whether it can
            // grow, as netCDF-C reads a scale (`read_scale`): a coordinate
            // variable `x(x, time)` is on a fixed `x` whatever `time` is.
            is_unlimited: dataspace.max_dims.first().is_some_and(Option::is_none),
            dimid: attr("_Netcdf4Dimid")
                .and_then(|a| a.first_value())
                .map(|v| v as i64),
            has_coordinate_values: !placeholder,
        }
    })
}

/// What a dataset [`describe`] declined, for anything but a version above
/// the newest, is as a dimension scale (#2273).
enum Declined {
    /// Its `CLASS` says it is one, and its dataspace was read, so its
    /// dimension is the file's.
    Scale(DimScale),
    /// It may be one, and what would say so is in a version above the
    /// newest this build reads.
    Newer,
    /// It may be one, and what would say so was not read for a reason that is
    /// not damage: a listing cap, or a structure this build declines, such
    /// as a scale's null dataspace.
    NotRead,
    /// Its `CLASS` says it is not one, or its attributes are damaged.
    NotAScale,
}

/// The attributes [`declined_scale`] reads: those [`scale_of`] asks for, and
/// those that name the dimensions of a dataset left out for its type
/// (#2491).
const DECLINED_ATTRIBUTES: [&str; 5] = [
    "CLASS",
    "NAME",
    "_Netcdf4Dimid",
    "_Netcdf4Coordinates",
    "DIMENSION_LIST",
];

/// The dimensions a dataset left out for its type is on, as far as
/// [`declined_scale`] reads them, for the length of an unlimited one
/// (#2491). netCDF-C counts such a variable on its dimensions as it counts
/// any other.
enum LeftOutAxes {
    /// A dimension scale of more than one axis, such as a string coordinate
    /// variable `stn(stn, time)`. Its first axis is its own dimension, which
    /// its scale already counts; `_Netcdf4Coordinates` names the rest, as
    /// [`coordinate_axes`] reads them for a scale that is described.
    Coordinate {
        /// The scale's dataspace extents, one per axis.
        extents: Vec<u64>,
        /// Its `_Netcdf4Coordinates`.
        coordinates: Hdf5Attribute,
    },
    /// A dataset that is no scale, `name`, at `address`, with its
    /// `DIMENSION_LIST` raw. Its dataspace and datatype are read only when the file has an
    /// unlimited dimension ([`left_out_axes_named`]).
    Listed {
        name: String,
        address: u64,
        list: attribute::RawAttribute,
    },
}

/// Whether the dataset `child`, which [`describe`] declined for something
/// other than a newer version, is a dimension scale (#2273). A string
/// coordinate variable is one: declined for its type, its dimension is
/// still the one its variables name. Beside that, what names the dimensions
/// it is on, when it has more than its own ([`LeftOutAxes`], #2491).
///
/// Only the attributes in [`DECLINED_ATTRIBUTES`] are read, their text
/// through the listing's `text`; the rest are never shown, so neither their
/// text nor any message they share is read or charged to the listing. The
/// `DIMENSION_LIST` is taken raw and not parsed, as [`describe`] takes it.
/// Dense storage is claimed in `file`, and shared messages charged to it,
/// as any other object's are. A failed read of the source fails the listing,
/// as it does for a described dataset; anything else is kept to the dataset.
fn declined_scale<S: ByteSource + ?Sized>(
    source: &S,
    probe: &Hdf5Probe,
    child: &group::GroupChild,
    (file, text): (&mut ClaimedRanges, &mut HeapText<'_, S>),
) -> Result<(Declined, Option<LeftOutAxes>), FieldglassError> {
    let address = child.object_header_address;
    let classed = |e: FieldglassError| match e {
        e if e.is_source_failure() => Err(e),
        e if super::is_newer_version(&e) => Ok((Declined::Newer, None)),
        FieldglassError::Parse(_) => Ok((Declined::NotAScale, None)),
        _ => Ok((Declined::NotRead, None)),
    };
    let mut bodies = match attribute::message_bodies_named_in(
        source,
        address,
        probe,
        file,
        &DECLINED_ATTRIBUTES,
    ) {
        Ok(bodies) => bodies,
        Err(e) => return classed(e),
    };
    // Taken out before the parse, so what the listing makes of the rest is
    // what it made before the list was read (#2491). A list whose own
    // dataspace is past what this build reads names no dimension here.
    let list = attribute::take_raw(&mut bodies, "DIMENSION_LIST", probe.length_size)
        .ok()
        .flatten();
    let attribute::Listed { attributes, unread } = match bodies.parse(text) {
        Ok(listed) => listed,
        Err(e) => return classed(e),
    };
    let is_scale = attributes
        .iter()
        .any(|a| a.name == "CLASS" && a.value == "DIMENSION_SCALE");
    if is_scale {
        return match dataset::dataspace_of(source, address, probe, file.shared()) {
            Ok(dataspace) => {
                let Some(scale) = scale_of(child, &dataspace, &attributes) else {
                    return Ok((Declined::NotAScale, None));
                };
                let axes = attributes
                    .into_iter()
                    .find(|a| a.name == "_Netcdf4Coordinates")
                    .filter(|_| dataspace.dims.len() > 1)
                    .map(|coordinates| LeftOutAxes::Coordinate {
                        extents: dataspace.dims,
                        coordinates,
                    });
                Ok((Declined::Scale(scale), axes))
            }
            // A scale on a dataspace this build declines, such as the null
            // dataspace, is a dimension it does not read; one whose
            // dataspace is damaged is damage.
            Err(e) => classed(e),
        };
    }
    // A dataset with a list is counted through it even when its `CLASS` was
    // not read: libhdf5 attaches no scale to a dimension scale
    // (`H5DSattach_scale` refuses one), so a dataset with a list is a
    // variable, whatever that `CLASS` says.
    let axes = list.map(|list| LeftOutAxes::Listed {
        name: child.name.clone(),
        address,
        list,
    });
    Ok((unread_class(&attributes, unread.as_ref()), axes))
}

/// Whether a dataset that is not a dimension scale by the attributes read,
/// `attributes`, may be one by a `CLASS` the listing left out, `cut` naming
/// what it left out. A `CLASS` that was read decides: an object holds one
/// attribute of a name, so an attribute left out unnamed beside it is not a
/// second `CLASS` (#2291). Otherwise one left out for a newer version is
/// [`Declined::Newer`], and one left out for a cap or a shared message of a
/// kind not read is [`Declined::NotRead`]. Never [`Declined::Scale`].
fn unread_class(attributes: &[Hdf5Attribute], cut: Option<&attribute::Unread>) -> Declined {
    if attributes.iter().any(|a| a.name == "CLASS") {
        return Declined::NotAScale;
    }
    match cut {
        Some(cut) if cut.may_lack_for_newer_version("CLASS") => Declined::Newer,
        Some(cut) if cut.may_lack_unread("CLASS") => Declined::NotRead,
        _ => Declined::NotAScale,
    }
}

impl DatasetInfo {
    /// Whether this is a variable: anything but the pure-dimension
    /// placeholder, which is a dimension only.
    fn is_variable(&self) -> bool {
        !matches!(&self.scale, Some(s) if !s.has_coordinate_values)
    }

    /// The same dataset under another of its names: a second hard link to it.
    /// A scale's dimension is named by the link it is reached through, as
    /// describing it again under that name did.
    fn renamed(mut self, name: &str) -> Self {
        name.clone_into(&mut self.name);
        if let Some(scale) = &mut self.scale {
            name.clone_into(&mut scale.name);
        }
        self
    }
}

/// The name the listing gives the dataset `child`, when it is not its
/// HDF5 path (#2768): the path without netCDF-C's `_nc4_non_coord_`
/// ([`without_non_coord_prefix`]), as netCDF-C and h5netcdf read it in any
/// HDF5 file.
/// `None` for an object that is no dataset, a name without the prefix, or
/// one whose shorter name `sibling` finds another dataset of the listing
/// by, unless that dataset is a pure dimension. A pure dimension is no
/// variable, and is what netCDF-C moved the variable's name away from.
/// Any other, one left out included, keeps the path: netCDF-C would list
/// two variables of one name, a lookup by the name finding the one it read
/// last, and netCDF4-python, keying them by name, would show only that one.
///
/// Reads only the other dataset, described as the listing describes it,
/// and nothing for a name without the prefix.
///
/// # Errors
///
/// A failed read of the other dataset that fails a listing too.
pub(crate) fn listed_name<'c, S: ByteSource + ?Sized>(
    source: &S,
    probe: &Hdf5Probe,
    child: &group::GroupChild,
    sibling: impl FnOnce(&str) -> Option<&'c group::GroupChild>,
) -> Result<Option<String>, FieldglassError> {
    if child.kind != ChildKind::Dataset {
        return Ok(None);
    }
    let Some(name) = without_non_coord_prefix(&child.name) else {
        return Ok(None);
    };
    let Some(other) = sibling(&name).filter(|c| c.kind.takes_dataset_slot()) else {
        return Ok(Some(name));
    };
    if other.kind != ChildKind::Dataset {
        return Ok(None);
    }
    let mut file = ClaimedRanges::default();
    let mut text = HeapText::new(source, probe);
    let pure_dimension = match describe(source, probe, other.clone(), (&mut file, &mut text)) {
        Ok(Ok((info, _, _))) => !info.is_variable(),
        Ok(Err(_)) | Err(FieldglassError::UnsupportedSection(_)) => false,
        Err(e) => return Err(e),
    };
    Ok(pure_dimension.then_some(name))
}

/// [`listed_name`] of every dataset of `children` that has one, by its
/// slot, the index [`Hdf5Variable::decode_index`] is. Empty, and
/// unallocated, for a file with no name that has the prefix.
fn listed_names<S: ByteSource + ?Sized>(
    source: &S,
    probe: &Hdf5Probe,
    children: &group::Children,
) -> Result<HashMap<usize, String>, FieldglassError> {
    let mut listed = HashMap::new();
    // Every dataset slot by its path, made the first time a name has the
    // prefix, so a file of many such names looks each one up at once.
    let mut by_path: Option<HashMap<&str, &group::GroupChild>> = None;
    for (slot, child) in children.dataset_slots().enumerate() {
        if child.kind != ChildKind::Dataset || without_non_coord_prefix(&child.name).is_none() {
            continue;
        }
        let by_path = by_path.get_or_insert_with(|| {
            children
                .dataset_slots()
                .map(|c| (c.name.as_str(), c))
                .collect()
        });
        if let Some(name) = listed_name(source, probe, child, |p| by_path.get(p).copied())? {
            listed.insert(slot, name);
        }
    }
    Ok(listed)
}

/// The longest extent of any variable on each dimension it is named on, by
/// dimension name, from each variable's extents and the names of its axes:
/// every variable whose axes were resolved, and every one left out for its
/// type whose axes were read ([`left_out_axes_named`], #2491). A pure
/// dimension's placeholder is no variable, and the caller passes none. Only
/// an unlimited dimension reads this ([`build_dimensions`]); a variable on a
/// fixed one has its length (#2412).
fn longest_on_each_dimension<'a>(
    variables: impl Iterator<Item = (&'a [u64], &'a [String])>,
) -> HashMap<&'a str, u64> {
    let mut longest: HashMap<&str, u64> = HashMap::new();
    for (extents, axes) in variables {
        for (name, &extent) in axes.iter().zip(extents) {
            let held = longest.entry(name.as_str()).or_insert(0);
            *held = (*held).max(extent);
        }
    }
    longest
}

/// The extents and dimension names of each dataset left out for its type
/// that netCDF-C reads as a variable (#2491), from what [`declined_scale`]
/// kept of it, for [`longest_on_each_dimension`]. netCDF-C
/// (`nc4_find_dim_len`) counts such a variable on an unlimited dimension as
/// it counts any other, so a compound, enumeration, variable-length or
/// opaque variable, or a string one that is no coordinate, lengthens it.
///
/// A dataset of a datatype netCDF-C does not read, such as a reference, an
/// array, or a compound with a compound member the file does not commit,
/// is on no dimension of netCDF-C's and is not counted
/// ([`datatype::netcdf_c_reads`], over the file's committed datatypes,
/// read once and only when a left-out dataset has a list). Nor is one whose axes cannot be named for
/// certain: a `DIMENSION_LIST` that does not read, one that names a
/// dimension not read or of another length, or a dataspace that does not
/// parse. A listed variable whose list does not read is kept on anonymous
/// axes, which lengthen no named dimension, and this is the same. The list
/// is read as a listed variable's is ([`decode_dimension_list`]): one
/// reference per axis, as many axes as the dataset has, from a global-heap
/// collection scanned once, and nothing of the dataset's data. Those
/// collections are scanned apart from the listed variables', so what a
/// left-out list meets changes nothing a listed variable is given. A listing
/// cap met here leaves the dataset uncounted rather than failing a file that
/// opened before; a source that fails a read ([`FieldglassError::is_source_failure`]) still
/// fails it, wherever in the reading it comes.
fn left_out_axes_named<S: ByteSource + ?Sized>(
    source: &S,
    probe: &Hdf5Probe,
    left_out: &[LeftOutAxes],
    (scales, children): (&Scales<'_>, &group::Children),
    shared: &mut super::shared::SharedReads,
) -> Result<Vec<NamedAxes>, FieldglassError> {
    let mut named = Vec::new();
    let mut collections = global_heap::Collections::per_collection();
    // Read on the first listed dataset, so a file of none reads no
    // committed datatype.
    let mut committed: Option<HashSet<Vec<u8>>> = None;
    for axes in left_out {
        match axes {
            LeftOutAxes::Coordinate {
                extents,
                coordinates,
            } => {
                // The first axis is the scale's own dimension, which its
                // scale counts; the rest are named by dimid.
                if let Some(rest) = named_by_dimid(coordinates, extents, scales) {
                    named.push((extents[1..].to_vec(), rest));
                }
            }
            LeftOutAxes::Listed {
                name,
                address,
                list,
            } => {
                let at = |e: FieldglassError| e.at(FieldglassErrorLocation::variable(name));
                // Read for this dataset, so a failed read of them names it:
                // an error has no location for a committed datatype.
                let committed = match &mut committed {
                    Some(committed) => committed,
                    None => committed
                        .insert(committed_types(source, probe, children, shared).map_err(at)?),
                };
                let read = dataset::declined_dataspace(source, *address, probe, shared, committed);
                let dataspace = match read {
                    Ok(Some(dataspace)) => dataspace,
                    Ok(None) => continue,
                    Err(e) if e.is_source_failure() => return Err(at(e)),
                    Err(_) => continue,
                };
                // Both the list's refusal and what fails the listing are
                // looked at: a source that fails a read of the list fails
                // the file, as it fails a listed variable's header read,
                // wherever in the list's reading it comes.
                let read = decode_dimension_list(
                    source,
                    probe,
                    list,
                    (&dataspace.dims, scales),
                    &mut collections,
                );
                match read {
                    Ok(Ok(names)) => named.push((dataspace.dims, names)),
                    Ok(Err(e)) | Err(e) if e.is_source_failure() => return Err(at(e)),
                    Ok(Err(_)) | Err(_) => {}
                }
            }
        }
    }
    Ok(named)
}

/// The datatype message of every committed datatype in the file netCDF-C
/// reads a type of ([`dataset::committed_type`]), for
/// [`datatype::netcdf_c_reads`]: a part of a user-defined type counts only
/// when it is one of them. A source that fails a read fails the listing,
/// and the caller names the dataset they were read for; a header that does
/// not read is left out.
fn committed_types<S: ByteSource + ?Sized>(
    source: &S,
    probe: &Hdf5Probe,
    children: &group::Children,
    shared: &mut super::shared::SharedReads,
) -> Result<HashSet<Vec<u8>>, FieldglassError> {
    let mut committed = HashSet::new();
    for child in children.iter() {
        if child.kind != group::ChildKind::CommittedDatatype {
            continue;
        }
        committed.extend(dataset::committed_type(
            source,
            child.object_header_address,
            probe,
            shared,
        )?);
    }
    Ok(committed)
}

/// The extents of a variable's axes, and the name of the dimension each is
/// on.
type NamedAxes = (Vec<u64>, Vec<String>);

/// Build the dimension list, ordered by `_Netcdf4Dimid` (falling back to
/// discovery order for scales an older writer left without one), then the
/// anonymous dimensions invented for datasets that declared none.
///
/// An unlimited dimension is as long as the longest variable on it, a
/// coordinate variable included, as netCDF-C has it (`nc4_find_dim_len`):
/// `longest` holds those by name. netCDF-C extends each variable only as
/// far as it is written, so the variables on one unlimited dimension, and
/// its scale, may have different extents. A pure dimension's scale is no
/// variable, and its own extent is not counted: netCDF-C leaves it at 0. A
/// coordinate variable left out for its type, such as a string one, still
/// counts its own extent, as netCDF-C reads it (#2433), and `longest` holds
/// the other variables left out for their type (#2491).
fn build_dimensions<'a>(
    in_order: impl Iterator<Item = (u64, &'a DimScale)>,
    longest: &HashMap<&str, u64>,
    anonymous: Vec<Hdf5Dimension>,
) -> Vec<Hdf5Dimension> {
    let mut scales: Vec<(i64, Hdf5Dimension)> = in_order
        .map(|(_, s)| s)
        .enumerate()
        .map(|(discovery, s)| {
            let length = if s.is_unlimited {
                let own = if s.has_coordinate_values { s.length } else { 0 };
                longest.get(s.name.as_str()).map_or(own, |&n| n.max(own))
            } else {
                s.length
            };
            (
                // Sort key only, and `discovery` counts dimension scales
                // already held in memory, so the narrowing cannot wrap.
                s.dimid.unwrap_or(discovery as i64),
                Hdf5Dimension {
                    name: s.name.clone(),
                    length,
                    is_unlimited: s.is_unlimited,
                },
            )
        })
        .collect();
    scales.sort_by_key(|(dimid, _)| *dimid);
    // Declared dimensions first: a `_Netcdf4Dimid` orders only its own writer's
    // dimensions, and says nothing about where an invented one belongs.
    let mut dimensions: Vec<Hdf5Dimension> = scales.into_iter().map(|(_, dim)| dim).collect();
    dimensions.extend(anonymous);
    dimensions
}

/// The anonymous axes of a file, named as netCDF-C's `create_phony_dims`
/// names them (`libhdf5/hdf5open.c`, #2752): per group, numbered across the
/// file. A dataset with no `DIMENSION_LIST` puts each axis on the first
/// dimension of its group that has the axis's length and agrees about
/// growing, and that the dataset does not already use, the group's
/// dimension scales first, in the order netCDF-C reads them, then the
/// anonymous axes in the order they were made. An axis no dimension takes
/// gets a new anonymous one, numbered `phony_dim_<next dimension id>`.
///
/// The dimensions of a group are listed in the root under the group's
/// path, as its scales are: `/g/phony_dim_2` for one of `/g`, and a bare
/// `phony_dim_4` for one of the root.
///
/// Built on the first dataset that asks for an anonymous axis, so a file
/// with none, as every file netCDF-C writes is, holds nothing for it
/// (docs/performance.md). Its names borrow the datasets'.
struct Anonymous<'a> {
    built: Option<Invented<'a>>,
    datasets: &'a [Option<DatasetInfo>],
    declined: &'a [(usize, u64, DimScale)],
    children: &'a group::Children,
}

/// [`Anonymous`], once built.
#[derive(Default)]
struct Invented<'a> {
    phony: PhonyDimensions,
    /// Each group's number for `phony`, by its path, `""` for the root.
    groups: HashMap<&'a str, usize>,
    /// The path of each group, by its number.
    paths: Vec<&'a str>,
    /// Each group's dimension scales by the length netCDF-C matches an axis
    /// against and whether it is unlimited, each list in the order netCDF-C
    /// reads them (`rec_read_metadata`): creation order in a group that
    /// tracks it, name order in any other.
    named: HashMap<(usize, u64, bool), Vec<&'a str>>,
}

impl<'a> Anonymous<'a> {
    fn new(
        datasets: &'a [Option<DatasetInfo>],
        declined: &'a [(usize, u64, DimScale)],
        children: &'a group::Children,
    ) -> Self {
        Self {
            built: None,
            datasets,
            declined,
            children,
        }
    }

    /// The axes, set up from every scale on first use, as netCDF-C's
    /// `rec_read_metadata` reads every scale before `rec_match_dimscales`
    /// invents any axis: numbered past every dimension id, each group's
    /// scale named `phony_dim_N` keeping its name there (#2640), and each
    /// scale one an axis of its group may join.
    fn get(&mut self) -> &mut Invented<'a> {
        let (datasets, declined, children) = (self.datasets, self.declined, self.children);
        self.built.get_or_insert_with(|| {
            let mut in_read_order: Vec<&'a DimScale> = scales_in_order(datasets, declined)
                .map(|(_, s)| s)
                .collect();
            in_read_order.sort_by(|a, b| {
                netcdf_c_order(a.visited(), b.visited(), Visit::VariablesFirst, children)
            });
            let mut axes = Invented::default();
            for scale in &in_read_order {
                axes.name(scale);
            }
            axes.phony
                .number_from(next_dimension_id(in_read_order.iter().map(|s| s.dimid)));
            axes
        })
    }

    /// Every anonymous dimension, in number order, under its group's path;
    /// none when no dataset asked for one.
    fn dimensions(&self) -> Vec<Hdf5Dimension> {
        let Some(axes) = &self.built else {
            return Vec::new();
        };
        axes.phony
            .grouped_dimensions()
            .into_iter()
            .map(|(group, d)| Hdf5Dimension {
                name: qualify(axes.paths[group], d.name),
                length: d.length,
                is_unlimited: d.unlimited,
            })
            .collect()
    }
}

impl<'a> Invented<'a> {
    /// The number of the group `name`, a dataset's or a scale's path, is in.
    fn group_of(&mut self, name: &'a str) -> usize {
        let path = group_path(name);
        if let Some(&group) = self.groups.get(path) {
            return group;
        }
        let group = self.paths.len();
        self.groups.insert(path, group);
        self.paths.push(path);
        group
    }

    /// Take `scale` as one of its group's dimensions: an axis of its group
    /// may join it, and no anonymous axis of its group takes its name
    /// (#2640). Called in the order netCDF-C reads the scales.
    fn name(&mut self, scale: &'a DimScale) {
        let group = self.group_of(&scale.name);
        let leaf = scale
            .name
            .rsplit_once('/')
            .map_or(scale.name.as_str(), |(_, l)| l);
        self.phony.reserve_in(group, leaf);
        // netCDF-C sets a pure dimension's length when it reads its scale,
        // by `nc4_find_dim_len` over the variables read before it, none of
        // which is on it yet, so an unlimited one is 0 then. A coordinate
        // variable's is its own extent.
        let length = if scale.is_unlimited && !scale.has_coordinate_values {
            0
        } else {
            scale.length
        };
        self.named
            .entry((group, length, scale.is_unlimited))
            .or_default()
            .push(&scale.name);
    }

    /// Anonymous axes for the dataset `d`, in its group, joining none of
    /// its dimensions.
    fn axes(
        &mut self,
        d: &'a DatasetInfo,
        extents: &[u64],
        unlimited_axes: &[bool],
    ) -> Vec<String> {
        let group = self.group_of(&d.name);
        let path = self.paths[group];
        self.phony
            .axes_in(group, extents, unlimited_axes)
            .into_iter()
            .map(|bare| qualify(path, bare))
            .collect()
    }

    /// The axes of a dataset `d` with no `DIMENSION_LIST`: each on a
    /// dimension scale of its group where one matches it, anonymous
    /// otherwise. In a group whose order netCDF-C visits it in is not known
    /// ([`group::UNORDERED`]), which scale an axis joins is not known
    /// either, so it joins none.
    fn axes_or_named(&mut self, d: &'a DatasetInfo) -> Vec<String> {
        let (extents, unlimited_axes) = (&d.extents, &d.unlimited_axes);
        if d.order == group::UNORDERED {
            return self.axes(d, extents, unlimited_axes);
        }
        let group = self.group_of(&d.name);
        let mut axes: Vec<Option<&'a str>> = Vec::with_capacity(extents.len());
        for (axis, &length) in extents.iter().enumerate() {
            let unlimited = unlimited_axes.get(axis).copied().unwrap_or(false);
            let scale = self
                .named
                .get(&(group, length, unlimited))
                .and_then(|names| names.iter().copied().find(|n| !axes.contains(&Some(n))));
            axes.push(scale);
        }
        if axes.iter().all(Option::is_some) {
            return axes.into_iter().flatten().map(str::to_string).collect();
        }
        let (rest, rest_unlimited): (Vec<u64>, Vec<bool>) = axes
            .iter()
            .enumerate()
            .filter(|(_, a)| a.is_none())
            .map(|(axis, _)| {
                let unlimited = unlimited_axes.get(axis).copied().unwrap_or(false);
                (extents[axis], unlimited)
            })
            .unzip();
        let mut invented = self.axes(d, &rest, &rest_unlimited).into_iter();
        axes.into_iter()
            .map(|a| {
                a.map(str::to_string)
                    .or_else(|| invented.next())
                    .unwrap_or_default()
            })
            .collect()
    }
}

/// `bare`, an anonymous name, under the group `path`, `""` for the root.
fn qualify(path: &str, bare: String) -> String {
    if path.is_empty() {
        bare
    } else {
        format!("{path}/{bare}")
    }
}

/// The path of the group a dataset or scale `name` is in: `""` for the
/// root's bare `temp`, `/G/H` for `/G/H/temp`.
fn group_path(name: &str) -> &str {
    if name.starts_with('/') {
        name.rsplit_once('/').map_or("", |(group, _)| group)
    } else {
        ""
    }
}

/// Where netCDF-C visits a group's own datasets beside its child groups.
#[derive(Clone, Copy)]
enum Visit {
    /// `rec_read_metadata`: a group's own links, then each child group.
    VariablesFirst,
    /// `rec_match_dimscales`: each child group, then the group's own
    /// variables.
    GroupsFirst,
}

/// A dataset or scale as netCDF-C's visit places it: its path-qualified
/// name, and its link's [`GroupChild::order`](group::GroupChild::order) in
/// its group.
#[derive(Clone, Copy)]
struct Visited<'a> {
    name: &'a str,
    order: u32,
}

impl DatasetInfo {
    /// Where netCDF-C's visit places the dataset.
    fn visited(&self) -> Visited<'_> {
        Visited {
            name: &self.name,
            order: self.order,
        }
    }
}

impl DimScale {
    /// Where netCDF-C's visit places the scale.
    fn visited(&self) -> Visited<'_> {
        Visited {
            name: &self.name,
            order: self.order,
        }
    }
}

/// The order netCDF-C visits two datasets of the file in (#2752): a
/// group's child groups and its own datasets in the order `visit` gives,
/// and the links of one group in the order `rec_read_metadata` iterates
/// them, creation order in a group that tracks it (`H5_INDEX_CRT_ORDER`),
/// name order in any other. `children` holds each nested group's order in
/// its parent.
fn netcdf_c_order(
    a: Visited<'_>,
    b: Visited<'_>,
    visit: Visit,
    children: &group::Children,
) -> std::cmp::Ordering {
    /// The component of `name` from byte `at`: its text, where it ends,
    /// and whether it is a group, with more of the path after it.
    fn component(name: &str, at: usize) -> (&str, usize, bool) {
        let rest = name.get(at..).unwrap_or_default();
        match rest.find('/') {
            Some(end) => (&rest[..end], at + end, true),
            None => (rest, name.len(), false),
        }
    }
    /// Two links of one group: by creation order where the group tracks
    /// it, then by name.
    fn links(a: (u32, &str), b: (u32, &str)) -> std::cmp::Ordering {
        if a.0 < group::UNORDERED && b.0 < group::UNORDERED {
            a.0.cmp(&b.0).then_with(|| a.1.cmp(b.1))
        } else {
            a.1.cmp(b.1)
        }
    }
    let start = |name: &str| usize::from(name.starts_with('/'));
    let (mut i, mut j) = (start(a.name), start(b.name));
    loop {
        let (x, x_end, x_group) = component(a.name, i);
        let (y, y_end, y_group) = component(b.name, j);
        if x_group && y_group && x == y {
            (i, j) = (x_end + 1, y_end + 1);
            continue;
        }
        if x_group != y_group {
            let group_first = matches!(visit, Visit::GroupsFirst);
            return if x_group == group_first {
                std::cmp::Ordering::Less
            } else {
                std::cmp::Ordering::Greater
            };
        }
        return if x_group {
            let order = |name: &str, end: usize| children.group_order(&name[..end]);
            links((order(a.name, x_end), x), (order(b.name, y_end), y))
        } else {
            links((a.order, x), (b.order, y))
        };
    }
}

/// The next dimension id once netCDF-C has read every dimension scale,
/// given each one's `_Netcdf4Dimid` in the order it reads them
/// (`read_scale`, `nc4_dim_list_add`): a scale with an id raises the
/// counter past it, and one without, or with a negative one, takes the
/// counter's number and moves it on.
fn next_dimension_id(dimids: impl Iterator<Item = Option<i64>>) -> u64 {
    let mut next: u64 = 0;
    for dimid in dimids {
        match dimid.and_then(|id| u64::try_from(id).ok()) {
            Some(id) => next = next.max(id.saturating_add(1)),
            None => next = next.saturating_add(1),
        }
    }
    next
}

/// Every dimension scale, with its address, in slot order: the described
/// ones in `datasets` and the declined ones in `declined`, which is in slot
/// order too. No slot holds both.
fn scales_in_order<'a>(
    datasets: &'a [Option<DatasetInfo>],
    declined: &'a [(usize, u64, DimScale)],
) -> impl Iterator<Item = (u64, &'a DimScale)> {
    let mut declined = declined.iter().peekable();
    datasets.iter().enumerate().filter_map(move |(slot, d)| {
        let left_out = declined
            .next_if(|(at, ..)| *at == slot)
            .map(|(_, address, scale)| (*address, scale));
        d.as_ref()
            .and_then(|d| d.scale.as_ref().map(|scale| (d.address, scale)))
            .or(left_out)
    })
}

/// Resolve a variable's ordered dimension names. A coordinate variable's single
/// dimension is itself; any other variable reads its `DIMENSION_LIST`. A dataset
/// with neither (a bare HDF5 dataset, not written by netCDF) falls back to
/// anonymous `phony_dim_N` axes sized from its dataspace by [`PhonyDimensions`],
/// which is what lets such a file be rendered at all: an axis whose name is not
/// in the dimension table resolves to length 0.
///
/// The inner `Err` is a damaged `DIMENSION_LIST`: the caller puts that
/// variable on anonymous axes with a fixed note (#1695). The error itself is
/// for the tests.
fn resolve_variable_dimensions<'a, S: ByteSource + ?Sized>(
    source: &S,
    probe: &Hdf5Probe,
    d: &'a DatasetInfo,
    scales: &Scales<'_>,
    (anonymous, collections): (&mut Anonymous<'a>, &mut global_heap::Collections),
) -> Result<Axes, FieldglassError> {
    if d.scale.is_some() {
        // A coordinate variable carries no DIMENSION_LIST; its first axis is
        // its own dimension.
        return Ok(Ok(coordinate_axes(d, scales, anonymous)));
    }
    match &d.dimension_list {
        Some(raw) => decode_dimension_list(source, probe, raw, (&d.extents, scales), collections),
        None => Ok(Ok(anonymous.get().axes_or_named(d))),
    }
}

/// The axes of `d`, a dimension scale: its own dimension first. netCDF-C
/// writes a coordinate variable of more than one dimension, such as `char
/// time(time, strlen)`, as a scale of that rank, naming its axes in
/// `_Netcdf4Coordinates` by each dimension's `_Netcdf4Dimid` (#2412). Those
/// names are taken when every one after the first names a dimension of the
/// axis's length. Otherwise the axes after the first are anonymous, so the
/// variable is never described with fewer axes than it has, which a read of
/// it would refuse.
fn coordinate_axes<'a>(
    d: &'a DatasetInfo,
    scales: &Scales<'_>,
    anonymous: &mut Anonymous<'a>,
) -> Vec<String> {
    let mut axes = vec![d.name.clone()];
    let Some(rest) = d.extents.get(1..).filter(|rest| !rest.is_empty()) else {
        return axes;
    };
    let named = d
        .attributes
        .iter()
        .find(|a| a.name == "_Netcdf4Coordinates")
        .and_then(|coordinates| named_by_dimid(coordinates, &d.extents, scales));
    match named {
        Some(names) => axes.extend(names),
        None => axes.extend(anonymous.get().axes(d, rest, &d.unlimited_axes[1..])),
    }
    axes
}

/// The names of a dimension scale's axes after its first, by the
/// `_Netcdf4Dimid` of each dimension its `coordinates`
/// (`_Netcdf4Coordinates`) gives, `extents` being the scale's own: `Some`
/// when it gives one per axis and every one after the first names a
/// dimension of the axis's length, or an unlimited one. `None` for a scale
/// of one axis.
fn named_by_dimid(
    coordinates: &Hdf5Attribute,
    extents: &[u64],
    scales: &Scales<'_>,
) -> Option<Vec<String>> {
    let rest = extents.get(1..).filter(|rest| !rest.is_empty())?;
    // A dimid two scales carry names neither, so the answer does not hang
    // on the order a map is walked in.
    let by_dimid = scales.by_dimid.get_or_init(|| {
        let mut by_dimid: HashMap<i64, Option<&DimScale>> = HashMap::new();
        for scale in scales.names.values() {
            if let Some(dimid) = scale.dimid {
                by_dimid
                    .entry(dimid)
                    .and_modify(|held| *held = None)
                    .or_insert(Some(*scale));
            }
        }
        by_dimid
    });
    if coordinates.values.len() != extents.len() {
        return None;
    }
    coordinates.values[1..]
        .iter()
        .zip(rest)
        .map(|(&dimid, &extent)| {
            // A dimid is an `int`; one that is not a whole number in
            // range names nothing.
            let dimid =
                (dimid.fract() == 0.0 && dimid.abs() < 2f64.powi(53)).then_some(dimid as i64)?;
            let scale = (*by_dimid.get(&dimid)?)?;
            (scale.is_unlimited || scale.length == extent).then(|| scale.name.clone())
        })
        .collect()
}

/// A variable's ordered dimension names, or what its `DIMENSION_LIST` met
/// that left it unread: the error the tests pin, which no note shows.
type Axes = Result<Vec<String>, FieldglassError>;

/// What a `DIMENSION_LIST` reference may name.
#[derive(Default)]
struct Scales<'a> {
    /// Each dimension scale, by its object-header address: its name, and the
    /// length an axis on it must have when it is not unlimited (#2412).
    names: HashMap<u64, &'a DimScale>,
    /// The datasets that may be scales but were not read for a version above
    /// the newest this build reads, by address (#2260): one whose `CLASS`
    /// attribute was left out so, or one left out whole so. A reference to one
    /// is a list in a newer version, not damage. Empty, and unallocated, for
    /// a file that has none.
    unread_for_version: HashSet<u64>,
    /// The datasets that may be scales but were not read for a reason that
    /// is not damage and not a newer version (#2273): a `CLASS` left out for
    /// a listing cap, or a scale left out for a structure this build
    /// declines. A reference to one is a list not read, not damage. Empty,
    /// and unallocated, for a file that has none.
    not_read: HashSet<u64>,
    /// The datasets left out for damaged metadata (#2331, #2403), by
    /// address, with the name of the first link they are reached by. A
    /// reference to one is an intact list naming a dimension that is left
    /// out (#2412). Empty, and unallocated, for a file that has none.
    left_out: HashMap<u64, String>,
    /// Each dimension scale with a `_Netcdf4Dimid`, by it, for the axes of a
    /// coordinate variable of more than one dimension. Built on first need,
    /// so a file with none allocates nothing for it.
    /// A dimid two scales carry is held as `None`.
    by_dimid: std::cell::OnceCell<HashMap<i64, Option<&'a DimScale>>>,
}

/// The note on a variable whose `DIMENSION_LIST` is damaged (#1695). Worded
/// as the other attributes' notes are, so a host shows it the same way, and
/// for the file's reader as theirs is (#1604): the error that says where in
/// the bytes is not in it.
const DAMAGED_LIST: &str = "attribute \"DIMENSION_LIST\" not read: the file's record \
    of the variable's dimensions is damaged, so its axes are unnamed.";

/// The note on a variable whose `DIMENSION_LIST` is in a version, or names a
/// structure, that a newer edition of the format may define: valid, and not
/// read here, so the file is not called damaged.
const NEWER_LIST: &str = "attribute \"DIMENSION_LIST\" not read: the file's record \
    of the variable's dimensions is written in a version Fieldglass doesn't read, so its \
    axes are unnamed.";

/// The note on a variable whose `DIMENSION_LIST` names a dimension scale
/// this build did not read, for a reason that is neither damage nor a newer
/// version (#2273).
const NOT_READ_LIST: &str = "attribute \"DIMENSION_LIST\" not read: a dimension it names \
    was not read, so its axes are unnamed.";

/// The note on a variable whose `DIMENSION_LIST` is intact and names a
/// dataset left out for a damaged dataspace or datatype (#2412). That
/// dataset is in the left-out list with its own reason, so the note names it
/// and claims no damage to the list. The first such dimension in axis order
/// is named.
fn left_out_list_note(dimension: &str) -> String {
    format!(
        "attribute \"DIMENSION_LIST\" not read: its dimension {} is left out, so its \
         axes are unnamed.",
        fieldglass_core::quoted(dimension)
    )
}

/// What [`read_dimension_list`] refuses a reference to a dataset in
/// [`Scales::left_out`] with: this, then the dataset's name. The listing
/// takes the name back from it for the note.
const LEFT_OUT_SCALE: &str = "DIMENSION_LIST references a dataset left out for damage: ";

/// What [`read_dimension_list`] refuses an axis on a dimension of fixed
/// length other than the axis's with: this, then the clause the note gives
/// (#2412).
const LENGTH_MISMATCH: &str = "DIMENSION_LIST names a dimension of another length: ";

/// The note on a variable whose `DIMENSION_LIST` names a dimension of fixed
/// length other than its axis's, `clause` saying which (#2412). Valid HDF5,
/// and not netCDF-4, so the list is not called damaged.
fn length_mismatch_note(clause: &str) -> String {
    format!("attribute \"DIMENSION_LIST\" not read: {clause}, so its axes are unnamed.")
}

/// What [`read_dimension_list`] refuses a reference to a dataset in
/// [`Scales::not_read`] with, which the listing tells from a newer version
/// by it.
const UNREAD_SCALE: &str = "DIMENSION_LIST references an object that may be a dimension scale \
    this build did not read";

/// Why a variable's `DIMENSION_LIST` is not read.
enum ListFault {
    /// The file's record is damaged.
    Damaged,
    /// The list is intact and names this dimension, left out for a damaged
    /// dataspace or datatype (#2412).
    LeftOut(String),
    /// The list names a dimension of fixed length other than its axis's,
    /// this clause saying which (#2412).
    Length(String),
    /// The file's record is valid and not read here.
    Newer,
    /// A dimension it names was not read, for neither reason (#2273).
    NotRead,
}

/// Decode a `DIMENSION_LIST` attribute (a vlen of object references) into the
/// ordered names of the dimensions each axis is attached to. `extents` is the
/// variable's own dataspace; the attribute must carry one axis per dimension.
///
/// A list that cannot be read for certain is damage to one variable
/// (#1695): the inner `Err`. That is a list of another datatype than a vlen
/// of object references, a heap ID whose object index two objects carry, or
/// whose count of references differs from its object (#1557), a collection
/// that overlaps another, a reference to a scalar dataset marked a scale
/// (#2412), and what 0.6.0 refused too, such as a count of axes other than the variable's rank or a
/// reference to no known dimension scale. A reference to a dataset left out, or whose `CLASS` was left out,
/// for a newer version is not damage: that inner `Err` is `UnsupportedSection` (#2260).
/// Nor is one to a dataset that may be a scale and was not read for a
/// listing cap or a structure this build declines: that inner `Err` is
/// `UnsupportedSection` with [`UNREAD_SCALE`] (#2273). Nor is one to a
/// dataset left out for a damaged dataspace or datatype: the damage is that
/// dataset's, and the inner `Err` is `UnsupportedSection` starting with
/// [`LEFT_OUT_SCALE`] (#2412). Nor is an axis on a dimension of fixed
/// length other than its own, valid HDF5 though not netCDF-4: that inner
/// `Err` is `UnsupportedSection` starting with [`LENGTH_MISMATCH`] (#2412).
/// A scale left out as a
/// variable for its type, such as a string coordinate variable, is a scale
/// all the same, and the reference names it. Every axis is read before a
/// list is classed, so one that names such a dataset and is damaged on
/// another axis is damage, whichever comes first (#2291).
/// A failed read of the source and a listing cap are not the file's
/// damage, and still fail it, as they fail an attribute listing.
fn decode_dimension_list<S: ByteSource + ?Sized>(
    source: &S,
    probe: &Hdf5Probe,
    raw: &attribute::RawAttribute,
    (extents, scales): (&[u64], &Scales<'_>),
    collections: &mut global_heap::Collections,
) -> Result<Axes, FieldglassError> {
    match read_dimension_list(source, probe, raw, (extents, scales), collections) {
        // Every way a source fails a read, a key not fetched and a canceled
        // read included (#2491): none of them is the list's damage.
        Err(e) if e.is_source_failure() => Err(e),
        Err(
            e @ FieldglassError::Array(
                ArrayError::ListingTooLarge { .. } | ArrayError::ListingMayBeTooLarge { .. },
            ),
        ) => Err(e),
        read => Ok(read),
    }
}

/// The global-heap collections a `DIMENSION_LIST`'s heap IDs name, `o` being
/// the size of offsets. An ID cut short ends the list.
fn list_collections(raw: &attribute::RawAttribute, o: usize) -> impl Iterator<Item = u64> + '_ {
    global_heap::HeapId::collections_of(&raw.data, o)
}

/// What a `DIMENSION_LIST` axis's heap ID is refused with.
const AXIS_ID: global_heap::IdWording = global_heap::IdWording {
    index_exceeds_u16: "DIMENSION_LIST global-heap object index exceeds u16",
    size_mismatch: "DIMENSION_LIST axis length does not match its global-heap object",
};

/// The names [`decode_dimension_list`] reads, every error a refusal.
fn read_dimension_list<S: ByteSource + ?Sized>(
    source: &S,
    probe: &Hdf5Probe,
    raw: &attribute::RawAttribute,
    (extents, scales): (&[u64], &Scales<'_>),
    collections: &mut global_heap::Collections,
) -> Result<Vec<String>, FieldglassError> {
    let rank = extents.len();
    let vlen = datatype::decode_vlen(&raw.datatype_bytes)?;
    let reference = match vlen.base {
        VlenBase::Reference(reference) if vlen.is_sequence => reference,
        _ => {
            return Err(FieldglassError::Parse(
                "DIMENSION_LIST is not a variable-length array of object references".into(),
            ));
        }
    };
    // A list whose dataspace does not parse is a damaged list, and its
    // variable is kept on anonymous axes (#1695, #2323).
    let dataspace = raw
        .dataspace
        .as_ref()
        .map_err(|message| FieldglassError::Parse(message.clone()))?;
    let o = probe.offset_size as usize;
    // One axis per dataspace element, each one global-heap ID.
    let axes = if dataspace.is_scalar {
        1
    } else {
        checked_usize(
            dataspace.dims.first().copied().unwrap_or(0),
            "HDF5 dimension-list length",
        )?
    };
    if axes != rank {
        return Err(FieldglassError::Parse(format!(
            "DIMENSION_LIST has {axes} {} but the variable has rank {rank}",
            if axes == 1 { "axis" } else { "axes" }
        )));
    }
    let elem_width = global_heap::HeapId::width(o);

    let mut names = Vec::with_capacity(axes);
    // A reference that is not damage and not read, held until every axis is
    // read, so damage on a later axis is still found and called so, whatever
    // order the axes come in (#2291). Of those, one in a newer version wins
    // over one not read for a cap or a declined structure ([`UNREAD_SCALE`]),
    // also whatever the order: a newer edition is the more telling reason,
    // the one a newer Fieldglass may lift. Between two of a kind, the first
    // in axis order is kept; both read the same to the listing.
    let mut not_read: Option<FieldglassError> = None;
    // A dimension left out for damage (#2412) ranks between the two: it
    // says more than a scale not read, and less than a newer edition. A
    // dimension whose length disagrees with its axis ranks above all three:
    // it is read, and what the file says is known not to fit.
    fn hold(refusal: FieldglassError, held: &mut Option<FieldglassError>) {
        let rank = |e: &FieldglassError| match e {
            FieldglassError::UnsupportedSection(m) if m == UNREAD_SCALE => 0,
            FieldglassError::UnsupportedSection(m) if m.starts_with(LEFT_OUT_SCALE) => 1,
            FieldglassError::UnsupportedSection(m) if m.starts_with(LENGTH_MISMATCH) => 3,
            _ => 2,
        };
        match held {
            Some(e) if rank(e) < rank(&refusal) => *held = Some(refusal),
            Some(_) => {}
            None => *held = Some(refusal),
        }
    }
    // `axes` is `rank`, so the list and the extents pair one to one.
    for (axis, &extent) in extents.iter().enumerate() {
        let base = axis * elem_width;
        let id = global_heap::HeapId::parse_at(&raw.data, base, o)?;
        if id.len() == 0 {
            return Err(FieldglassError::Parse(
                "DIMENSION_LIST axis references no dimension".into(),
            ));
        }
        // The object is the axis's `count` references, each the reference
        // datatype's size: 8 bytes as libhdf5 writes one, whatever the size
        // of offsets, the address padded to it. A count either side of the
        // object's size is a malformed ID, refused rather than read short or
        // past (#1557), as libhdf5 refuses it ("Expected global heap object
        // size does not match").
        let mut first_reference = || -> Result<u64, FieldglassError> {
            let object = collections.locate_id(
                source,
                &id,
                probe.length_size,
                id.len().checked_mul(u64::from(reference.size)),
                &AXIS_ID,
            )?;
            // Only the first reference is read below, so this read is not
            // what the cap guards. It stays so a global-heap object past 16
            // MiB is refused as too large wherever it is named (ADR-0016
            // decision 5).
            object.checked_size()?;
            // netCDF-4 attaches exactly one scale per axis; take the first
            // reference, and read only that: many variables may name one
            // large object, and each would read all of it (#1569).
            read_uint_le(&object.read_prefix(source, o)?, 0, o)
        };
        let referenced = match first_reference() {
            Ok(referenced) => referenced,
            // A collection in a newer version is held as a reference to a
            // scale in one is, so damage on another axis still wins.
            Err(e @ FieldglassError::UnsupportedSection(_)) => {
                hold(e, &mut not_read);
                continue;
            }
            Err(e) => return Err(e),
        };
        if let Some(scale) = scales.names.get(&referenced) {
            // A dimension of fixed length is as long as every axis on it: the
            // variable's dataspace is its shape, and an axis named onto a
            // dimension of another length would be read short or past its
            // values (#2412). An unlimited one may be longer than a variable
            // written with fewer records, so only a fixed one is held to it.
            // Valid HDF5, which attaches a scale of any length, and not
            // netCDF-4, so the note says what disagrees rather than calling
            // the list damaged. Held, so damage on another axis still wins.
            if !scale.is_unlimited && scale.length != extent {
                hold(
                    FieldglassError::UnsupportedSection(format!(
                        "{LENGTH_MISMATCH}{}",
                        fieldglass_core::array::axis_length_clause(
                            &scale.name,
                            scale.length,
                            extent
                        )
                    )),
                    &mut not_read,
                );
                continue;
            }
            names.push(scale.name.clone());
            continue;
        }
        let refusal = if let Some(name) = scales.left_out.get(&referenced) {
            FieldglassError::UnsupportedSection(format!("{LEFT_OUT_SCALE}{name}"))
        } else if scales.not_read.contains(&referenced) {
            FieldglassError::UnsupportedSection(UNREAD_SCALE.into())
        } else if scales.unread_for_version.contains(&referenced) {
            // It, or its `CLASS`, is valid and in a version this build
            // does not read, so whether it is a scale is not known; the
            // file is not called damaged for it (#2260).
            FieldglassError::UnsupportedSection(
                "DIMENSION_LIST references an object that is, or whose CLASS attribute \
                 is, in a version this build does not read"
                    .into(),
            )
        } else {
            return Err(FieldglassError::Parse(
                "DIMENSION_LIST references an object that is not a known dimension scale".into(),
            ));
        };
        hold(refusal, &mut not_read);
    }
    match not_read {
        Some(refusal) => Err(refusal),
        None => Ok(names),
    }
}

/// One group as [`group_listing`] reads it: its full path, its user
/// attributes, and, when some were not read, why and which by name.
pub(crate) type ListedGroup = (
    String,
    Vec<Hdf5Attribute>,
    Option<(String, UnreadAttributeNames)>,
);

/// Every group in the file with its attributes (#2059): the root first, as
/// `/`, then each nested group by its full path, in the order the dataset
/// listing descends them.
///
/// Each group's attributes are read as the root's are for
/// [`resolve_with_unread`]: the machinery attributes hidden, dense storage
/// claimed once across the listing, string text held to one budget for the
/// whole listing. One that does not fit, or is damaged, is named beside its
/// group with the brief reason, as the root's are, and the group is listed
/// with the rest. So the root's attributes and note are what
/// [`Hdf5Metadata::global_attributes`] and [`AttributesNotRead::global`] give.
pub(crate) fn group_listing<S: ByteSource + ?Sized>(
    source: &S,
    probe: &Hdf5Probe,
) -> Result<Vec<ListedGroup>, FieldglassError> {
    let groups = group::list_groups(source, probe)?;
    let mut file = ClaimedRanges::default();
    let mut text = HeapText::new(source, probe);
    groups
        .into_iter()
        .map(|(path, address)| {
            let listed = attribute::message_bodies_in(source, address, probe, &mut file)?
                .parse(&mut text)?;
            let unread = listed
                .unread
                .as_ref()
                .map(|unread| (unread.brief_reason(), unread.names()));
            Ok((path, visible_attributes(&listed.attributes), unread))
        })
        .collect()
}

/// Drop the NetCDF-4 machinery attributes, leaving user-facing metadata.
fn visible_attributes(attrs: &[Hdf5Attribute]) -> Vec<Hdf5Attribute> {
    attrs
        .iter()
        .filter(|a| !HIDDEN_ATTRIBUTES.contains(&a.name.as_str()))
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hdf5::dataspace::Dataspace;

    /// Where the collection starts in [`file`], and the address of the one
    /// dimension scale.
    const COLLECTION: u64 = 16;
    const SCALE: u64 = 0x40;

    /// A file holding, at [`COLLECTION`], a global-heap collection whose
    /// object 1 is `object`, then the free-space object.
    fn file(object: &[u8]) -> Vec<u8> {
        let mut file = vec![0; COLLECTION as usize];
        file.extend_from_slice(b"GCOL");
        file.extend_from_slice(&[1, 0, 0, 0]); // version + reserved
        let size_at = file.len();
        file.extend_from_slice(&0u64.to_le_bytes());
        file.extend_from_slice(&1u16.to_le_bytes());
        file.extend_from_slice(&[1, 0, 0, 0, 0, 0]); // reference count + reserved
        file.extend_from_slice(&(object.len() as u64).to_le_bytes());
        file.extend_from_slice(object);
        file.resize(file.len().next_multiple_of(8), 0);
        file.extend_from_slice(&[0; 16]); // free-space object
        let size = (file.len() as u64 - COLLECTION).to_le_bytes();
        file[size_at..size_at + 8].copy_from_slice(&size);
        file
    }

    /// The axes `decode_dimension_list` reads from a rank-1 `DIMENSION_LIST`
    /// whose one heap ID claims `count` references in object 1, in a file
    /// with 4-byte offsets, as `hdf5_sizes_o4_l8.h5` has.
    fn axes(count: u32, object: &[u8]) -> Result<Vec<String>, FieldglassError> {
        axes_in(&file(object), count)
    }

    /// The axes as [`axes`] reads them, from `source`, a [`file`].
    fn axes_in<S: ByteSource + ?Sized>(
        source: &S,
        count: u32,
    ) -> Result<Vec<String>, FieldglassError> {
        axes_at(source, count, 1)
    }

    /// The axes as [`axes_in`] reads them, the heap ID naming object `index`.
    fn axes_at<S: ByteSource + ?Sized>(
        source: &S,
        count: u32,
        index: u32,
    ) -> Result<Vec<String>, FieldglassError> {
        let mut reference = vec![0x17, 0, 0, 0]; // class 7, version 1, object
        reference.extend_from_slice(&8u32.to_le_bytes());
        let mut datatype = vec![0x19, 0, 0, 0]; // class 9, version 1, sequence
        datatype.extend_from_slice(&12u32.to_le_bytes());
        datatype.extend_from_slice(&reference);
        let mut data = count.to_le_bytes().to_vec();
        data.extend_from_slice(&(COLLECTION as u32).to_le_bytes());
        data.extend_from_slice(&index.to_le_bytes());
        let raw = attribute::RawAttribute {
            name: "DIMENSION_LIST".into(),
            datatype_bytes: datatype,
            dataspace: Ok(Dataspace {
                is_scalar: false,
                dims: vec![1],
                max_dims: vec![Some(1)],
            }),
            data,
        };
        let x = DimScale {
            name: "x".into(),
            order: group::BY_NAME,
            length: 1,
            is_unlimited: false,
            dimid: None,
            has_coordinate_values: true,
        };
        let scales = Scales {
            names: HashMap::from([(SCALE, &x)]),
            ..Scales::default()
        };
        decode_dimension_list(
            source,
            &Hdf5Probe::new(0, 4, 8),
            &raw,
            (&[1], &scales),
            &mut global_heap::Collections::per_collection(),
        )
        .and_then(std::convert::identity)
    }

    /// A reference is the reference datatype's size, eight bytes, even where
    /// offsets are four: the address is padded to it. So the object of one
    /// reference is eight bytes, and one of four, the size of an offset, is
    /// refused, as is a count either side of the object's size (#1557).
    #[test]
    fn an_axis_object_is_its_count_of_references_of_the_datatype_size() {
        const WHY: &str = "DIMENSION_LIST axis length does not match its global-heap object";
        let padded = [&SCALE.to_le_bytes()[..4], &[0; 4]].concat();
        assert_eq!(axes(1, &padded).unwrap(), ["x"]);
        let refused = |got: Result<Vec<String>, FieldglassError>| matches!(&got, Err(FieldglassError::Parse(m)) if m == WHY);
        assert!(refused(axes(1, &padded[..4])), "an offset's size");
        assert!(refused(axes(2, &padded)), "a count past the object");
        assert!(refused(axes(1, &padded.repeat(2))), "a count short of it");
        // Damage is reported as damage even on an object past the cap.
        let huge = vec![0; (16 << 20) + 8];
        assert!(refused(axes(1, &huge)), "a count short of a huge object");
    }

    /// The on-disk object index is four bytes and the heap's is two: an ID
    /// whose index does not fit is refused, not wrapped onto object 1.
    #[test]
    fn an_axis_index_past_u16_is_refused_not_wrapped() {
        let padded = [&SCALE.to_le_bytes()[..4], &[0; 4]].concat();
        let file = file(&padded);
        // 0x1_0001 wraps to 1, the object that is there.
        let got = axes_at(file.as_slice(), 1, 0x1_0001);
        assert!(
            matches!(&got, Err(FieldglassError::Parse(m))
                if m == "DIMENSION_LIST global-heap object index exceeds u16"),
            "{got:?}"
        );
    }

    /// Only an axis's first reference is read, not its whole object: many
    /// variables may name one large object, and each read all of it (#1569).
    #[test]
    fn an_axis_reads_only_its_first_reference() {
        const COUNT: usize = 1 << 17;
        let padded = [&SCALE.to_le_bytes()[..4], &[0; 4]].concat();
        let file = file(&padded.repeat(COUNT));
        let source = fieldglass_core::testing::Recording::new(file.as_slice());
        assert_eq!(axes_in(&source, COUNT as u32).unwrap(), ["x"]);
        let largest = source.reads().iter().map(|r| r.len).max().unwrap();
        assert!(largest < 1 << 16, "a {largest}-byte read of a 1 MiB object");
    }

    /// netCDF-C's next dimension id once every scale is read (#2752): an id
    /// raises the counter past it, and a scale without one, or with a
    /// negative one, which `nc4_dim_list_add` treats as none, takes the
    /// counter's number. The order matters when the two mix.
    #[test]
    fn the_next_dimension_id_is_netcdf_c_s() {
        assert_eq!(next_dimension_id([].into_iter()), 0);
        assert_eq!(next_dimension_id([None, None].into_iter()), 2);
        assert_eq!(next_dimension_id([Some(9), None].into_iter()), 11);
        assert_eq!(next_dimension_id([None, Some(0)].into_iter()), 1);
        assert_eq!(next_dimension_id([Some(0), None].into_iter()), 2);
        assert_eq!(next_dimension_id([Some(-3), None].into_iter()), 2);
        assert_eq!(next_dimension_id([Some(i64::MAX)].into_iter()), 1 << 63);
    }

    /// The two orders netCDF-C visits a file's datasets in, in groups that
    /// do not track creation order (#2752).
    #[test]
    fn datasets_are_visited_in_netcdf_c_s_order() {
        let names = ["a", "/g/b", "/g/h/d", "/g/c", "/m/u", "z", "/g/h/a"];
        let children = group::Children::default();
        let sorted = |visit| {
            let mut n = names.to_vec();
            n.sort_by(|a, b| {
                let at = |name| Visited {
                    name,
                    order: group::BY_NAME,
                };
                netcdf_c_order(at(a), at(b), visit, &children)
            });
            n
        };
        assert_eq!(
            sorted(Visit::GroupsFirst),
            ["/g/h/a", "/g/h/d", "/g/b", "/g/c", "/m/u", "a", "z"]
        );
        assert_eq!(
            sorted(Visit::VariablesFirst),
            ["a", "z", "/g/b", "/g/c", "/g/h/a", "/g/h/d", "/m/u"]
        );
        assert_eq!(group_path("a"), "");
        assert_eq!(group_path("/g/h/d"), "/g/h");
    }

    /// A scale-less axis joins the first scale of its length in the order
    /// its group's links were made, and none in a group whose order is not
    /// known, where netCDF-C's choice cannot be rebuilt (#2752).
    #[test]
    fn an_axis_joins_no_scale_in_a_group_of_unknown_order() {
        let scale = |name: &str, order| DimScale {
            name: name.into(),
            order,
            length: 2,
            is_unlimited: false,
            dimid: None,
            has_coordinate_values: true,
        };
        let dataset = |name: &str, order| DatasetInfo {
            address: 0,
            name: name.into(),
            order,
            nc_type: NcType::Float,
            extents: vec![2, 2],
            unlimited_axes: vec![false, false],
            attributes: Vec::new(),
            scale: None,
            dimension_list: None,
        };
        // Made `y` first, as read in creation order.
        let (y, x) = (scale("y", 0), scale("x", 1));
        let (known, unknown) = (dataset("v", 2), dataset("w", group::UNORDERED));
        let mut axes = Invented::default();
        axes.name(&y);
        axes.name(&x);
        assert_eq!(axes.axes_or_named(&known), ["y", "x"]);
        assert_eq!(axes.axes_or_named(&unknown), ["phony_dim_0", "phony_dim_1"]);
    }
}

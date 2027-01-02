//! HDF5 attribute decoder (issue #40, under #33). Decodes Attribute messages
//! (`0x000C`) — name, datatype, dataspace, and value — for an object header,
//! covering both the inline form (messages in the header) and the dense form
//! (Attribute Info message `0x0015` → fractal heap + version-2 B-tree) that
//! `netCDF4` uses once an object has many attributes.
//!
//! The same entry point serves global attributes (pass the root group's object
//! header) and per-dataset attributes. Values are rendered to a display string
//! the same way as the classic NetCDF path.
//!
//! A variable-length string attribute (netCDF-4's `NC_STRING`, and every `str`
//! attribute h5netcdf and h5py write) holds a global-heap ID per element, not
//! its text; `HeapText` reads the text from the global heap (#1549).
//!
//! Reference: HDF5 file format specification version 3, "Attribute Message",
//! "Attribute Info Message", the Datatype Message's variable-length class, and
//! "Global Heap".

use super::Hdf5Probe;
use super::dataspace::{self, Dataspace};
use super::datatype::{self, Datatype, DatatypeClass};
use super::global_heap;
use super::heap::{self, FractalHeap};
use super::object_header::{self, MSG_FLAG_SHARED, read_uint_le};
use super::shared::{self, SharedReads};
use super::source::{
    ClaimedRanges, Cursor, Fields, MAX_METADATA_BYTES, charge_metadata, limit_of, past_limit,
};
use crate::classic;
use fieldglass_core::FieldglassError;
use fieldglass_core::array::{ArrayError, UnreadAttributeNames};
use fieldglass_core::bytes::ByteSource;
use fieldglass_core::error::counted;
use fieldglass_core::quoted;

const MSG_ATTRIBUTE: u16 = 0x000C;
const MSG_ATTRIBUTE_INFO: u16 = 0x0015;

/// Attribute-name B-tree v2 record: the fractal-heap ID comes first, followed
/// by message flags, creation order, and a name hash.
const ATTR_RECORD_HEAP_ID_OFFSET: usize = 0;

/// Where a dense attribute record's message flags are: after its 8-byte heap
/// ID, in both record types (8 and 9).
const ATTR_RECORD_FLAGS_OFFSET: usize = 8;

/// Where a name-index (type 8) attribute record's name hash is: after its
/// heap ID, message flags and 4-byte creation order. The hash is the
/// lookup3 checksum of the attribute's name (III.A.2, "Version 2 B-trees",
/// record type 8: "Hash of Name").
const ATTR_RECORD_NAME_HASH_OFFSET: usize = 13;

/// Attribute message flag bit 0 (versions 2 and 3): the datatype field holds
/// a Shared Message record.
const ATTR_DATATYPE_SHARED: u8 = 0x01;

/// Attribute message flag bit 1 (versions 2 and 3): the dataspace field holds
/// a Shared Message record.
const ATTR_DATASPACE_SHARED: u8 = 0x02;

/// Upper bound on attributes per object — guards a malformed dense count.
/// A limit of this reader: an object may hold more, so passing it is a
/// [`past_limit`] refusal (#2489).
const MAX_ATTRIBUTES: usize = 1 << 20;

/// A decoded HDF5 attribute.
#[derive(Debug, Clone, PartialEq)]
pub struct Hdf5Attribute {
    /// The attribute's link name.
    pub name: String,
    /// The attribute's decoded element type.
    pub(crate) datatype: Datatype,
    /// The attribute's decoded shape.
    pub(crate) dataspace: Dataspace,
    /// Display value: UTF-8 text for strings, comma-separated decimals for
    /// numeric types (matching the classic NetCDF render path). An array of
    /// several strings is its CDL, as `ncdump` prints it: each element quoted,
    /// separated by `", "` (#1549).
    pub value: String,
    /// Every element widened to `f64`, for numeric attributes; empty for
    /// strings. Mirrors the classic [`crate::classic::ClassicAttribute::values`], so
    /// value decode and the CF unpack read numbers rather than the display text.
    pub values: Vec<f64>,
}

impl Hdf5Attribute {
    /// The NetCDF type the attribute's HDF5 datatype maps to. A string reads
    /// as [`NcType::Char`](classic::NcType::Char); [`type_name`](Self::type_name) says whether
    /// netCDF-C calls it `char` or `string`.
    #[must_use]
    pub fn nc_type(&self) -> classic::NcType {
        self.datatype.nc_type
    }

    /// The first element, widened to `f64`: how a scalar such as `_FillValue`
    /// is read. `None` for a string and for an empty value.
    pub fn first_value(&self) -> Option<f64> {
        self.values.first().copied()
    }

    /// The attribute's type as `ncdump` prints it and the Type column shows
    /// it, by netCDF-C's rule (#1570).
    ///
    /// netCDF-C's own type for a string attribute follows its dataspace as
    /// well as its datatype. A variable-length string is `NC_STRING`. A
    /// fixed-length string is `NC_CHAR`, text of its byte length, only when the
    /// dataspace has no dimensions. A fixed-length string with one or more
    /// dimensions is `NC_STRING` too, even with one element or a 1-byte
    /// string. So `string` is reported for a variable-length string and for a
    /// fixed-length one with dimensions, and [`NcType::name`] otherwise.
    ///
    /// The decision is made here, not on the datatype, because the dataspace
    /// belongs to the attribute and the datatype says nothing about it.
    ///
    /// netCDF-C drops an `f2` (half) attribute, so `ncdump` prints nothing for
    /// one; `float16` is this crate's name for it.
    ///
    /// [`NcType::name`]: crate::classic::NcType::name
    #[must_use]
    pub fn type_name(&self) -> &'static str {
        let is_string = self.datatype.class == DatatypeClass::FixedLengthString
            && (self.datatype.variable_length || !self.dataspace.dims.is_empty());
        if is_string {
            "string"
        } else {
            self.datatype.nc_type.name()
        }
    }

    /// Each string the attribute holds, as the file stores it, with no quotes
    /// and no escapes (#1733).
    ///
    /// An array of several strings gives every element in order, where
    /// [`Self::value`] is their CDL on one line. A single string gives that
    /// string, the same text as [`Self::value`], and so does an array read as
    /// its first element only (#1689). An array of no strings, and a numeric
    /// attribute, give none.
    #[must_use]
    pub fn strings(&self) -> Vec<String> {
        let mut all = Vec::new();
        self.each_string(|s| all.push(s));
        all
    }

    /// The first `max` of [`Self::strings`], and how many there are in all:
    /// for a host that shows a bounded number of a list that may hold
    /// millions of empty strings in a small file (#1733).
    #[must_use]
    pub fn strings_prefix(&self, max: usize) -> (Vec<String>, usize) {
        let mut first = Vec::new();
        let mut count = 0usize;
        self.each_string(|s| {
            if count < max {
                first.push(s);
            }
            count += 1;
        });
        (first, count)
    }

    /// Hand each of [`Self::strings`] to `each`, in order.
    fn each_string(&self, mut each: impl FnMut(String)) {
        if self.datatype.class != DatatypeClass::FixedLengthString
            || (!self.dataspace.is_scalar && element_count(&self.dataspace) == 0)
        {
            return;
        }
        if self.is_string_array() && cdl_elements(&self.value, |_| {}) {
            cdl_elements(&self.value, each);
            return;
        }
        each(self.value.clone());
    }

    /// Whether this is an array of more than one string, whose [`Self::value`]
    /// is CDL rather than the text itself.
    ///
    /// Not one read as its first element only because it could not be read
    /// whole (#1689): that one is the first element's text.
    pub(crate) fn is_string_array(&self) -> bool {
        self.datatype.class == DatatypeClass::FixedLengthString
            && !self.datatype.first_element_only
            && element_count(&self.dataspace) > 1
    }
}

/// A raw, undecoded attribute: its name plus the still-encoded datatype message
/// and the value bytes, with only the dataspace decoded. Lets the dimension-scale
/// layer read structured attributes — `DIMENSION_LIST` (vlen of references),
/// `_Netcdf4Dimid` (a scalar int) — that the human [`Hdf5Attribute`] path drops
/// because their datatype class isn't one [`datatype::decode`] maps to `NcType`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RawAttribute {
    /// The attribute's link name.
    pub name: String,
    /// The attribute's datatype message body, undecoded (caller dispatches on
    /// its class — reference, variable-length, fixed-point, …).
    pub datatype_bytes: Vec<u8>,
    /// The attribute's decoded shape — the one message this path does decode,
    /// because the element count is what the caller needs to walk `data`.
    /// A dataspace that does not parse is the parse error's text: damage to
    /// this attribute, for the caller to refuse it with, rather than to the
    /// object that carries it (#2323).
    pub dataspace: Result<Dataspace, String>,
    /// The attribute's raw value bytes.
    pub data: Vec<u8>,
}

#[cfg(test)]
/// List the attributes attached to the object header at `object_header_address`,
/// sorted by name. Works for the root group (global attributes) and datasets.
///
/// An attribute that cannot be read does not fail the listing: it is
/// skipped, and the rest are returned. 0.6.0 skipped one whose datatype this
/// reader does not decode, one it could not parse, and one past the cap on
/// one heap object (#997), and still does. This version also reads
/// variable-length string attributes, which 0.6.0 skipped, so it skips two
/// more kinds, both of them strings 0.6.0 did not list: one whose text does
/// not fit in the 16 MiB one listing keeps (#1556), and one whose
/// global-heap reference is damaged (#1569). An array of two or more
/// fixed-length strings that cannot be read whole, its text past that
/// budget or its data short, is kept as its first element, as 0.6.0 read
/// every such array.
///
/// [`list_attributes_with_unread`] returns the same list and says which
/// attributes were skipped or read in part, and why. A caller that shows the
/// list should call it, so that a missing `units` or `calendar` is not
/// taken for an absent one.
///
/// The listing reads the text of variable-length strings from the file's
/// global heap, which 0.6.0 did not. Over a remote source that is more range
/// reads, and a failed read there fails the call, as any failed read of the
/// source does (#707).
///
/// # Errors
///
/// Fails when the object's header or attribute storage does not parse, or
/// a read of the source fails.
pub(crate) fn list_attributes<S: ByteSource + ?Sized>(
    source: &S,
    object_header_address: u64,
    probe: &Hdf5Probe,
) -> Result<Vec<Hdf5Attribute>, FieldglassError> {
    list_attributes_with_unread(source, object_header_address, probe).map(|(attrs, _)| attrs)
}

#[cfg(test)]
/// [`list_attributes`], with what it skipped or read in part: the same
/// listing, and beside it an [`UnreadAttributes`], or `None` when nothing
/// that this reader shows was left out (#1689).
///
/// [`UnreadAttributes`] names every attribute it can: each string skipped
/// for the text budget or a damaged global-heap reference, and each array of
/// fixed-length strings kept as its first element. A dense attribute message
/// past the cap on one heap object is counted rather than named, since its
/// name is in the part not read. An attribute whose datatype this reader
/// does not decode, such as a `DIMENSION_LIST`, is not named, as it is not
/// shown either.
///
/// # Errors
///
/// As [`list_attributes`].
pub(crate) fn list_attributes_with_unread<S: ByteSource + ?Sized>(
    source: &S,
    object_header_address: u64,
    probe: &Hdf5Probe,
) -> Result<(Vec<Hdf5Attribute>, Option<UnreadAttributes>), FieldglassError> {
    let mut file = ClaimedRanges::default();
    let mut bodies = message_bodies_in(source, object_header_address, probe, &mut file)?;
    let Listed { attributes, unread } = bodies.parse(&mut HeapText::new(source, probe))?;
    Ok((attributes, unread.map(|unread| unread.notes(false))))
}

/// The numeric attributes named in `names` on the object header at
/// `object_header_address`, as [`list_attributes`] lists them less every
/// string held in the global heap but `_Unsigned`, `_FillValue` and
/// `missing_value`. For a value decode, which reads only numbers
/// (`_FillValue`, `missing_value`, the valid range), that flag (#2550), and
/// a sentinel stated as text, which it masks as core's CF rule reads it
/// (#2719), so it reads no global heap for text it would not use.
///
/// An attribute of another name is passed over as [`message_bodies_named_in`]
/// passes it over (#2615): one in dense storage before its message is read,
/// by the name hash its index record holds, so a decode loads no heap block
/// for it.
pub(crate) fn list_numeric_attributes<S: ByteSource + ?Sized>(
    source: &S,
    object_header_address: u64,
    probe: &Hdf5Probe,
    names: &'static [&'static str],
) -> Result<Vec<Hdf5Attribute>, FieldglassError> {
    let mut file = ClaimedRanges::default();
    let only = Bodies {
        only: Some(names),
        ..Bodies::default()
    };
    let mut bodies = bodies_in(source, object_header_address, probe, &mut file, only)?;
    // Only a string can pass the text budget or be damaged in the global
    // heap, and a value decode reads only the strings `VLEN_TEXT_READ`
    // names. One of those whose heap reference is damaged is dropped here
    // as in the full listing, which reports it; any other string left out
    // is one the decode would not use. A dense message past the cap on one
    // heap object is the exception, and the full listing reports it: the
    // view names it beside its variable (#1569, #1681).
    Ok(bodies
        .parse(&mut HeapText::numbers_only(source, probe))?
        .attributes)
}

/// One object's attributes as [`parse_bodies`] lists them: the ones it read,
/// and the ones a listing cap left out.
#[derive(Debug)]
pub(crate) struct Listed {
    /// The attributes read, sorted by name.
    pub(crate) attributes: Vec<Hdf5Attribute>,
    /// The attributes a listing cap left out, if any.
    pub(crate) unread: Option<Unread>,
}

/// The attributes of one object that a listing cap left out (#1556), named
/// under each refusal they met.
///
/// A cap, unlike a datatype this reader does not decode, leaves out
/// attributes that are fine, such as a `calendar` the text budget has no
/// room left for. Left out without a word, a non-standard calendar read as
/// absent and its times as Gregorian (#1033).
///
/// One object can meet more than one cap: a string past the text budget and
/// another past the global-heap object budget, or a heap object larger than
/// any one listing reads. Each attribute is named with its own refusal
/// (#1568), so the report does not blame one cap for what another cut.
///
/// A string attribute whose global-heap reference is damaged is named here
/// too (#1569), under a refusal of its own that says the file is at fault: a
/// `calendar` lost that way dated `noleap` times as Gregorian just as one
/// past a cap did. So is a dense attribute message past the cap on one heap
/// object (#997), which is counted rather than named: its name is in the
/// part not read.
///
/// An array of fixed-length strings that cannot be read whole, past the
/// text budget or with less data than its elements need, is kept as its
/// first element, as 0.6.0 read every such array, and named here as read
/// in part (#1689).
#[derive(Debug)]
pub(crate) struct Unread {
    /// Each distinct refusal, in the order first met, with the attributes
    /// it left out.
    cuts: Vec<Cut>,
}

/// The attributes one refusal left out of an object: names sorted once the
/// listing is done.
#[derive(Debug)]
struct Cut {
    refusal: Refusal,
    /// Whether the attributes were kept as their first element rather than
    /// left out.
    partial: bool,
    names: Vec<String>,
    /// Attributes left out whose names were not read.
    unnamed: usize,
}

/// Why attributes were left out of a listing.
#[derive(Debug)]
enum Refusal {
    /// A listing cap (ADR-0016 decision 4): the attributes are past a limit
    /// of this reader. Its error says whether the file is fine or, for a
    /// size the file's own fields set, may be fine or damaged (#2472).
    Cap(FieldglassError),
    /// Each string's text cannot be read for certain: its global-heap ID
    /// names no object, one that two objects carry (#1557), or one of
    /// another length, or the IDs inline in the message are malformed. The
    /// error is the first one met.
    Damaged(FieldglassError),
    /// The attribute message's version, or its datatype message's, is one
    /// this build does not read (#1061): 0, which no edition defines, or one
    /// above the newest. The error says which.
    Version(FieldglassError),
    /// The attribute message, or its datatype or dataspace, is shared, and
    /// the message the Shared Message record names could not be read
    /// (#2290): the record or what it names is damaged, or the record is of
    /// a kind this build does not read. The error says which.
    Shared(FieldglassError),
    /// The attribute's dataspace does not parse (#2323): its shape, so the
    /// count of its values, is not known. The error says why.
    Shape(FieldglassError),
    /// Another part of the attribute message does not parse (#2331): the
    /// message's own layout, its datatype, or its value. The error says why.
    Record(Part, FieldglassError),
}

/// The part of an attribute message that does not parse, for
/// [`Refusal::Record`] (#2331).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Part {
    /// The message's own layout: a name, datatype or dataspace that runs
    /// past its end.
    Message,
    /// The datatype.
    Type,
    /// The value: fewer bytes than its datatype and dataspace call for.
    Value,
}

impl Part {
    /// What an attribute is called whose part this is damaged, before the
    /// parse error that says why.
    fn damaged(self) -> &'static str {
        match self {
            Self::Message => "the file's record of the attribute is damaged",
            Self::Type => "the file's record of the attribute's type is damaged",
            Self::Value => "the file's record of the attribute's value is damaged",
        }
    }
}

impl Refusal {
    /// Whether `other` says the same thing, so the attributes it left out
    /// join this one's.
    fn same(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Cap(a), Self::Cap(b)) => same_refusal(a, b),
            // Each damaged reference has its own detail, the object index
            // among it; one line for all of them keeps an object with a
            // million damaged attributes to one comparison each.
            (Self::Damaged(_), Self::Damaged(_)) | (Self::Shape(_), Self::Shape(_)) => true,
            (Self::Record(a, _), Self::Record(b, _)) => a == b,
            // One line for each distinct text, so version 0 and version 9
            // are told apart.
            (Self::Version(a), Self::Version(b)) => a.to_string() == b.to_string(),
            // Damage under one line, as above, since its detail names
            // addresses; anything else by its text, which has none.
            (Self::Shared(FieldglassError::Parse(_)), Self::Shared(FieldglassError::Parse(_))) => {
                true
            }
            (Self::Shared(a), Self::Shared(b)) => a.to_string() == b.to_string(),
            _ => false,
        }
    }

    /// Whether [`Self::same`] joins this refusal with every other of its
    /// kind, whatever their errors say: a damaged string, shape, shared
    /// message, or other part of the message. Every other kind is joined
    /// only with one that says the same. Kept in step with [`Self::same`].
    fn joins_any_detail(&self) -> bool {
        matches!(
            self,
            Self::Damaged(_)
                | Self::Shape(_)
                | Self::Record(..)
                | Self::Shared(FieldglassError::Parse(_))
        )
    }
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Cap(err) => write!(f, "{err}"),
            // The reader's own wording, without the error kind's prefix. A
            // version the format does not define is damage, and says so.
            Self::Version(FieldglassError::Parse(message)) => {
                write!(f, "{DAMAGED_VERSION} ({message})")
            }
            Self::Version(FieldglassError::UnsupportedSection(message)) => write!(f, "{message}"),
            Self::Version(err) => write!(f, "{err}"),
            Self::Shared(FieldglassError::Parse(message)) => {
                write!(f, "{SHARED_DAMAGED} ({message})")
            }
            Self::Shared(FieldglassError::UnsupportedSection(message)) => write!(f, "{message}"),
            Self::Shared(err) => write!(f, "{err}"),
            // Neutral on where: the IDs inline in the attribute message, or
            // the global-heap objects they name. The error says which.
            Self::Damaged(err) => write!(f, "{DAMAGED} ({err})"),
            Self::Shape(err) => write!(f, "{SHAPE_DAMAGED} ({err})"),
            Self::Record(part, err) => write!(f, "{} ({err})", part.damaged()),
        }
    }
}

/// What an attribute whose version no edition defines is called, before the
/// version that says which (#1061, #1604).
const DAMAGED_VERSION: &str = "the file's record of the attribute's version is damaged";

/// What a damaged string entry is called, before the parse error that says
/// where (#1569, #1604).
const DAMAGED: &str = "the file's record of the text is damaged";

/// What an attribute is called whose shared message could not be read
/// through for damage, before the parse error that says where (#2290).
const SHARED_DAMAGED: &str = "the file's record of a message the attribute shares is damaged";

/// What an attribute is called whose dataspace does not parse, before the
/// parse error that says why (#2323).
const SHAPE_DAMAGED: &str = "the file's record of the attribute's shape is damaged";

/// How many of the unread attributes [`Cut::reason`] names before it counts
/// the rest.
const NAMED_UNREAD: usize = 8;

impl Unread {
    /// Name `name` as left out by `refusal`, or kept as its first element
    /// when `partial`, beside the others that refusal treated the same way.
    /// `None` counts an attribute whose name was not read.
    fn push(&mut self, name: Option<String>, refusal: Refusal, partial: bool) {
        let at = match self
            .cuts
            .iter()
            .position(|cut| cut.partial == partial && cut.refusal.same(&refusal))
        {
            Some(at) => at,
            None => {
                self.cuts.push(Cut {
                    refusal,
                    partial,
                    names: Vec::new(),
                    unnamed: 0,
                });
                self.cuts.len() - 1
            }
        };
        let cut = &mut self.cuts[at];
        match name {
            Some(name) => cut.names.push(name),
            None => cut.unnamed += 1,
        }
    }

    /// Why the object's description is incomplete, naming what it lacks
    /// under each refusal, in the order the refusals were met, with the
    /// parse error behind a damaged entry: what the tests pin, so they tell
    /// one kind of damage from another. No object is left out for its
    /// attributes any more (#1681), so the note any caller shows is
    /// [`Self::brief_reason`].
    #[cfg(test)]
    pub(crate) fn reason(&self) -> String {
        self.notes(true).to_string()
    }

    /// Why the object's description is incomplete, for a reader of the file
    /// rather than of its bytes (#1604): a damaged entry says it is damaged,
    /// without the parse error
    /// that says where, which names offsets and heap objects. The note on a
    /// variable, and on the global attributes, is this one.
    pub(crate) fn brief_reason(&self) -> String {
        self.notes(false).to_string()
    }

    /// Whether the attribute `name` may have been left out for a message or
    /// datatype version above the newest this build reads: valid, and not
    /// read (#2260). So it is when `name` is named under that refusal, or
    /// when the refusal left out an attribute whose own message version kept
    /// its name unread. A version no edition defines is damage, and not this.
    pub(crate) fn may_lack_for_newer_version(&self, name: &str) -> bool {
        self.cuts.iter().any(|cut| {
            !cut.partial
                && matches!(
                    cut.refusal,
                    Refusal::Version(FieldglassError::UnsupportedSection(_))
                )
                && (cut.unnamed > 0 || cut.names.iter().any(|n| n == name))
        })
    }

    /// Whether the attribute `name` may have been left out for a reason that
    /// is not damage to the file and not a newer version: a listing cap, or a
    /// shared message of a kind this build does not read (#2273). Named
    /// under such a refusal, or left out unnamed by one, it may be there.
    pub(crate) fn may_lack_unread(&self, name: &str) -> bool {
        self.cuts.iter().any(|cut| {
            !cut.partial
                && matches!(
                    cut.refusal,
                    Refusal::Cap(_) | Refusal::Shared(FieldglassError::UnsupportedSection(_))
                )
                && (cut.unnamed > 0 || cut.names.iter().any(|n| n == name))
        })
    }

    /// The names alone, for a caller that decides from them (#1687): those
    /// left out, those kept in part, and the count of unnamed ones, without
    /// the refusals.
    pub(crate) fn names(&self) -> UnreadAttributeNames {
        let (mut left_out, mut read_in_part) = (Vec::new(), Vec::new());
        for cut in &self.cuts {
            let into = if cut.partial {
                &mut read_in_part
            } else {
                &mut left_out
            };
            into.extend(cut.names.iter().cloned());
        }
        let unnamed = self.cuts.iter().map(|cut| cut.unnamed).sum();
        UnreadAttributeNames::new(left_out, read_in_part, unnamed)
    }

    /// What was not read, for a caller: every name, the count of unnamed
    /// ones, and each refusal's text, with the parse error behind a damaged
    /// entry when `detail`.
    ///
    /// A damaged string, shape or shared message joins every other of its
    /// kind under one line, whatever its parse error ([`Refusal::same`]).
    /// That line keeps only the first one's error, so it gives the error
    /// only when it holds one attribute: given for two, it would give one
    /// attribute's reason for the other (#2340).
    pub(crate) fn notes(&self, detail: bool) -> UnreadAttributes {
        let cuts = self
            .cuts
            .iter()
            .map(|cut| {
                let one = cut.names.len() + cut.unnamed == 1;
                let detail = detail && (one || !cut.refusal.joins_any_detail());
                UnreadCut {
                    names: cut.names.clone(),
                    unnamed: cut.unnamed,
                    partial: cut.partial,
                    refusal: match &cut.refusal {
                        Refusal::Damaged(_) if !detail => DAMAGED.to_string(),
                        Refusal::Shape(_) if !detail => SHAPE_DAMAGED.to_string(),
                        Refusal::Record(part, _) if !detail => part.damaged().to_string(),
                        Refusal::Version(FieldglassError::Parse(_)) if !detail => {
                            DAMAGED_VERSION.to_string()
                        }
                        Refusal::Shared(FieldglassError::Parse(_)) if !detail => {
                            SHARED_DAMAGED.to_string()
                        }
                        refusal => refusal.to_string(),
                    },
                }
            })
            .collect();
        UnreadAttributes { cuts }
    }
}

/// The attributes of one object that a listing read only in part or not at
/// all, named with why (#1689): what a listing returns beside the attributes
/// it read.
///
/// Its [`Display`](std::fmt::Display) is the note
/// [`crate::AttributesNotRead`] gives for a variable or the global
/// attributes, which names at most eight attributes under each refusal and
/// counts the rest. [`Self::names`] has every name.
///
/// These leave an attribute out: string text past the 16 MiB one listing
/// keeps (#1556), a string whose global-heap reference is damaged (#1569), a
/// message or datatype version this build does not read (#1061), a shared
/// message that could not be read through (#2290), a dataspace that does
/// not parse (#2323), a message, datatype or value that does not parse
/// (#2331), and a dense attribute message past the cap on one heap object
/// (#997). That last one's
/// name is in the part not read, so it is counted by [`Self::unnamed`]
/// rather than named, as is a whole attribute message shared from elsewhere
/// that could not be read. An array of two or more
/// fixed-length strings that cannot be read whole, past the text budget or
/// with less data than its elements need, is kept as its first element, the
/// text 0.6.0 read for it, and named in [`Self::read_in_part`]. An attribute
/// whose datatype this reader does not decode, such as a `DIMENSION_LIST`,
/// is not named, as it is not shown either.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub(crate) struct UnreadAttributes {
    /// Each refusal, in the order first met, with what it cut.
    cuts: Vec<UnreadCut>,
}

/// The attributes one refusal cut, as [`UnreadAttributes`] keeps them.
#[derive(Debug, Clone, PartialEq, Eq)]
struct UnreadCut {
    /// The names, sorted.
    names: Vec<String>,
    /// Attributes whose names were not read.
    unnamed: usize,
    /// Whether they were kept as their first element rather than left out.
    partial: bool,
    /// The refusal, as the note says it.
    refusal: String,
}

impl UnreadAttributes {
    #[cfg(test)]
    /// Every attribute named, left out or read in part, sorted by name
    /// within each refusal, in the order the refusals were met. Not capped:
    /// the note names eight per refusal, this all of them.
    pub(crate) fn names(&self) -> impl Iterator<Item = &str> + '_ {
        self.cuts
            .iter()
            .flat_map(|cut| cut.names.iter().map(String::as_str))
    }

    #[cfg(test)]
    /// The attributes kept as their first element only: arrays of
    /// fixed-length strings that could not be read whole. A subset of
    /// [`Self::names`].
    pub(crate) fn read_in_part(&self) -> impl Iterator<Item = &str> + '_ {
        self.cuts
            .iter()
            .filter(|cut| cut.partial)
            .flat_map(|cut| cut.names.iter().map(String::as_str))
    }

    #[cfg(test)]
    /// How many attributes were left out whose names were not read: dense
    /// attribute messages past the cap on one heap object.
    pub(crate) fn unnamed(&self) -> usize {
        self.cuts.iter().map(|cut| cut.unnamed).sum()
    }
}

impl std::fmt::Display for UnreadAttributes {
    /// The refusals joined by `; `, ending in exactly one period whatever
    /// their order (#1677): each refusal has the period it may end in taken
    /// off, so none sits before a `; ` or doubles, and one closes the note.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        for (i, cut) in self.cuts.iter().enumerate() {
            if i > 0 {
                f.write_str("; ")?;
            }
            let text = cut.to_string();
            f.write_str(without_period(&text))?;
        }
        if !self.cuts.is_empty() {
            f.write_str(".")?;
        }
        Ok(())
    }
}

/// `text` without the one period it may end a sentence with (#1677). A note
/// is joined to another with `; ` or `. ` and closed with a period, so a
/// part never brings its own.
pub(crate) fn without_period(text: &str) -> &str {
    text.strip_suffix('.').unwrap_or(text)
}

/// Whether `a` and `b` say the same thing: two refusals by one cap name what
/// it counts and its limit, and nothing about the attribute. Compared by
/// those fields, not by the text, since an object can have a million
/// attributes left out.
fn same_refusal(a: &FieldglassError, b: &FieldglassError) -> bool {
    match (a, b) {
        (
            FieldglassError::Array(ArrayError::ListingTooLarge { what, limit }),
            FieldglassError::Array(ArrayError::ListingTooLarge {
                what: other,
                limit: other_limit,
            }),
        ) => what == other && limit == other_limit,
        _ => match (limit_of(a), limit_of(b)) {
            (Some(a), Some(b)) => a == b,
            _ => a.to_string() == b.to_string(),
        },
    }
}

impl std::fmt::Display for UnreadCut {
    /// The attributes this refusal cut, and the refusal.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let shown: Vec<String> = self
            .names
            .iter()
            .take(NAMED_UNREAD)
            .map(|n| quoted(n))
            .collect();
        let total = self.names.len() + self.unnamed;
        let more = total - shown.len();
        let noun = if total == 1 {
            "attribute"
        } else {
            "attributes"
        };
        let names = match (shown.is_empty(), more) {
            // Only unnamed ones: say how many.
            (true, _) if total == 1 => "an attribute".to_string(),
            (true, _) => format!("{total} {noun}"),
            (false, 0) => format!("{noun} {}", shown.join(", ")),
            (false, more) => format!("{noun} {} and {more} more", shown.join(", ")),
        };
        let what = if self.partial {
            "read as the first element only"
        } else {
            "not read"
        };
        write!(f, "{names} {what}: {}", self.refusal)
    }
}

/// The attributes in an object's message bodies, sorted by name: what
/// [`list_attributes`] returns once [`message_bodies_in`] has read them. A
/// variable-length string's text is read through `heap`, which a listing of
/// many objects shares.
pub(crate) fn parse_bodies<S: ByteSource + ?Sized>(
    bodies: &[Vec<u8>],
    heap: &mut HeapText<'_, S>,
) -> Result<Listed, FieldglassError> {
    let length_size = heap.length_size;
    let mut attrs = Vec::new();
    let mut unread: Option<Unread> = None;
    // An attribute we can't show — one whose datatype we don't decode (e.g. a
    // NetCDF-4 `DIMENSION_LIST`, which is a variable-length sequence), or a
    // malformed one, such as a string whose global-heap ID points nowhere —
    // is left out rather than failing the whole list, so the rest of an
    // object's attributes, and its value decode, still come through. A
    // failed read of the source is not the file's fault and is not skipped.
    //
    // One past a listing cap is skipped too, but named in `unread` (#1556):
    // it is an attribute that is fine, which the caller has to say is
    // missing. So is a string whose global-heap reference is damaged
    // (#1569): it is an attribute the file has, such as a `calendar`, and
    // dropped without a word it read as absent. So is one whose dataspace
    // does not parse, or is in a newer version (#2323), and one whose
    // message, datatype or value does not parse (#2331).
    //
    // An array of fixed-length strings not read whole is kept as its first
    // element, as 0.6.0 read it, and named as read in part (#1689).
    for body in bodies {
        let (refusal, partial) =
            match heap.kept_only(|heap| parse_attribute_message(body, length_size, heap)) {
                Ok((attr, None)) => {
                    push_attribute(&mut attrs, attr)?;
                    continue;
                }
                Ok((attr, Some(refusal))) => {
                    let name = attr.name.clone();
                    push_attribute(&mut attrs, attr)?;
                    unread
                        .get_or_insert_with(|| Unread { cuts: Vec::new() })
                        .push(Some(name), refusal, true);
                    continue;
                }
                Err(NotRead::Io(err)) => return Err(err),
                Err(NotRead::Skipped) => continue,
                Err(NotRead::Refused(err)) => (Refusal::Cap(err), false),
                Err(NotRead::Damaged(err)) => (Refusal::Damaged(err), false),
                Err(NotRead::Shape(err)) => (Refusal::Shape(err), false),
                Err(NotRead::Record(part, err)) => (Refusal::Record(part, err), false),
                Err(NotRead::Version(err)) => (Refusal::Version(err), false),
                Err(NotRead::Shared(err)) => (Refusal::Shared(err), false),
            };
        // The message split before its text was read, so it splits again. A
        // message whose own version is refused does not split, so its name is
        // not known and it is counted unnamed. One that does not split for
        // damage after its name is named (#2331).
        let name = split_attribute_message(body)
            .ok()
            .map(|split| split.name)
            .or_else(|| name_before_damage(body));
        unread
            .get_or_insert_with(|| Unread { cuts: Vec::new() })
            .push(name, refusal, partial);
    }
    attrs.sort_by(|a, b| a.name.cmp(&b.name));
    if let Some(unread) = &mut unread {
        for cut in &mut unread.cuts {
            cut.names.sort();
        }
    }
    Ok(Listed {
        attributes: attrs,
        unread,
    })
}

/// Why [`parse_attribute_message`] did not return an attribute, which decides
/// what [`parse_bodies`] says about it.
#[derive(Debug)]
enum NotRead {
    /// Left out without a word: a datatype the listing does not show, such
    /// as a `DIMENSION_LIST`, a valid null dataspace, which holds no value,
    /// or text in a listing of numbers only.
    Skipped,
    /// A string whose global-heap reference is damaged: the attribute is
    /// named as left out, and the file blamed (#1569).
    Damaged(FieldglassError),
    /// A dataspace that does not parse: the attribute is named as left out,
    /// and the file blamed (#2323).
    Shape(FieldglassError),
    /// Another part of the message that does not parse, its datatype among
    /// them: the attribute is named as left out, and the file blamed
    /// (#2331).
    Record(Part, FieldglassError),
    /// A listing cap: the attribute is named as left out, and the file is
    /// fine (#1556).
    Refused(FieldglassError),
    /// A message or datatype version this build does not read: the
    /// attribute is named as left out, with the version error as the reason
    /// (#1061).
    Version(FieldglassError),
    /// A shared message that could not be read through: the attribute is
    /// named as left out when its name is known, with the error as the
    /// reason (#2290).
    Shared(FieldglassError),
    /// A failure of the source ([`FieldglassError::is_source_failure`]),
    /// which is not the file's fault: the listing fails.
    Io(FieldglassError),
}

impl NotRead {
    /// An error met reading through a shared message (#2290): a source that
    /// failed fails the listing, a cap is a cap, and anything else is the
    /// shared message's.
    fn in_shared(err: FieldglassError) -> Self {
        match err {
            err if err.is_source_failure() => err.into(),
            FieldglassError::Array(
                ArrayError::ListingTooLarge { .. } | ArrayError::ListingMayBeTooLarge { .. },
            ) => err.into(),
            other => Self::Shared(other),
        }
    }

    /// An error met reading a string's text from the global heap: one the
    /// file is at fault for is damage there.
    fn in_heap(err: FieldglassError) -> Self {
        match err {
            FieldglassError::Parse(_) => Self::Damaged(err),
            // A global heap collection of a newer edition: valid, so named
            // as not read with that reason, not dropped (#1061, #1569).
            FieldglassError::UnsupportedSection(_) => Self::Version(err),
            other => other.into(),
        }
    }

    /// An error met decoding the attribute's dataspace (#2323): damage is
    /// the attribute's shape, and named. A version above the newest is
    /// named as not read, as an attribute message's own version is (#1061).
    /// Anything else, the null dataspace among it, which holds no value, is
    /// skipped as before.
    fn in_dataspace(err: FieldglassError) -> Self {
        match err {
            FieldglassError::Parse(_) => Self::Shape(err),
            err if super::is_newer_version(&err) => Self::Version(err),
            other => other.into(),
        }
    }

    /// An error met reading `part` of the message (#2331): damage is named
    /// as that part's. Anything else is as before: a datatype this listing
    /// does not show, such as a `DIMENSION_LIST`'s, is skipped without a
    /// word, and a failed read of the source fails the listing.
    fn in_part(part: Part) -> impl FnOnce(FieldglassError) -> Self {
        move |err| match err {
            FieldglassError::Parse(_) => Self::Record(part, err),
            other => other.into(),
        }
    }

    /// The error, for a test; a skipped attribute keeps none, so it gets a
    /// stand-in.
    #[cfg(test)]
    fn into_error(self) -> FieldglassError {
        match self {
            Self::Skipped => FieldglassError::UnsupportedSection("attribute skipped".into()),
            Self::Damaged(err)
            | Self::Shape(err)
            | Self::Record(_, err)
            | Self::Refused(err)
            | Self::Version(err)
            | Self::Shared(err)
            | Self::Io(err) => err,
        }
    }
}

impl From<FieldglassError> for NotRead {
    fn from(err: FieldglassError) -> Self {
        match err {
            // A source that failed, served short, was never given the bytes
            // or was canceled is not the file's fault, and a host retries it
            // (#707, #2493): the listing fails rather than leave the
            // attribute out as if the file lacked it.
            err if err.is_source_failure() => Self::Io(err),
            FieldglassError::Array(
                ArrayError::ListingTooLarge { .. } | ArrayError::ListingMayBeTooLarge { .. },
            ) => Self::Refused(err),
            _ => Self::Skipped,
        }
    }
}

/// An object's attribute messages, as [`message_bodies_in`] reads them.
#[derive(Debug, Default)]
pub(crate) struct Bodies {
    /// Each attribute message read.
    pub(crate) messages: Vec<Vec<u8>>,
    /// The cap each dense attribute message past the cap on one heap object
    /// met (#997), as the `what` and `limit` of its `ListingMayBeTooLarge`. Its
    /// name is in the part not read.
    past_cap: Vec<(&'static str, u64)>,
    /// Each attribute message that shares a message which could not be read
    /// through (#2290), with its name when that was read, and why. Taken by
    /// [`Self::parse`].
    unshared: Vec<(Option<String>, Refusal)>,
    /// The only attributes kept, when not every one is wanted (#2273). A
    /// message whose name is read and not among them is passed over before
    /// any message it shares is read through, so it costs the listing
    /// nothing. A dense one whose name hash is none of theirs is passed
    /// over before its message is read (#2615). One whose name is not known
    /// until it is read, a whole shared attribute message in the header, or
    /// a dense one whose hash is one of theirs, is read and then kept only
    /// if named.
    only: Option<&'static [&'static str]>,
}

/// What [`charge_metadata`] counts for the shared messages the attributes of
/// one listing read through (#2290), against `MAX_METADATA_BYTES`. The count
/// is kept in the listing's [`ClaimedRanges`], so it spans every object the
/// listing reads.
///
/// Many attributes may share one message, which is what sharing is for, so
/// the message is read once for each, and a file of many small records
/// naming one large message would otherwise cost that message's size per
/// record: 25,000 attributes of one 60 KB committed type are 1.5 GB to read
/// and parse from a 1.4 MB file. Past the cap the rest are named as not
/// read, without a read.
const SHARED_BYTES: &str = "bytes of HDF5 shared messages one listing's attributes read";

impl Bodies {
    /// The attributes these messages hold, as [`parse_bodies`] lists them,
    /// with each message past the heap-object cap counted among the unread
    /// (#1569), and each left out for a shared message named among them.
    ///
    /// The attributes left out for a shared message (#2290) are taken out,
    /// so a second parse does not name them.
    pub(crate) fn parse<S: ByteSource + ?Sized>(
        &mut self,
        heap: &mut HeapText<'_, S>,
    ) -> Result<Listed, FieldglassError> {
        let mut listed = parse_bodies(&self.messages, heap)?;
        if !self.unshared.is_empty() {
            let unread = listed
                .unread
                .get_or_insert_with(|| Unread { cuts: Vec::new() });
            for (name, refusal) in std::mem::take(&mut self.unshared) {
                unread.push(name, refusal, false);
            }
            for cut in &mut unread.cuts {
                cut.names.sort();
            }
        }
        for &(what, limit) in &self.past_cap {
            listed
                .unread
                .get_or_insert_with(|| Unread { cuts: Vec::new() })
                .push(None, Refusal::Cap(past_limit(what, limit)), false);
        }
        Ok(listed)
    }
}

/// What [`charge_metadata`] counts for the string attribute text one listing
/// keeps, against `MAX_METADATA_BYTES`: the variable-length strings it reads
/// from the global heap, and the CDL of every string array.
///
/// Each global-heap object is held to that cap by itself when it is read; this
/// bounds them together. The text is kept, and a reference is 16 bytes, so
/// without it a small file whose every attribute refers to one large heap
/// object would cost that object's size per attribute. A string array's CDL
/// can be several times the array, its escapes and quotes included.
const TEXT_BYTES: &str = "bytes of HDF5 string attribute text in one listing";

/// What [`HeapText::read`] counts: the string bytes one listing reads from
/// the global heap, against [`MAX_TEXT_READ`].
const TEXT_READ_BYTES: &str = "bytes of HDF5 string attribute text read from the global heap";

/// The most string bytes one listing reads from the global heap: four times
/// the text it keeps (#1569).
///
/// Each string is charged to the text budget before it is read, so a
/// listing reads past the text it keeps only for an attribute left out
/// after some of its text was read: an array whose later string does not
/// fit, or text that grows past the budget as U+FFFD or CDL. Such an
/// attribute is refunded what it charged (#1568), so the next one like it
/// can read as much again, and without this a file of many of them reads
/// the same large object once for each.
///
/// Why four: each attribute left out this way reads less than the text
/// budget, so four budgets leave room for at least three whole budgets of
/// text read and then left out on top of the text kept. A file meets that
/// only by referring again and again to strings that do not fit, which a
/// file written to be read does not do. Eight would admit no file four
/// refuses, and would double what a hostile file costs over a range source.
///
/// The bound is per [`HeapText`], so per resolution, not per file: a host
/// that resolves a file more than once pays it each time (the napi handle
/// resolves about twice per open, and `decode_variable_physical` resolves
/// again). And the counter is shared and never refunded, with the global
/// attributes read first: a file whose globals spend it reading text that is
/// then left out leaves every variable's strings refused, and each such
/// variable listed without them and named with the loss (#1681). That is the
/// cost a hostile file can impose
/// with the counter, and a bounded one; without it, it imposed unbounded
/// reads.
const MAX_TEXT_READ: u64 = 4 * MAX_METADATA_BYTES;

/// The variable-length string attributes a listing of numbers only reads:
/// `_Unsigned`, which says how a value decode reads the numbers (#2550), and
/// `_FillValue` and `missing_value`, which a decode masks as the number their
/// text holds, as core's CF rule reads them (#2719).
const VLEN_TEXT_READ: [&str; 3] = ["_Unsigned", "_FillValue", "missing_value"];

/// Reads the text of variable-length string attributes from the global heap
/// (#1549), for every object one listing reads attributes from.
///
/// On disk each element of such an attribute is a global-heap ID: a 4-byte
/// length (the string's length in bytes), the collection's address and a
/// 4-byte object index. The collections are scanned through one
/// [`global_heap::Collections`], so attributes that share one (libhdf5 puts
/// new strings in a collection with room, so one file's strings share a few)
/// scan it once, however many objects refer into it (#921).
pub(crate) struct HeapText<'a, S: ?Sized> {
    source: &'a S,
    offset_size: u8,
    length_size: u8,
    /// `false` for a listing that wants only numbers: a string's text is then
    /// not read, and the attribute is left out, unless it is one
    /// [`VLEN_TEXT_READ`] names.
    reads_text: bool,
    collections: global_heap::Collections,
    /// Text bytes charged so far, against [`TEXT_BYTES`]; never more than
    /// the budget. An attribute left out is refunded what it charged (see
    /// [`Self::kept_only`]). The text of an attribute that was read stays
    /// charged even when its object is left out afterwards, such as a
    /// variable a cap cut, so the count can be higher than the text shown,
    /// never lower.
    kept: u64,
    /// String bytes read from the global heap so far, against
    /// [`MAX_TEXT_READ`]; never more than that. Refunds do not touch it:
    /// what was read stays read (#1569).
    read: u64,
}

/// What a string attribute's heap ID is refused with.
const STRING_ID: global_heap::IdWording = global_heap::IdWording {
    index_exceeds_u16: "global-heap object index exceeds u16",
    size_mismatch: "variable-length string length does not match its global-heap object",
};

impl<'a, S: ByteSource + ?Sized> HeapText<'a, S> {
    /// Read from `source`, the file `probe` was read from.
    pub(crate) fn new(source: &'a S, probe: &Hdf5Probe) -> Self {
        Self {
            source,
            offset_size: probe.offset_size,
            length_size: probe.length_size,
            reads_text: true,
            collections: global_heap::Collections::shared_budget(),
            kept: 0,
            read: 0,
        }
    }

    /// Read no text: every variable-length string attribute is left out,
    /// but the ones [`VLEN_TEXT_READ`] names.
    pub(crate) fn numbers_only(source: &'a S, probe: &Hdf5Probe) -> Self {
        Self {
            reads_text: false,
            ..Self::new(source, probe)
        }
    }

    /// Run `parse` over one attribute, and keep what it charged to the text
    /// budget only if it returns the attribute (#1568).
    ///
    /// An attribute left out keeps none of its text, so it is charged
    /// nothing: not the strings of an array read before the one that did not
    /// fit, and not the bytes that would have passed the budget. Kept, a
    /// failed charge left the count past the budget, and every later string
    /// was refused however short, so one oversized global cut every
    /// variable's `units` and `calendar`. Refunded, a later attribute that
    /// fits in what is left still reads, and the count stays at most the
    /// budget.
    ///
    /// This bounds the text kept, not the bytes read: the strings of an
    /// attribute left out part way were read. [`Self::read`] bounds those.
    fn kept_only<T, E>(&mut self, parse: impl FnOnce(&mut Self) -> Result<T, E>) -> Result<T, E> {
        let charged = self.kept;
        let parsed = parse(self);
        if parsed.is_err() {
            self.kept = charged;
        }
        parsed
    }

    /// The `count` strings whose global-heap IDs `data` holds, in order.
    fn strings(&mut self, data: &[u8], count: usize) -> Result<Vec<String>, FieldglassError> {
        let o = usize::from(self.offset_size);
        // Every ID is inline in the attribute message, so the message bounds
        // the count, and with it everything allocated below.
        let ids = global_heap::HeapId::ids(data, count, o).ok_or_else(|| {
            FieldglassError::Parse(
                "variable-length string attribute has more elements than IDs".into(),
            )
        })?;
        let strings: Vec<String> = ids.map(|id| self.string(&id?)).collect::<Result<_, _>>()?;
        // Several strings are shown as their CDL, which escapes them: up to
        // four bytes for one (`\ooo`). Each string's own text was charged as
        // it was read; charge what the escaping and quoting add before the
        // CDL is built, so the text kept stays within the budget.
        if strings.len() > 1 {
            self.charge(strings.iter().map(|s| cdl_len(s) - s.len()))?;
        }
        Ok(strings)
    }

    /// Charge `lengths`, in bytes, to the listing's text budget.
    fn charge(&mut self, lengths: impl Iterator<Item = usize>) -> Result<(), FieldglassError> {
        let total = lengths
            .map(|len| len as u64)
            .fold(0u64, u64::saturating_add);
        charge_metadata(&mut self.kept, total, TEXT_BYTES)
    }

    /// Count `len` more bytes read from the global heap, before they are
    /// read. Refused past [`MAX_TEXT_READ`], and then not counted: nothing
    /// was read, so a later, shorter string can still be.
    fn charge_read(&mut self, len: u64) -> Result<(), FieldglassError> {
        let read = self.read.saturating_add(len);
        if read > MAX_TEXT_READ {
            return Err(past_limit(TEXT_READ_BYTES, MAX_TEXT_READ));
        }
        self.read = read;
        Ok(())
    }

    /// The string one global-heap ID refers to.
    fn string(&mut self, id: &global_heap::HeapId) -> Result<String, FieldglassError> {
        let len = id.len();
        // An empty string is written as a length of zero, and libhdf5 stores
        // no heap object for it, so there is nothing to read.
        if len == 0 {
            return Ok(String::new());
        }
        // Found from the collection's object headers, so everything below
        // is checked and charged before any of the string is read (#1569).
        // The object is the string: its size is the string's length, the
        // characters being one byte each. A length either side of it is a
        // malformed ID, not a prefix to take or a string to pad (#1557);
        // libhdf5 refuses both ("Expected global heap object size does not
        // match"). The specification states no length field to check against.
        let located =
            self.collections
                .locate_id(self.source, id, self.length_size, Some(len), &STRING_ID)?;
        let size = located.checked_size()?;
        charge_metadata(&mut self.kept, size as u64, TEXT_BYTES)?;
        self.charge_read(size as u64)?;
        let object = located.read(self.source)?;
        let text = object.as_slice();
        // A byte that is not UTF-8 becomes U+FFFD, three bytes for one, so
        // the text kept can outgrow the object charged above.
        let text = decode_name(text);
        let grown = text.len().saturating_sub(object.len()) as u64;
        charge_metadata(&mut self.kept, grown, TEXT_BYTES)?;
        Ok(text)
    }
}

/// The attribute named `name` among an object's message bodies, once
/// [`message_bodies_in`] has read them, with its datatype left undecoded so it
/// serves the structural NetCDF-4 attributes.
pub(crate) fn raw_in_bodies(
    bodies: &[Vec<u8>],
    name: &str,
    length_size: u8,
) -> Result<Option<RawAttribute>, FieldglassError> {
    for body in bodies {
        let Ok(split) = split_attribute_message(body) else {
            continue;
        };
        if split.name != name {
            continue;
        }
        let dataspace = match dataspace::decode(split.dataspace_bytes, length_size) {
            Ok(dataspace) => Ok(dataspace),
            Err(FieldglassError::Parse(message)) => Err(message),
            Err(other) => return Err(other),
        };
        return Ok(Some(RawAttribute {
            name: split.name,
            datatype_bytes: split.datatype_bytes.to_vec(),
            dataspace,
            data: split.data.to_vec(),
        }));
    }
    Ok(None)
}

/// [`raw_in_bodies`], with the attribute's message taken out of `bodies`, so
/// a [`Bodies::parse`] after it neither reads nor names it (#2491).
pub(crate) fn take_raw(
    bodies: &mut Bodies,
    name: &str,
    length_size: u8,
) -> Result<Option<RawAttribute>, FieldglassError> {
    let Some(at) = bodies
        .messages
        .iter()
        .position(|body| split_attribute_message(body).is_ok_and(|split| split.name == name))
    else {
        return Ok(None);
    };
    let body = bodies.messages.remove(at);
    raw_in_bodies(std::slice::from_ref(&body), name, length_size)
}

/// The attributes among an object's message bodies, once
/// [`message_bodies_in`] has read them, whose floating-point datatype
/// [`datatype::decode_repairing`] reads past a fault (#2413): each by name,
/// with its datatype as read and what was read past.
///
/// Only an attribute the listing reads: each one is parsed again, by
/// [`parse_attribute_message`] through `heap`, and one it refuses (a
/// damaged dataspace or value, a version it does not read) is left out
/// here, as the listing leaves it out and names it in the object's note. A
/// message that does not split, or whose type does not decode, is the
/// listing's to name too.
pub(crate) fn float_repairs_in<S: ByteSource + ?Sized>(
    bodies: &[Vec<u8>],
    heap: &mut HeapText<'_, S>,
) -> Vec<(String, Datatype, datatype::FloatRepairs)> {
    let length_size = heap.length_size;
    bodies
        .iter()
        .filter_map(|body| {
            let split = split_attribute_message(body).ok()?;
            let (datatype, repairs) = datatype::decode_repairing(split.datatype_bytes).ok()?;
            if repairs == datatype::FloatRepairs::default() {
                return None;
            }
            heap.kept_only(|heap| parse_attribute_message(body, length_size, heap))
                .ok()?;
            Some((split.name, datatype, repairs))
        })
        .collect()
}

/// Collect the raw bodies of every Attribute message on an object header — both
/// inline (messages in the header) and dense (Attribute Info → fractal heap +
/// B-tree v2). The single source of attribute messages for both the human and
/// raw decode paths.
///
/// `file` is the file ranges the listing has read: the dense storage's heap,
/// B-tree and huge objects are claimed in it, so a listing that reads many
/// objects refuses two of them sharing one store (#921).
pub(crate) fn message_bodies_in<S: ByteSource + ?Sized>(
    source: &S,
    object_header_address: u64,
    probe: &Hdf5Probe,
    file: &mut ClaimedRanges,
) -> Result<Bodies, FieldglassError> {
    bodies_in(
        source,
        object_header_address,
        probe,
        file,
        Bodies::default(),
    )
}

/// [`message_bodies_in`], keeping only the attributes named in `names`
/// (#2273): one whose name is read and not among them is passed over before
/// any message it shares is read through or charged to the listing. A dense
/// one whose record in the name index holds a name hash that none of them
/// has is passed over before its message is read (#2615). Any other whose
/// name is not read is kept, as it may be among them.
pub(crate) fn message_bodies_named_in<S: ByteSource + ?Sized>(
    source: &S,
    object_header_address: u64,
    probe: &Hdf5Probe,
    file: &mut ClaimedRanges,
    names: &'static [&'static str],
) -> Result<Bodies, FieldglassError> {
    let bodies = Bodies {
        only: Some(names),
        ..Bodies::default()
    };
    // What these reads charge is kept apart from the listing's own budget,
    // so they never leave a listed object's attributes unread.
    file.shared().declined.active = true;
    let read = bodies_in(source, object_header_address, probe, file, bodies);
    file.shared().declined.active = false;
    read
}

/// The attribute messages of the object at `object_header_address`, added
/// to `bodies` as [`Bodies::add`] keeps them.
fn bodies_in<S: ByteSource + ?Sized>(
    source: &S,
    object_header_address: u64,
    probe: &Hdf5Probe,
    file: &mut ClaimedRanges,
    mut bodies: Bodies,
) -> Result<Bodies, FieldglassError> {
    let header = probe.header(source, object_header_address)?;

    for message in header
        .messages
        .iter()
        .filter(|m| m.msg_type == MSG_ATTRIBUTE)
    {
        // A shared attribute message holds a Shared Message record (#2290).
        if message.is_shared() {
            let id = shared::heap_id(&message.body, probe);
            bodies.add_whole_shared(
                source,
                probe,
                id,
                |reads| read_through(source, probe, MSG_ATTRIBUTE, &message.body, reads),
                file.shared(),
            )?;
        } else {
            bodies.add(source, probe, Ok(message.body.clone()), file.shared())?;
        }
    }
    if let Some(msg) = header
        .messages
        .iter()
        .find(|m| m.msg_type == MSG_ATTRIBUTE_INFO)
    {
        read_dense_attribute_bodies(source, &msg.body, probe, &mut bodies, file)?;
    }
    Ok(bodies)
}

/// Append the dense attribute message bodies from an Attribute Info message.
fn read_dense_attribute_bodies<S: ByteSource + ?Sized>(
    source: &S,
    body: &[u8],
    probe: &Hdf5Probe,
    out: &mut Bodies,
    file: &mut ClaimedRanges,
) -> Result<(), FieldglassError> {
    let o = probe.offset_size as usize;
    // version (1) + flags (1), then optional max-creation-index (2).
    if body.len() < 2 {
        return Err(FieldglassError::Parse(
            "attribute info message too small".into(),
        ));
    }
    // HDF5 file format specification 3.0, IV.A.2.v "The Attribute Info
    // Message": only version 0 is defined.
    super::check_version("attribute info message", body[0], 0, 0)?;
    let flags = body[1];
    let mut pos = 2usize;
    if flags & 0x01 != 0 {
        pos += 2; // maximum creation index
    }
    let heap_addr = read_uint_le(body, pos, o)?;
    // No fractal heap ⇒ no dense attributes (everything was inline).
    if object_header::is_undefined_address(heap_addr, probe.offset_size) {
        return Ok(());
    }
    let btree_addr = read_uint_le(body, pos + o, o)?;

    let mut heap = FractalHeap::parse(
        source,
        heap_addr,
        probe.offset_size,
        probe.length_size,
        file,
    )?;
    // The format fixes an attribute record's layout: the 8-byte fractal-heap
    // ID, a message flag byte, a 4-byte creation order, and (type 8) a 4-byte
    // name hash (#895).
    let layout = |t: u8, size: usize| match (t, size) {
        (8, 17) | (9, 13) => Ok(()),
        (8 | 9, _) => Err(FieldglassError::Parse(format!(
            "B-tree v2 type {t} attribute records are {counted_a}; the format fixes {}",
            if t == 8 { 17 } else { 13 },
            counted_a = counted(size, "byte")
        ))),
        _ => Err(FieldglassError::Parse(format!(
            "B-tree v2 type {t} is not one the format uses for attributes (8 or 9)"
        ))),
    };
    let (btree_type, records) = heap::btree_v2_records_in(
        source,
        btree_addr,
        (probe.offset_size, probe.length_size),
        heap::BTreeRole::Attributes,
        &layout,
        file,
    )?;
    if btree_type != 8 && btree_type != 9 {
        return Err(FieldglassError::Parse(format!(
            "B-tree v2 type {btree_type} is not one the format uses for attributes (8 or 9)"
        )));
    }

    // Asked for some attributes only, a record of the name index whose name
    // hash is none of theirs names another attribute, and is passed over
    // before its message is read (#2615): libhdf5 finds an attribute by
    // name the same way (`H5A__dense_open` searches the index by the
    // lookup3 hash of the name, then compares the name). A hash that
    // matches may still be another name's, which `Bodies::add` passes over
    // once the message is read. A type 9 index, which the format does not
    // put here, holds no hash, so every record of one is read.
    let wanted: Option<Vec<u32>> = out.only.filter(|_| btree_type == 8).map(|names| {
        names
            .iter()
            .map(|name| object_header::checksum_lookup3(name.as_bytes()))
            .collect()
    });
    // One per listing, so no heap object is read twice (#899 review).
    let mut reads = heap::HeapReads::new(file);
    for record in records {
        if let Some(wanted) = &wanted {
            let hash = record
                .get(ATTR_RECORD_NAME_HASH_OFFSET..ATTR_RECORD_NAME_HASH_OFFSET + 4)
                .ok_or_else(|| {
                    FieldglassError::Parse("attribute record too small for its name hash".into())
                })?;
            let hash = u32::from_le_bytes([hash[0], hash[1], hash[2], hash[3]]);
            if !wanted.contains(&hash) {
                continue;
            }
        }
        let id = record
            .get(ATTR_RECORD_HEAP_ID_OFFSET..ATTR_RECORD_HEAP_ID_OFFSET + heap.heap_id_len)
            .ok_or_else(|| {
                FieldglassError::Parse("attribute record too small for a heap ID".into())
            })?;
        let flags = *record.get(ATTR_RECORD_FLAGS_OFFSET).ok_or_else(|| {
            FieldglassError::Parse("attribute record too small for its message flags".into())
        })?;
        // A shared attribute's record names it in the file's shared message
        // heap, not in this one, by an ID of that heap (#2290; libhdf5
        // `H5A__dense_build_table_cb` reads it from the shared heap).
        if flags & MSG_FLAG_SHARED != 0 {
            let id: &[u8; 8] = record
                .get(ATTR_RECORD_HEAP_ID_OFFSET..ATTR_RECORD_HEAP_ID_OFFSET + 8)
                .and_then(|id| id.try_into().ok())
                .ok_or_else(|| {
                    FieldglassError::Parse("attribute record too small for a heap ID".into())
                })?;
            out.add_whole_shared(
                source,
                probe,
                Some(*id),
                |shared| {
                    charged(shared, |shared| {
                        shared::sohm_message(source, probe, MSG_ATTRIBUTE, id, shared)
                    })
                },
                reads.listing().shared(),
            )?;
            continue;
        }
        // An attribute past the heap-object cap is skipped, not the file
        // refused over it (#997), and counted so the listing can say an
        // attribute is missing (#1569). Its name is in the message not read.
        match heap.object_or_cap(source, id, &mut reads)? {
            Ok(message) => out.add(source, probe, Ok(message), reads.listing().shared())?,
            Err(cap) => out.past_cap.push(cap),
        }
    }
    Ok(())
}

/// The message the Shared Message record `record` names, of type `msg_type`,
/// or why it was not read (#2290): a newer record version is a version
/// refusal, as a datatype's is, and version 0 is damage to the record.
/// Charged to `reads` by [`charged`].
fn read_through<S: ByteSource + ?Sized>(
    source: &S,
    probe: &Hdf5Probe,
    msg_type: u16,
    record: &[u8],
    reads: &mut SharedReads,
) -> Result<Vec<u8>, NotRead> {
    // A newer version is one this build does not read; version 0 is not a
    // version, so the record is damaged, as any other damage to it is.
    match shared::version_error(record) {
        Some(err @ FieldglassError::Parse(_)) => return Err(NotRead::Shared(err)),
        Some(err) => return Err(NotRead::Version(err)),
        None => {}
    }
    charged(reads, |reads| {
        shared::resolve(source, probe, msg_type, record, reads)
    })
}

/// The shared message `read` reads, through `reads`, charged to its bytes
/// against [`SHARED_BYTES`]. Once the budget is spent nothing more is read,
/// and each later message is refused as past the cap.
fn charged(
    reads: &mut SharedReads,
    read: impl FnOnce(&mut SharedReads) -> Result<Vec<u8>, FieldglassError>,
) -> Result<Vec<u8>, NotRead> {
    let what = if reads.declined.active {
        DECLINED_SHARED_BYTES
    } else {
        SHARED_BYTES
    };
    let past_cap = || NotRead::Refused(past_limit(what, MAX_METADATA_BYTES));
    if *shared_counter(reads) > MAX_METADATA_BYTES {
        return Err(past_cap());
    }
    let message = read(reads).map_err(NotRead::in_shared)?;
    charge_metadata(shared_counter(reads), message.len() as u64, what).map_err(|_| past_cap())?;
    Ok(message)
}

/// The count [`charged`] charges: the listing's own, or, while a declined
/// dataset's attributes are read, theirs (#2273).
fn shared_counter(reads: &mut SharedReads) -> &mut u64 {
    if reads.declined.active {
        &mut reads.declined.bytes
    } else {
        &mut reads.bytes
    }
}

/// What [`charge_metadata`] counts for the shared messages read for the
/// datasets a listing leaves out, whose attributes are read only to learn
/// whether each is a dimension scale (#2273): apart from [`SHARED_BYTES`], so
/// a file of many such datasets never leaves a listed one's attributes
/// unread. Past it, the rest are not read, and a reference to one that may
/// be a scale is named as not read.
const DECLINED_SHARED_BYTES: &str =
    "bytes of HDF5 shared messages one listing reads for the variables it leaves out";

/// What [`Bodies::add_whole_shared`] charges for remembering one message's
/// name, beyond the bytes read for it: so the names held stay within the
/// budget, however small the messages.
const NAME_ENTRY_BYTES: u64 = 64;

impl Bodies {
    /// Keep one whole attribute message that is shared, which `read` reads
    /// through, as [`Self::add`] keeps it. For a dataset left out, whose
    /// attributes are read only to learn whether it is a dimension scale
    /// (#2273), a message under a SOHM heap ID `id` whose name was read
    /// before, and is not wanted, is passed over without a read, so a
    /// message many such datasets share is read once in a listing.
    fn add_whole_shared<S: ByteSource + ?Sized>(
        &mut self,
        source: &S,
        probe: &Hdf5Probe,
        id: Option<[u8; 8]>,
        read: impl FnOnce(&mut SharedReads) -> Result<Vec<u8>, NotRead>,
        reads: &mut SharedReads,
    ) -> Result<(), FieldglassError> {
        let id = id.filter(|_| self.only.is_some());
        if let (Some(only), Some(id)) = (self.only, &id)
            && let Some(Some(name)) = reads.declined.names.get(id)
            && !only.contains(&name.as_str())
        {
            return Ok(());
        }
        let body = read(reads);
        if let (Some(id), Ok(body)) = (id, &body)
            && !reads.declined.names.contains_key(&id)
        {
            let name = split_attribute_message(body).ok().map(|split| split.name);
            let cost = NAME_ENTRY_BYTES + name.as_ref().map_or(0, |n| n.len() as u64);
            if charge_metadata(&mut reads.declined.bytes, cost, DECLINED_SHARED_BYTES).is_ok() {
                reads.declined.names.insert(id, name);
            }
        }
        self.add(source, probe, body, reads)
    }

    /// Keep one attribute message, `body`, with any datatype or dataspace it
    /// shares read in ([`inline_shared_parts`]), or name it as left out
    /// for a shared message that could not be read. What it reads in is
    /// charged to `reads`. Fails only for a failed read of the source.
    fn add<S: ByteSource + ?Sized>(
        &mut self,
        source: &S,
        probe: &Hdf5Probe,
        body: Result<Vec<u8>, NotRead>,
        reads: &mut SharedReads,
    ) -> Result<(), FieldglassError> {
        // Passed over by name before anything it shares is read (#2273). A
        // message whose name cannot be split is kept: it may be one wanted.
        if let (Some(only), Ok(body)) = (self.only, &body)
            && split_attribute_message(body).is_ok_and(|split| !only.contains(&split.name.as_str()))
        {
            return Ok(());
        }
        let (name, why) = match body
            .map_err(|why| Box::new((None, why)))
            .and_then(|body| inline_shared_parts(source, probe, body, reads))
        {
            Ok(body) => {
                self.messages.push(body);
                return Ok(());
            }
            Err(failed) => *failed,
        };
        let refusal = match why {
            NotRead::Io(err) => return Err(err),
            NotRead::Refused(err) => Refusal::Cap(err),
            NotRead::Version(err) => Refusal::Version(err),
            NotRead::Shared(err)
            | NotRead::Damaged(err)
            | NotRead::Shape(err)
            | NotRead::Record(_, err) => Refusal::Shared(err),
            NotRead::Skipped => return Ok(()),
        };
        self.unshared.push((name, refusal));
        Ok(())
    }
}

/// Why [`inline_shared_parts`] did not return a message: the attribute's
/// name when it was read, and why. Boxed, as it is rare and large.
type NotInlined = Box<(Option<String>, NotRead)>;

/// `body`, an attribute message, with the datatype and dataspace it shares
/// read in (#2290). In versions 2 and 3, flag bit 0 says the datatype field
/// holds a Shared Message record rather than a datatype message, and bit 1
/// the same of the dataspace; version 1 has no flags. The message is rebuilt
/// with each record replaced by the message it names and its flag cleared,
/// so every reader of attribute messages reads it as one written inline.
///
/// A message too short for the fields it states is returned as it is, for
/// the parse to refuse. On failure, the attribute's name when it was read,
/// and why.
fn inline_shared_parts<S: ByteSource + ?Sized>(
    source: &S,
    probe: &Hdf5Probe,
    body: Vec<u8>,
    reads: &mut SharedReads,
) -> Result<Vec<u8>, NotInlined> {
    let (Some(&version), Some(&flags)) = (body.first(), body.get(1)) else {
        return Ok(body);
    };
    let shares = flags & (ATTR_DATATYPE_SHARED | ATTR_DATASPACE_SHARED);
    if !matches!(version, 2 | 3) || shares == 0 {
        return Ok(body);
    }
    let size = |at: usize| {
        body.get(at..at + 2)
            .map(|b| usize::from(u16::from_le_bytes([b[0], b[1]])))
    };
    let (Some(name_size), Some(datatype_size), Some(dataspace_size)) = (size(2), size(4), size(6))
    else {
        return Ok(body);
    };
    // Version 3 has a name character-set byte after the three sizes.
    let fixed = if version == 3 { 9 } else { 8 };
    let name_end = fixed + name_size;
    let datatype_end = name_end + datatype_size;
    let dataspace_end = datatype_end + dataspace_size;
    if body.len() < dataspace_end {
        return Ok(body);
    }
    let name = decode_name(&body[fixed..name_end]);
    let mut part = |bit: u8, msg_type: u16, range: std::ops::Range<usize>| {
        let field = &body[range];
        if flags & bit == 0 {
            return Ok(std::borrow::Cow::Borrowed(field));
        }
        read_through(source, probe, msg_type, field, reads).map(std::borrow::Cow::Owned)
    };
    let failed = |why: NotRead| Box::new((Some(name.clone()), why));
    let datatype = part(
        ATTR_DATATYPE_SHARED,
        shared::MSG_DATATYPE,
        name_end..datatype_end,
    )
    .map_err(failed)?;
    let dataspace = part(
        ATTR_DATASPACE_SHARED,
        shared::MSG_DATASPACE,
        datatype_end..dataspace_end,
    )
    .map_err(failed)?;
    // A header message holds at most 65,535 bytes, so a committed message
    // fits; one from the shared heap may not.
    let width = |len: usize| {
        u16::try_from(len).map_err(|_| {
            failed(NotRead::Shared(FieldglassError::UnsupportedSection(
                "an attribute shares a message longer than an attribute message can hold".into(),
            )))
        })
    };
    let (datatype_width, dataspace_width) = (width(datatype.len())?, width(dataspace.len())?);
    let mut out = Vec::with_capacity(body.len() + datatype.len() + dataspace.len());
    out.extend_from_slice(&[version, flags & !shares]);
    out.extend_from_slice(&body[2..4]);
    out.extend_from_slice(&datatype_width.to_le_bytes());
    out.extend_from_slice(&dataspace_width.to_le_bytes());
    out.extend_from_slice(&body[8..name_end]);
    out.extend_from_slice(&datatype);
    out.extend_from_slice(&dataspace);
    out.extend_from_slice(&body[dataspace_end..]);
    Ok(out)
}

/// The name + still-encoded sub-blocks of an Attribute message, borrowed from
/// the message body. Shared by the human ([`parse_attribute_message`]) and raw
/// (`raw_in_bodies`) decode paths so the version/padding handling lives once.
struct SplitAttribute<'a> {
    name: String,
    datatype_bytes: &'a [u8],
    dataspace_bytes: &'a [u8],
    data: &'a [u8],
}

/// The error for an attribute message version this build does not read.
/// HDF5 file format specification 4.0, IV.A.3.m "The Attribute Message":
/// versions 1 to 3 are defined; 0 is not a version, and a higher one may be
/// a newer edition (#1061).
fn attribute_version_error(version: u8) -> FieldglassError {
    super::version_out_of_range("attribute message", version, 1, 3)
}

/// Split an Attribute message body (versions 1, 2, and 3) into its name and the
/// raw datatype / dataspace / value blocks, handling the version-1 8-byte
/// padding and the version-3 name-charset byte.
fn split_attribute_message(body: &[u8]) -> Result<SplitAttribute<'_>, FieldglassError> {
    let mut cur = Cursor::over(body);
    let version = cur.byte()?;
    cur.skip(1)?; // reserved (v1) / flags (v2, v3)
    let name_size = cur.u16()? as usize;
    let datatype_size = cur.u16()? as usize;
    let dataspace_size = cur.u16()? as usize;

    // Version 1 pads each block to an 8-byte boundary; 2 and 3 don't. Version 3
    // adds a name character-set byte before the name.
    let padded = match version {
        1 => true,
        2 | 3 => false,
        other => return Err(attribute_version_error(other)),
    };
    if version == 3 {
        cur.skip(1)?; // name character set encoding
    }

    let name = decode_name(cur.take(name_size)?);
    skip_padding(&mut cur, name_size, padded)?;
    let datatype_bytes = cur.take(datatype_size)?;
    skip_padding(&mut cur, datatype_size, padded)?;
    let dataspace_bytes = cur.take(dataspace_size)?;
    skip_padding(&mut cur, dataspace_size, padded)?;
    let data = cur.remaining();
    Ok(SplitAttribute {
        name,
        datatype_bytes,
        dataspace_bytes,
        data,
    })
}

/// Parse a single Attribute message body into a human-readable [`Hdf5Attribute`].
/// A variable-length string's text is read through `heap`.
fn parse_attribute_message<S: ByteSource + ?Sized>(
    body: &[u8],
    length_size: u8,
    heap: &mut HeapText<'_, S>,
) -> Result<(Hdf5Attribute, Option<Refusal>), NotRead> {
    // A version the format does not define, or a newer edition's, is named
    // as left out with its reason, not dropped without a word (#1061, #1569).
    // Only that: a datatype this reader does not decode, such as a
    // `DIMENSION_LIST`, is still not shown and not named.
    if let Some(version) = body.first().filter(|v| !(1..=3).contains(*v)) {
        return Err(NotRead::Version(attribute_version_error(*version)));
    }
    let split = split_attribute_message(body).map_err(NotRead::in_part(Part::Message))?;
    if let Some(err) = datatype::version_error(split.datatype_bytes) {
        return Err(NotRead::Version(err));
    }
    // The datatype first: an attribute this cannot read (a `DIMENSION_LIST`
    // or `REFERENCE_LIST`, on every netCDF-4 variable) is refused before its
    // dataspace is decoded, which allocates its dimensions.
    let (datatype, vlen_text) = match datatype::vlen_string_as_text(split.datatype_bytes) {
        Some(datatype) => (datatype, true),
        // A float read past an offset, precision or bit 6 the message gets
        // wrong is read as a dataset's is, and `float_repairs_in` names it
        // for the findings (#2413).
        None => (
            datatype::decode_repairing(split.datatype_bytes)
                .map_err(NotRead::in_part(Part::Type))?
                .0,
            false,
        ),
    };
    let dataspace =
        dataspace::decode(split.dataspace_bytes, length_size).map_err(NotRead::in_dataspace)?;
    if vlen_text {
        // A listing of numbers only shows no text, and says nothing of it,
        // but for the few a value decode reads. An h5py string attribute is
        // variable-length.
        if !heap.reads_text && !VLEN_TEXT_READ.contains(&split.name.as_str()) {
            return Err(NotRead::Skipped);
        }
        let strings = heap
            .strings(split.data, element_count(&dataspace))
            .map_err(NotRead::in_heap)?;
        let attr = Hdf5Attribute {
            name: split.name,
            datatype,
            dataspace,
            value: render_strings(strings),
            values: Vec::new(),
        };
        return Ok((attr, None));
    }
    // The numbers come straight from the raw bytes, beside the display text:
    // value decode masks `_FillValue` against them rather than the rounded text.
    let (value, values, first_only) = render_value(split.data, &datatype, &dataspace, heap)
        .map_err(NotRead::in_part(Part::Value))?;
    let mut datatype = datatype;
    datatype.first_element_only = first_only.is_some();
    let attr = Hdf5Attribute {
        name: split.name,
        datatype,
        dataspace,
        value,
        values,
    };
    Ok((attr, first_only))
}

/// The name of an attribute message that does not split (#2331), when its
/// name is whole: the message's version is one [`split_attribute_message`]
/// reads, and the name ends inside it. `None` otherwise, and the attribute
/// is counted unnamed.
fn name_before_damage(body: &[u8]) -> Option<String> {
    let version = *body.first()?;
    // Version 3 has a name character-set byte after the three sizes.
    let fixed: usize = match version {
        1 | 2 => 8,
        3 => 9,
        _ => return None,
    };
    let size = usize::from(u16::from_le_bytes([*body.get(2)?, *body.get(3)?]));
    body.get(fixed..fixed.checked_add(size)?).map(decode_name)
}

/// For version-1 messages, advance past the zero padding that rounds a block of
/// `size` bytes up to an 8-byte boundary.
fn skip_padding(cur: &mut Cursor, size: usize, padded: bool) -> Result<(), FieldglassError> {
    if padded {
        cur.skip(size.next_multiple_of(8) - size)?;
    }
    Ok(())
}

/// Render an attribute's raw value bytes to a display string. The CDL of a
/// string array is charged to `heap`'s text budget.
///
/// Beside the text and numbers, why an array of fixed-length strings was
/// read as its first element only, when it was: the text 0.6.0 read for
/// every such array, kept when the array cannot be read whole (#1689).
fn render_value<S: ByteSource + ?Sized>(
    data: &[u8],
    datatype: &Datatype,
    dataspace: &Dataspace,
    heap: &mut HeapText<'_, S>,
) -> Result<(String, Vec<f64>, Option<Refusal>), FieldglassError> {
    match datatype.class {
        DatatypeClass::FixedLengthString => {
            let size = datatype.size as usize;
            let count = element_count(dataspace);
            // The first element, or as much of it as the message holds.
            // Bounded by the message, so it is not charged to the budget.
            let first = || decode_name(&data[..size.min(data.len())]);
            if count <= 1 {
                return Ok((first(), Vec::new(), None));
            }
            // An array of fixed-length strings, as h5py writes a list of
            // `bytes`: every element, not only the first.
            let Some(raw) = count
                .checked_mul(size)
                .filter(|_| size > 0)
                .and_then(|total| data.get(..total))
            else {
                let damaged =
                    FieldglassError::Parse("string attribute value past end of message".into());
                return Ok((first(), Vec::new(), Some(Refusal::Damaged(damaged))));
            };
            let strings: Vec<String> = raw.chunks_exact(size).map(decode_name).collect();
            // The escaping can make the CDL eight times the array: a
            // one-byte control character is `"\001", ` (#1549 review). An
            // array the budget has no room for is charged nothing.
            let charged = heap.kept;
            if let Err(cap) = heap.charge(strings.iter().map(|s| cdl_len(s))) {
                heap.kept = charged;
                return Ok((first(), Vec::new(), Some(Refusal::Cap(cap))));
            }
            Ok((render_strings(strings), Vec::new(), None))
        }
        DatatypeClass::FixedPoint | DatatypeClass::FloatingPoint => {
            let elem = datatype.size as usize;
            let count = element_count(dataspace);
            let total = count
                .checked_mul(elem)
                .ok_or_else(|| FieldglassError::Parse("attribute value size overflow".into()))?;
            let raw = data.get(..total).ok_or_else(|| {
                FieldglassError::Parse("attribute value past end of message".into())
            })?;
            // The classic renderer reads big-endian elements that hold just
            // the value. Rewrite through the datatype so byte order and a
            // fixed-point bit offset / precision are applied exactly as for
            // dataset values (#795).
            let normalized = datatype.to_classic_bytes(raw).ok_or_else(|| {
                FieldglassError::Parse("attribute value is not whole elements".into())
            })?;
            // Both from the one bounds-checked slice, so the text and the
            // numbers cannot disagree about how many elements there are.
            Ok((
                classic::render_numeric_values(&normalized, datatype.nc_type),
                classic::decode_elements_f64(&normalized, datatype.nc_type),
                None,
            ))
        }
    }
}

/// Number of elements in a dataspace (1 for scalar).
fn element_count(dataspace: &Dataspace) -> usize {
    if dataspace.is_scalar {
        return 1;
    }
    dataspace
        .dims
        .iter()
        .try_fold(1usize, |acc, &d| {
            usize::try_from(d).ok().and_then(|d| acc.checked_mul(d))
        })
        .unwrap_or(usize::MAX)
}

/// A string attribute's display value: the text of a single string, or the
/// CDL of several, as `ncdump` prints an `NC_STRING` array (`pr_att_vals`):
/// each element in double quotes, escaped as [`cdl_char`] says, separated by
/// `", "`. Joined bare, `["a, b"]` and `["a", "b"]` would read the same.
fn render_strings(mut strings: Vec<String>) -> String {
    if strings.len() <= 1 {
        return strings.pop().unwrap_or_default();
    }
    let mut out = String::with_capacity(strings.iter().map(|s| cdl_len(s)).sum());
    for (i, s) in strings.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        out.push('"');
        for c in s.chars() {
            match cdl_char(c) {
                Cdl::Plain(c) => out.push(c),
                Cdl::Named(escape) => out.push_str(escape),
                Cdl::Octal(byte) => out.push_str(&format!("\\{byte:03o}")),
            }
        }
        out.push('"');
    }
    out
}

/// How `ncdump` writes one character inside a quoted string attribute.
enum Cdl {
    /// As it is.
    Plain(char),
    /// A backslash escape.
    Named(&'static str),
    /// A control character, as a backslash and three octal digits.
    Octal(u8),
}

/// The CDL for `c`, as netCDF-C's `pr_att_string` writes it in a netCDF-4
/// file: the C escapes for backspace, form feed, newline, carriage return
/// and the tabs, a backslash before `\`, `'` and `"`, and any other control
/// character in octal. A NUL never reaches here: the text ends at one.
fn cdl_char(c: char) -> Cdl {
    match c {
        '\u{8}' => Cdl::Named("\\b"),
        '\u{c}' => Cdl::Named("\\f"),
        '\n' => Cdl::Named("\\n"),
        '\r' => Cdl::Named("\\r"),
        '\t' => Cdl::Named("\\t"),
        '\u{b}' => Cdl::Named("\\v"),
        '\\' => Cdl::Named("\\\\"),
        '\'' => Cdl::Named("\\'"),
        '"' => Cdl::Named("\\\""),
        // C's `iscntrl` in the C locale: 0x00 to 0x1F and DEL. A byte past
        // ASCII is part of a UTF-8 character, which ncdump prints as it is.
        c if c.is_ascii_control() => Cdl::Octal(c as u8),
        c => Cdl::Plain(c),
    }
}

/// Hand each element of the CDL [`render_strings`] writes for several
/// strings to `each`, in order: the inverse of it, escape for escape (#1733).
/// `false`, after handing over the elements before the fault, for text that
/// is not exactly that CDL: an element not in double quotes, elements not
/// separated by `", "`, or a character not written as [`cdl_char`] writes
/// it. So an octal escape for a character that has a named one (`\012` for a
/// newline), a bare `'`, or a raw control character is refused, and the text
/// reads one way only.
fn cdl_elements(cdl: &str, mut each: impl FnMut(String)) -> bool {
    let mut chars = cdl.chars();
    loop {
        if chars.next() != Some('"') {
            return false;
        }
        let mut element = String::new();
        loop {
            let Some(c) = chars.next() else {
                return false;
            };
            let (decoded, written) = match c {
                '"' => break,
                '\\' => match chars.next() {
                    Some(first @ '0'..='7') => {
                        let digits = [Some(first), chars.next(), chars.next()];
                        let mut byte = 0u32;
                        for d in digits {
                            let Some(d) = d.and_then(|d| d.to_digit(8)) else {
                                return false;
                            };
                            byte = byte * 8 + d;
                        }
                        let Some(decoded) = char::from_u32(byte) else {
                            return false;
                        };
                        (decoded, Cdl::Octal(byte as u8))
                    }
                    Some(named) => {
                        let decoded = match named {
                            'b' => '\u{8}',
                            'f' => '\u{c}',
                            'n' => '\n',
                            'r' => '\r',
                            't' => '\t',
                            'v' => '\u{b}',
                            c @ ('\\' | '\'' | '"') => c,
                            _ => return false,
                        };
                        (decoded, cdl_char(decoded))
                    }
                    None => return false,
                },
                c => (c, Cdl::Plain(c)),
            };
            // The character must be written as `cdl_char` writes it.
            let same = match (cdl_char(decoded), written) {
                (Cdl::Plain(a), Cdl::Plain(b)) => a == b,
                (Cdl::Named(a), Cdl::Named(b)) => a == b,
                (Cdl::Octal(a), Cdl::Octal(b)) => a == b,
                _ => false,
            };
            if !same {
                return false;
            }
            element.push(decoded);
        }
        each(element);
        match chars.next() {
            None => return true,
            Some(',') if chars.next() == Some(' ') => {}
            Some(_) => return false,
        }
    }
}

/// The length of `s` as one quoted CDL element with the `", "` that may
/// precede it, as [`render_strings`] writes it: what the budget charges.
fn cdl_len(s: &str) -> usize {
    let escaped: usize = s
        .chars()
        .map(|c| match cdl_char(c) {
            Cdl::Plain(c) => c.len_utf8(),
            Cdl::Named(escape) => escape.len(),
            Cdl::Octal(_) => 4,
        })
        .sum();
    escaped + 4
}

fn push_attribute(
    out: &mut Vec<Hdf5Attribute>,
    attr: Hdf5Attribute,
) -> Result<(), FieldglassError> {
    if out.len() >= MAX_ATTRIBUTES {
        return Err(past_limit(
            "attributes in one HDF5 object",
            MAX_ATTRIBUTES as u64,
        ));
    }
    out.push(attr);
    Ok(())
}

/// Decode a possibly null-terminated, possibly null-padded name as UTF-8.
fn decode_name(raw: &[u8]) -> String {
    let end = raw.iter().position(|&b| b == 0).unwrap_or(raw.len());
    String::from_utf8_lossy(&raw[..end]).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::NcType;

    /// Parse an attribute message that reads no global heap.
    fn parse(msg: &[u8]) -> Result<Hdf5Attribute, FieldglassError> {
        parse_noted(msg).map(|(attr, _)| attr)
    }

    /// [`parse`], with why the attribute was read as its first element only,
    /// when it was.
    fn parse_noted(msg: &[u8]) -> Result<(Hdf5Attribute, Option<Refusal>), FieldglassError> {
        parse_attribute_message(
            msg,
            8,
            &mut HeapText::new(&[][..], &Hdf5Probe::new(0, 8, 8)),
        )
        .map_err(NotRead::into_error)
    }

    /// Build an inline (version 1, padded) attribute message.
    fn attr_v1(name: &str, datatype: &[u8], dataspace: &[u8], data: &[u8]) -> Vec<u8> {
        let mut v = vec![1u8, 0];
        v.extend_from_slice(&(name.len() as u16).to_le_bytes());
        v.extend_from_slice(&(datatype.len() as u16).to_le_bytes());
        v.extend_from_slice(&(dataspace.len() as u16).to_le_bytes());
        let pad = |v: &mut Vec<u8>, n: usize| v.resize(v.len() + (n.next_multiple_of(8) - n), 0);
        v.extend_from_slice(name.as_bytes());
        pad(&mut v, name.len());
        v.extend_from_slice(datatype);
        pad(&mut v, datatype.len());
        v.extend_from_slice(dataspace);
        pad(&mut v, dataspace.len());
        v.extend_from_slice(data);
        v
    }

    /// Build a version-3 (charset byte, unpadded) attribute message.
    fn attr_v3(name: &str, datatype: &[u8], dataspace: &[u8], data: &[u8]) -> Vec<u8> {
        let mut v = vec![3u8, 0];
        v.extend_from_slice(&(name.len() as u16).to_le_bytes());
        v.extend_from_slice(&(datatype.len() as u16).to_le_bytes());
        v.extend_from_slice(&(dataspace.len() as u16).to_le_bytes());
        v.push(0); // name charset
        v.extend_from_slice(name.as_bytes());
        v.extend_from_slice(datatype);
        v.extend_from_slice(dataspace);
        v.extend_from_slice(data);
        v
    }

    /// Fixed-point datatype message (signed, given size and bit field),
    /// full precision at offset 0.
    fn dt_int_with(bit_field: u8, size: u32) -> Vec<u8> {
        let mut v = vec![(1 << 4), bit_field, 0, 0]; // class 0
        v.extend_from_slice(&size.to_le_bytes());
        v.extend_from_slice(&0u16.to_le_bytes()); // bit offset
        v.extend_from_slice(&((size * 8) as u16).to_le_bytes()); // bit precision
        v
    }
    /// Little-endian fixed-point datatype message (signed, given size).
    fn dt_int(size: u32) -> Vec<u8> {
        dt_int_with(0x08, size)
    }
    /// IEEE binary64, little-endian, with its layout properties.
    fn dt_double() -> Vec<u8> {
        // class 1; normalization "implied" (bits 4-5 = 2); sign at bit 63.
        let mut v = vec![(1 << 4) | 1, 0x20, 63, 0];
        v.extend_from_slice(&8u32.to_le_bytes());
        v.extend_from_slice(&0u16.to_le_bytes()); // bit offset
        v.extend_from_slice(&64u16.to_le_bytes()); // bit precision
        v.extend_from_slice(&[52, 11, 0, 52]); // exponent loc/size, mantissa loc/size
        v.extend_from_slice(&1023u32.to_le_bytes()); // exponent bias
        v
    }
    fn dt_string(size: u32) -> Vec<u8> {
        let mut v = vec![(1 << 4) | 3, 0x00, 0, 0]; // class 3
        v.extend_from_slice(&size.to_le_bytes());
        v
    }
    fn ds_scalar() -> Vec<u8> {
        vec![1u8, 0, 0, 0, 0, 0, 0, 0]
    }

    /// [`Refusal::joins_any_detail`] holds of exactly the refusals that
    /// [`Refusal::same`] joins whatever their errors say (#2340). Each kind,
    /// with each error class it is built with, is tried with two different
    /// texts; the match in `pair` names every variant, so a new one fails to
    /// build until it is added here.
    #[test]
    fn joins_any_detail_is_what_same_joins_regardless_of_text() {
        type Make = fn(FieldglassError) -> Refusal;
        fn pair(sample: &Refusal) -> Make {
            match sample {
                Refusal::Cap(_) => Refusal::Cap,
                Refusal::Damaged(_) => Refusal::Damaged,
                Refusal::Version(_) => Refusal::Version,
                Refusal::Shared(_) => Refusal::Shared,
                Refusal::Shape(_) => Refusal::Shape,
                Refusal::Record(Part::Message, _) => |e| Refusal::Record(Part::Message, e),
                Refusal::Record(Part::Type, _) => |e| Refusal::Record(Part::Type, e),
                Refusal::Record(Part::Value, _) => |e| Refusal::Record(Part::Value, e),
            }
        }
        let errors: [fn(&str) -> FieldglassError; 2] = [
            |m| FieldglassError::Parse(m.into()),
            |m| FieldglassError::UnsupportedSection(m.into()),
        ];
        let samples = [
            Refusal::Cap(FieldglassError::Parse(String::new())),
            Refusal::Damaged(FieldglassError::Parse(String::new())),
            Refusal::Version(FieldglassError::Parse(String::new())),
            Refusal::Shared(FieldglassError::Parse(String::new())),
            Refusal::Shape(FieldglassError::Parse(String::new())),
            Refusal::Record(Part::Message, FieldglassError::Parse(String::new())),
            Refusal::Record(Part::Type, FieldglassError::Parse(String::new())),
            Refusal::Record(Part::Value, FieldglassError::Parse(String::new())),
        ];
        for sample in &samples {
            let make = pair(sample);
            for error in errors {
                let (a, b) = (make(error("one")), make(error("two")));
                assert_eq!(a.same(&b), a.joins_any_detail(), "{a:?} and {b:?}");
                assert_eq!(a.joins_any_detail(), b.joins_any_detail(), "{a:?}");
            }
        }
    }

    /// A line that joins damaged attributes whatever their parse errors
    /// gives the error only when it holds one attribute (#2340): for two,
    /// it would give the first one's reason for both. Each kind that joins
    /// so: a damaged string, shape, or shared message.
    #[test]
    fn a_line_of_several_damaged_attributes_gives_no_one_reason() {
        // Each kind, what its line says, and how it gives the error.
        type Kind = fn(FieldglassError) -> Refusal;
        let kinds: [(Kind, &str, &str); 3] = [
            (Refusal::Damaged, DAMAGED, "parse error: first"),
            (Refusal::Shape, SHAPE_DAMAGED, "parse error: first"),
            (Refusal::Shared, SHARED_DAMAGED, "first"),
        ];
        for (refusal, said, detail) in kinds {
            let damage = |m: &str| refusal(FieldglassError::Parse(m.into()));
            let mut one = Unread { cuts: Vec::new() };
            one.push(Some("a".into()), damage("first"), false);
            assert_eq!(
                one.reason(),
                format!("attribute \"a\" not read: {said} ({detail}).")
            );
            let mut two = Unread { cuts: Vec::new() };
            two.push(Some("a".into()), damage("first"), false);
            two.push(Some("b".into()), damage("second"), false);
            two.push(None, damage("third"), false);
            assert_eq!(two.cuts.len(), 1, "{said}: one line");
            assert_eq!(
                two.reason(),
                format!("attributes \"a\", \"b\" and 1 more not read: {said}.")
            );
            assert_eq!(two.reason(), two.brief_reason());
        }
    }

    /// An attribute whose dataspace does not parse is named as left out,
    /// under one refusal for all of them, with the parse error in the
    /// detailed reason when it is the only one (#2323, #2340). A dataspace version above the newest is named
    /// as not read. A null dataspace, valid and holding no value, is left out
    /// without a word, as before.
    #[test]
    fn an_attribute_whose_dataspace_does_not_parse_is_named() {
        let int = |name: &str, dataspace: &[u8]| {
            attr_v1(name, &dt_int(4), dataspace, &5i32.to_le_bytes())
        };
        // Scalar and null, each stating rank 1, and a dataspace version 3.
        let bodies = [
            int("a", &[2, 1, 0, 0, 0, 0, 0, 0]),
            int("b", &[2, 1, 0, 2, 0, 0, 0, 0]),
            int("c", &[3, 0, 0, 0, 0, 0, 0, 0]),
            int("d", &[2, 0, 0, 2]),
            int("e", &ds_scalar()),
        ];
        let got = listing(&[], &bodies);
        let names: Vec<&str> = got.attributes.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, ["e"]);
        let unread = got.unread.expect("attributes left out");
        assert_eq!(
            unread.reason(),
            "attributes \"a\", \"b\" not read: the file's record of the attribute's \
             shape is damaged; attribute \"c\" not read: HDF5 dataspace message version 3 \
             is above the highest this build knows (2), so it may come from a newer edition \
             of the format."
        );
        assert_eq!(
            unread.brief_reason(),
            "attributes \"a\", \"b\" not read: the file's record of the attribute's \
             shape is damaged; attribute \"c\" not read: HDF5 dataspace message version 3 \
             is above the highest this build knows (2), so it may come from a newer edition \
             of the format."
        );
    }

    /// An attribute whose message layout, datatype or value does not parse is
    /// named as left out with the part that is damaged, where it was dropped
    /// without a word (#2331). One whose name runs past its message is
    /// counted unnamed, and a datatype this listing does not show, a compound
    /// one here, is still skipped without a word.
    #[test]
    fn an_attribute_whose_type_value_or_message_does_not_parse_is_named() {
        let five = 5i32.to_le_bytes();
        // Class 12, which the format reserves.
        let mut reserved = dt_int(4);
        reserved[0] = (1 << 4) | 12;
        // Class 6, compound: valid, and not shown.
        let mut compound = dt_int(4);
        compound[0] = (1 << 4) | 6;
        // A version-3 message whose datatype size runs past its end: its name
        // is still read, after the charset byte only version 3 has.
        let mut overrun = attr_v3("m", &dt_int(4), &ds_scalar(), &five);
        overrun[4..6].copy_from_slice(&u16::MAX.to_le_bytes());
        // A version-1 message whose name runs past its end.
        let mut nameless = attr_v1("n", &dt_int(4), &ds_scalar(), &five);
        nameless[2..4].copy_from_slice(&u16::MAX.to_le_bytes());
        let bodies = [
            attr_v1("t", &reserved, &ds_scalar(), &five),
            attr_v3("u", &dt_int(4), &ds_scalar(), &five[..2]),
            overrun,
            nameless,
            attr_v1("s", &compound, &ds_scalar(), &five),
            attr_v1("e", &dt_int(4), &ds_scalar(), &five),
        ];
        let got = listing(&[], &bodies);
        let names: Vec<&str> = got.attributes.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, ["e"]);
        let unread = got.unread.expect("attributes left out");
        assert_eq!(
            unread.reason(),
            "attribute \"t\" not read: the file's record of the attribute's type is damaged \
             (parse error: HDF5 datatype class 12 is reserved: the format specification \
             (version 4.0) defines classes 0 to 11); attribute \"u\" not read: the file's \
             record of the attribute's value is damaged (parse error: attribute value past \
             end of message); attributes \"m\" and 1 more not read: the file's record of the \
             attribute is damaged."
        );
        assert_eq!(
            unread.brief_reason(),
            "attribute \"t\" not read: the file's record of the attribute's type is \
             damaged; attribute \"u\" not read: the file's record of the attribute's value \
             is damaged; attributes \"m\" and 1 more not read: the file's record of the \
             attribute is damaged."
        );
        let lost = unread.names();
        assert_eq!(lost.names().collect::<Vec<_>>(), ["t", "u", "m"]);
        assert_eq!(lost.unnamed(), 1);
    }

    /// An object with more than the 1,048,576 attributes this reader holds
    /// is past its limit, not damaged (#2489).
    #[test]
    fn attributes_past_this_readers_limit_are_a_limit() {
        let msg = attr_v1("a", &dt_int(4), &ds_scalar(), &5i32.to_le_bytes());
        let attr = parse(&msg).unwrap();
        let mut out = vec![attr.clone(); MAX_ATTRIBUTES - 1];
        push_attribute(&mut out, attr.clone()).expect("the last one fits");
        let err = push_attribute(&mut out, attr).unwrap_err();
        assert!(
            matches!(
                &err,
                FieldglassError::Array(ArrayError::ListingMayBeTooLarge { what, limit, .. })
                    if *what == "attributes in one HDF5 object" && *limit == 1 << 20
            ),
            "{err:?}"
        );
    }

    #[test]
    fn decodes_v1_scalar_int() {
        let msg = attr_v1("version", &dt_int(4), &ds_scalar(), &5i32.to_le_bytes());
        let a = parse(&msg).unwrap();
        assert_eq!(a.name, "version");
        assert_eq!(a.datatype.nc_type, NcType::Int);
        assert_eq!(a.value, "5");
    }

    #[test]
    fn decodes_v3_scalar_double() {
        let msg = attr_v3("scale", &dt_double(), &ds_scalar(), &0.25f64.to_le_bytes());
        let a = parse(&msg).unwrap();
        assert_eq!(a.name, "scale");
        assert_eq!(a.datatype.nc_type, NcType::Double);
        assert_eq!(a.value, "0.25");
    }

    #[test]
    fn decodes_string_attribute() {
        let text = b"meters";
        let msg = attr_v3("units", &dt_string(text.len() as u32), &ds_scalar(), text);
        let a = parse(&msg).unwrap();
        assert_eq!(a.name, "units");
        assert_eq!(a.value, "meters");
    }

    #[test]
    fn decodes_big_endian_value() {
        // Big-endian datatype: byte-order bit set; value bytes are big-endian.
        let dt = dt_int_with(0x09, 4); // signed + big-endian
        let msg = attr_v3("be", &dt, &ds_scalar(), &7i32.to_be_bytes());
        let a = parse(&msg).unwrap();
        assert_eq!(a.value, "7");
    }

    /// An attribute whose message or datatype version is refused is named as
    /// left out, with the reason, where it was dropped without a word
    /// (#1061, #1569). A datatype this reader does not decode, such as a
    /// variable-length sequence, is still not named.
    #[test]
    fn an_attribute_with_a_refused_version_is_named_not_dropped() {
        let ok = attr_v3("good", &dt_int(4), &ds_scalar(), &1i32.to_le_bytes());
        let with_version = |version: u8| {
            let mut datatype = dt_int(4);
            datatype[0] = (version << 4) | (datatype[0] & 0x0f);
            datatype
        };
        let datatype_v6 = attr_v3("newer_type", &with_version(6), &ds_scalar(), &[1, 0, 0, 0]);
        let datatype_v0 = attr_v3("zero_type", &with_version(0), &ds_scalar(), &[1, 0, 0, 0]);
        let mut message_v9 = attr_v3("newer_message", &dt_int(4), &ds_scalar(), &[1, 0, 0, 0]);
        message_v9[0] = 9;
        let mut message_v0 = message_v9.clone();
        message_v0[0] = 0;
        let sequence = attr_v3("seq", &dt_vlen_sequence(), &ds_scalar(), &[0; 16]);
        let got = listing(
            &[],
            &[
                ok,
                datatype_v6,
                datatype_v0,
                message_v9,
                message_v0,
                sequence,
            ],
        );
        assert_eq!(
            got.attributes
                .iter()
                .map(|a| a.name.as_str())
                .collect::<Vec<_>>(),
            ["good"]
        );
        let unread = got.unread.expect("the refused versions are named");
        let reason = unread.reason();
        assert!(reason.contains("newer_type"), "{reason}");
        assert!(reason.contains("zero_type"), "{reason}");
        assert!(reason.contains("newer edition"), "{reason}");
        assert!(reason.contains("version 0 is not a version"), "{reason}");
        assert!(!reason.contains("seq"), "{reason}");
        // The message with its own version refused has no readable name.
        assert_eq!(unread.notes(false).unnamed(), 2, "{reason}");
    }

    /// The variable-length string path reads its datatype apart from
    /// `decode`, and refuses a version the same way: the attribute is named,
    /// not dropped, and its heap text is never read (#1061).
    #[test]
    fn a_vlen_string_attribute_with_a_refused_version_is_named() {
        for (version, text) in [(0u8, "version 0 is not a version"), (6, "newer edition")] {
            let mut datatype = dt_vlen_string();
            datatype[0] = (version << 4) | (datatype[0] & 0x0f);
            let body = attr_v3("calendar", &datatype, &ds_scalar(), &id(5, 0, 1));
            let got = listing(&[], &[body]);
            assert!(got.attributes.is_empty());
            let reason = got.unread.expect("named").reason();
            assert!(
                reason.contains("calendar") && reason.contains(text),
                "{reason}"
            );
        }
    }

    /// A string whose global-heap collection is of a version this build does
    /// not read is named as not read, with that reason, where it was dropped
    /// without a word (#1061). Version 0 of a collection is damage.
    #[test]
    fn a_string_in_a_collection_of_another_version_is_named() {
        for (version, text) in [
            (2u8, "global heap collection version 2 is above the highest"),
            (0, "the file's record of the text is damaged"),
        ] {
            let mut file = collection(&[(1, b"noleap")]);
            file[4] = version;
            let body = attr_v3("calendar", &dt_vlen_string(), &ds_scalar(), &id(6, 0, 1));
            let got = listing(&file, &[body]);
            assert!(got.attributes.is_empty(), "version {version}");
            let reason = got.unread.expect("named").reason();
            assert!(
                reason.contains("calendar") && reason.contains(text),
                "version {version}: {reason}"
            );
        }
    }

    /// What the note says for a refused version, word for word: the reader's
    /// text without an error-kind prefix, and a version no edition defines
    /// read briefly as damage when the parse detail is not wanted (#1604).
    #[test]
    fn the_note_for_a_refused_version_has_no_error_kind_prefix() {
        let with_version = |version: u8| {
            let mut datatype = dt_int(4);
            datatype[0] = (version << 4) | (datatype[0] & 0x0f);
            attr_v3("x", &datatype, &ds_scalar(), &[1, 0, 0, 0])
        };
        let newer = listing(&[], &[with_version(6)]).unread.expect("named");
        let newer_text = "attribute \"x\" not read: HDF5 datatype message version 6 is \
            above the highest this build knows (5), so it may come from a newer \
            edition of the format.";
        assert_eq!(newer.notes(true).to_string(), newer_text);
        assert_eq!(newer.notes(false).to_string(), newer_text);
        let zero = listing(&[], &[with_version(0)]).unread.expect("named");
        assert_eq!(
            zero.notes(true).to_string(),
            "attribute \"x\" not read: the file's record of the attribute's version is \
             damaged (HDF5 datatype message version 0 is not a version (the format \
             specification defines 1 to 5))."
        );
        assert_eq!(
            zero.notes(false).to_string(),
            "attribute \"x\" not read: the file's record of the attribute's version is damaged."
        );
    }

    #[test]
    fn an_attribute_version_follows_the_specification() {
        // Versions 1 to 3 are defined; 0 is not a version, and 4 and above
        // may be a newer edition (#1061).
        for (version, damaged) in [(0u8, true), (4, false), (9, false), (255, false)] {
            let mut msg = attr_v3("x", &dt_int(4), &ds_scalar(), &1i32.to_le_bytes());
            msg[0] = version;
            // `parse` would hide the class: an attribute message that does
            // not parse is left out of the listing, whichever class it has.
            let err = split_attribute_message(&msg).err().unwrap();
            if damaged {
                assert!(
                    matches!(err, FieldglassError::Parse(_)),
                    "{version}: {err:?}"
                );
            } else {
                assert!(
                    matches!(err, FieldglassError::UnsupportedSection(_)),
                    "{version}: {err:?}"
                );
            }
        }
    }

    /// Shared messages one object's attributes read through are held to
    /// `MAX_METADATA_BYTES` together (#2290): the one that passes it is
    /// refused as past the cap, and once it is passed nothing more is read.
    #[test]
    fn shared_messages_are_charged_to_one_budget() {
        let past = |r: Result<Vec<u8>, NotRead>| {
            matches!(
                r,
                Err(NotRead::Refused(FieldglassError::Array(
                    ArrayError::ListingMayBeTooLarge {
                        what: SHARED_BYTES,
                        ..
                    }
                )))
            )
        };
        let mut budget = SharedReads::default();
        assert_eq!(
            charged(&mut budget, |_| Ok(vec![0; 8])).ok(),
            Some(vec![0; 8])
        );
        assert_eq!(budget.bytes, 8);
        budget.bytes = MAX_METADATA_BYTES - 4;
        assert!(past(charged(&mut budget, |_| Ok(vec![0; 8]))));
        assert!(past(charged(&mut budget, |_| panic!("read past the cap"))));
        // A failed read is the shared message's, not the budget's.
        let mut budget = SharedReads::default();
        assert!(matches!(
            charged(&mut budget, |_| Err(FieldglassError::Parse("x".into()))),
            Err(NotRead::Shared(FieldglassError::Parse(_)))
        ));
    }

    /// While a declined dataset's attributes are read (#2273), shared
    /// messages are charged to their own count, not the listing's: one spent
    /// does not refuse the other.
    #[test]
    fn a_declined_datasets_shared_reads_are_charged_apart() {
        let past = |r: Result<Vec<u8>, NotRead>, what: &str| {
            matches!(
                r,
                Err(NotRead::Refused(FieldglassError::Array(
                    ArrayError::ListingMayBeTooLarge { what: w, .. }
                ))) if w == what
            )
        };
        let mut budget = SharedReads::default();
        budget.bytes = MAX_METADATA_BYTES + 1;
        budget.declined.active = true;
        assert_eq!(
            charged(&mut budget, |_| Ok(vec![0; 8])).ok(),
            Some(vec![0; 8])
        );
        assert_eq!(budget.declined.bytes, 8);
        assert_eq!(budget.bytes, MAX_METADATA_BYTES + 1);
        budget.declined.bytes = MAX_METADATA_BYTES - 4;
        assert!(past(
            charged(&mut budget, |_| Ok(vec![0; 8])),
            DECLINED_SHARED_BYTES
        ));
        budget.declined.active = false;
        budget.bytes = 0;
        assert!(charged(&mut budget, |_| Ok(vec![0; 8])).is_ok());
        assert_eq!(budget.bytes, 8);
    }

    /// A declined dataset's attributes are read with their own budget
    /// (#2273): with the listing's budget for shared messages spent, the
    /// shared `big` of a dataset left out is still read, and charged apart.
    #[test]
    fn a_declined_dataset_reads_with_its_own_budget() {
        let file: &[u8] = include_bytes!("../../tests/fixtures/hdf5_sohm_declined.h5");
        let probe = crate::hdf5::probe(file).unwrap();
        let children = crate::hdf5::group::all_children(file, &probe).unwrap();
        let address = children
            .iter()
            .find(|c| c.name == "a0000")
            .unwrap()
            .object_header_address;
        let mut ranges = ClaimedRanges::default();
        ranges.shared().bytes = MAX_METADATA_BYTES + 1;
        let mut bodies =
            message_bodies_named_in(file, address, &probe, &mut ranges, &["big"]).unwrap();
        let listed = bodies.parse(&mut HeapText::new(file, &probe)).unwrap();
        assert!(listed.unread.is_none());
        assert_eq!(listed.attributes.len(), 1);
        assert_eq!(ranges.shared().bytes, MAX_METADATA_BYTES + 1);
        assert!(ranges.shared().declined.bytes > 56_000);
        assert!(!ranges.shared().declined.active);
    }

    /// A body kept for its name (#2273): one named and not wanted is passed
    /// over, and one whose name cannot be split is kept, as it may be wanted.
    #[test]
    fn only_the_wanted_names_are_kept() {
        let probe = Hdf5Probe::new(0, 8, 8);
        let mut reads = SharedReads::default();
        let mut bodies = Bodies {
            only: Some(&["CLASS"]),
            ..Bodies::default()
        };
        let source: &[u8] = &[];
        let wanted = attr_v3("CLASS", &dt_int(4), &ds_scalar(), &[1, 0, 0, 0]);
        let unwanted = attr_v3("units", &dt_int(4), &ds_scalar(), &[1, 0, 0, 0]);
        for body in [wanted.clone(), unwanted, vec![9]] {
            bodies.add(source, &probe, Ok(body), &mut reads).unwrap();
        }
        assert_eq!(bodies.messages, [wanted, vec![9]]);
    }

    #[test]
    fn rejects_truncated_value() {
        // Declares a 4-byte int but supplies only 2 value bytes.
        let msg = attr_v3("short", &dt_int(4), &ds_scalar(), &[1, 2]);
        assert!(parse(&msg).is_err());
    }

    // Variable-length string attributes (#1549). The file is a global-heap
    // collection at offset 0, as `global_heap`'s own tests lay one out, and
    // each attribute message holds IDs into it.

    /// A `GCOL` collection at offset 0 holding `objects` as `(index, data)`,
    /// then the index-0 free-space object that ends the run.
    fn collection(objects: &[(u16, &[u8])]) -> Vec<u8> {
        let mut v = b"GCOL".to_vec();
        v.extend_from_slice(&[1, 0, 0, 0]); // version + reserved
        v.extend_from_slice(&0u64.to_le_bytes()); // collection size, patched below
        for &(index, data) in objects {
            v.extend_from_slice(&index.to_le_bytes());
            v.extend_from_slice(&[1, 0, 0, 0, 0, 0]); // reference count + reserved
            v.extend_from_slice(&(data.len() as u64).to_le_bytes());
            v.extend_from_slice(data);
            v.resize(v.len().next_multiple_of(8), 0);
        }
        v.extend_from_slice(&[0u8; 16]); // free-space object
        let total = v.len() as u64;
        v[8..16].copy_from_slice(&total.to_le_bytes());
        v
    }

    /// A variable-length string datatype (class 9, type 1, UTF-8) over a
    /// one-byte base, as libhdf5 writes `NC_STRING`.
    fn dt_vlen_string() -> Vec<u8> {
        let mut v = vec![(1 << 4) | 9, 0x01, 0x01, 0];
        v.extend_from_slice(&16u32.to_le_bytes());
        v.extend_from_slice(&dt_string(1));
        v
    }

    /// A variable-length sequence (type 0) of the same base: not a string.
    fn dt_vlen_sequence() -> Vec<u8> {
        let mut v = dt_vlen_string();
        v[1] = 0x00;
        v
    }

    /// A version-1 simple dataspace of one dimension of `n`.
    fn ds_1d(n: u64) -> Vec<u8> {
        let mut v = vec![1u8, 1, 0, 0, 0, 0, 0, 0];
        v.extend_from_slice(&n.to_le_bytes());
        v
    }

    /// One global-heap ID: string length, collection address, object index.
    fn id(len: u32, collection: u64, index: u32) -> Vec<u8> {
        let mut v = len.to_le_bytes().to_vec();
        v.extend_from_slice(&collection.to_le_bytes());
        v.extend_from_slice(&index.to_le_bytes());
        v
    }

    /// The attributes `parse_bodies` lists from `bodies` over `file`.
    fn listed(file: &[u8], bodies: &[Vec<u8>]) -> Vec<(String, String)> {
        listing(file, bodies)
            .attributes
            .into_iter()
            .map(|a| (a.name, a.value))
            .collect()
    }

    /// Everything `parse_bodies` gives for `bodies` over `file`.
    fn listing(file: &[u8], bodies: &[Vec<u8>]) -> Listed {
        parse_bodies(bodies, &mut HeapText::new(file, &Hdf5Probe::new(0, 8, 8))).unwrap()
    }

    /// The names a listing left out over a cap, and the refusal they met,
    /// for a listing that met one cap.
    fn unread(listed: &Listed) -> (&[String], &FieldglassError) {
        let unread = listed.unread.as_ref().expect("a cap left attributes out");
        let [cut] = unread.cuts.as_slice() else {
            panic!("one refusal: {unread:?}");
        };
        let Refusal::Cap(refusal) = &cut.refusal else {
            panic!("a cap, not damage: {cut:?}");
        };
        (&cut.names, refusal)
    }

    fn vlen_parse(file: &[u8], msg: &[u8]) -> Result<Hdf5Attribute, FieldglassError> {
        parse_attribute_message(msg, 8, &mut HeapText::new(file, &Hdf5Probe::new(0, 8, 8)))
            .map(|(attr, _)| attr)
            .map_err(NotRead::into_error)
    }

    #[test]
    fn decodes_scalar_and_one_element_vlen_strings() {
        let file = collection(&[(1, b"noleap"), (2, b"K")]);
        let scalar = attr_v1("calendar", &dt_vlen_string(), &ds_scalar(), &id(6, 0, 1));
        let one = attr_v3("units", &dt_vlen_string(), &ds_1d(1), &id(1, 0, 2));
        let a = vlen_parse(&file, &scalar).unwrap();
        assert_eq!(a.value, "noleap");
        assert_eq!(a.datatype.nc_type, NcType::Char);
        assert!(a.values.is_empty() && !a.is_string_array());
        let a = vlen_parse(&file, &one).unwrap();
        assert_eq!(a.value, "K");
        assert!(!a.is_string_array());
    }

    /// The string is its whole object, and stops at a NUL as netCDF-C's C
    /// string does. An ID whose length is shorter or longer than the object
    /// is refused rather than read as a prefix (#1557), as libhdf5 2.0.0
    /// refuses it ("Expected global heap object size does not match").
    #[test]
    fn a_vlen_string_is_its_whole_object() {
        let file = collection(&[(1, b"abc\0def")]);
        let nul = attr_v3("s", &dt_vlen_string(), &ds_scalar(), &id(7, 0, 1));
        assert_eq!(vlen_parse(&file, &nul).unwrap().value, "abc");
        for len in [2, 6, 8] {
            let wrong = attr_v3("s", &dt_vlen_string(), &ds_scalar(), &id(len, 0, 1));
            let err = vlen_parse(&file, &wrong).unwrap_err();
            assert!(err.to_string().contains("does not match"), "{len}: {err}");
        }
    }

    #[test]
    fn several_vlen_strings_are_their_cdl() {
        let file = collection(&[(1, b"a"), (2, b"b, c"), (3, br#"q"\x"#)]);
        let mut data = id(1, 0, 1);
        data.extend(id(4, 0, 2));
        data.extend(id(4, 0, 3));
        let msg = attr_v3("tags", &dt_vlen_string(), &ds_1d(3), &data);
        let a = vlen_parse(&file, &msg).unwrap();
        assert_eq!(a.value, r#""a", "b, c", "q\"\\x""#);
        assert!(a.is_string_array());
        assert_eq!(a.strings(), ["a", "b, c", r#"q"\x"#], "each element bare");
    }

    /// The elements come back from the CDL exactly, whatever they hold: every
    /// ASCII character, each escape, text past ASCII, an empty element, and
    /// the `", "` that separates two elements inside one.
    #[test]
    fn a_string_list_reads_back_from_its_cdl() {
        let ascii: String = (1u8..=0x7f).map(char::from).collect();
        let lists: [&[&str]; 4] = [
            &[
                "line1\nline2",
                "tab\there",
                "it's",
                "\u{8}\u{c}\r\u{b}",
                "\u{1}bell\u{7}\u{1b}\u{7f}",
                "q\"\\",
                "température",
            ],
            &[&ascii, "", "\", \"", "\\001"],
            &["", ""],
            &["good", "suspect, flagged", "quoted \"bad\""],
        ];
        for list in lists {
            let owned: Vec<String> = list.iter().map(|s| s.to_string()).collect();
            let cdl = render_strings(owned.clone());
            assert_eq!(elements_of(&cdl), Some(owned), "{cdl}");
        }
    }

    /// Every element of `cdl`, or `None` when it is not the CDL
    /// `render_strings` writes.
    fn elements_of(cdl: &str) -> Option<Vec<String>> {
        let mut all = Vec::new();
        cdl_elements(cdl, |s| all.push(s)).then_some(all)
    }

    /// Text that is not exactly the CDL `render_strings` writes is refused
    /// rather than read as something near it: among others, an octal escape
    /// for a character with a named one, an escaped character `cdl_char`
    /// writes plain, a bare `'`, and a raw control character.
    #[test]
    fn text_that_is_not_a_string_list_is_refused() {
        for text in [
            "",
            "plain",
            r#""open"#,
            r#""a","b""#,
            r#""a", "b"x"#,
            r#""a" "b""#,
            r#""a", "#,
            r#""\q""#,
            r#""\08""#,
            r#""\200""#,
            r#""\01""#,
            "\"a\\",
            r#""\012""#,
            r#""\134""#,
            r#""\101""#,
            r#""it's""#,
            "\"line1\nline2\"",
            "\"\u{1}\"",
            "\"\u{7f}\"",
        ] {
            assert_eq!(elements_of(text), None, "{text:?}");
        }
    }

    /// A single string, a numeric attribute and an empty array: what
    /// [`Hdf5Attribute::strings`] gives for each.
    #[test]
    fn strings_of_a_single_string_a_number_and_an_empty_array() {
        let file = collection(&[(1, b"noleap")]);
        let scalar = attr_v1("calendar", &dt_vlen_string(), &ds_scalar(), &id(6, 0, 1));
        assert_eq!(vlen_parse(&file, &scalar).unwrap().strings(), ["noleap"]);
        // One string that reads like the CDL of two is still one string.
        let file = collection(&[(1, br#""a", "b""#)]);
        let like = attr_v1("s", &dt_vlen_string(), &ds_scalar(), &id(8, 0, 1));
        assert_eq!(vlen_parse(&file, &like).unwrap().strings(), [r#""a", "b""#]);
        let msg = attr_v3("s", &dt_string(1), &ds_1d(2), b"xy");
        assert_eq!(parse(&msg).unwrap().strings(), ["x", "y"]);
        let empty = attr_v3("s", &dt_string(1), &ds_1d(0), b"");
        assert!(parse(&empty).unwrap().strings().is_empty(), "no strings");
        let empty = attr_v3("s", &dt_vlen_string(), &ds_1d(0), b"");
        assert!(vlen_parse(&file, &empty).unwrap().strings().is_empty());
        let number = attr_v3("n", &dt_int(4), &ds_1d(2), &[1, 0, 0, 0, 2, 0, 0, 0]);
        assert!(parse(&number).unwrap().strings().is_empty());
    }

    /// The first strings of a long list and how many there are, without
    /// holding the rest: a million empty strings, as a 1 MB h5py file can
    /// state them, give their count and the first few (#1733).
    #[test]
    fn a_prefix_of_a_list_counts_the_rest() {
        const COUNT: usize = 1_000_000;
        let msg = attr_v3("e", &dt_string(1), &ds_1d(COUNT as u64), &vec![0u8; COUNT]);
        let list = parse(&msg).unwrap();
        assert!(list.is_string_array());
        let (first, count) = list.strings_prefix(3);
        assert_eq!((first, count), (vec![String::new(); 3], COUNT));
        assert_eq!(list.strings().len(), COUNT);
        let msg = attr_v3("s", &dt_string(1), &ds_1d(2), b"xy");
        assert_eq!(
            parse(&msg).unwrap().strings_prefix(5),
            (vec!["x".into(), "y".into()], 2)
        );
        let number = attr_v3("n", &dt_int(4), &ds_1d(1), &[1, 0, 0, 0]);
        assert_eq!(parse(&number).unwrap().strings_prefix(5), (vec![], 0));
    }

    /// Every character netCDF-C's `pr_att_string` escapes is escaped the same
    /// way: the named C escapes, `'`, and other control characters in octal.
    /// Text past ASCII is printed as it is.
    #[test]
    fn a_string_list_escapes_as_ncdump_does() {
        let strings = [
            "line1\nline2",
            "tab\there",
            "it's",
            "\u{8}\u{c}\r\u{b}",
            "\u{1}bell\u{7}\u{1b}\u{7f}",
            "q\"\\",
            "température",
        ];
        let got = render_strings(strings.iter().map(|s| s.to_string()).collect());
        assert_eq!(
            got,
            r#""line1\nline2", "tab\there", "it\'s", "\b\f\r\v", "\001bell\007\033\177", "q\"\\", "température""#
        );
        // And the budget charges exactly what is written.
        let charged: usize = strings.iter().map(|s| cdl_len(s)).sum();
        assert_eq!(
            charged,
            got.len() + 2,
            "every element but the first has a \", \""
        );
    }

    /// The CDL of a list is held to the text budget, not only the text it
    /// escapes: two references to a 4 MiB object of `"` read 8 MiB of text
    /// but write 16 MiB of CDL, past the cap, so the list is refused. The same
    /// two references to plain text fit.
    #[test]
    fn a_string_list_is_capped_on_its_escaped_length() {
        const OBJECT: usize = 4 << 20;
        let plain = vec![b'x'; OBJECT];
        let quotes = vec![b'"'; OBJECT];
        let file = collection(&[(1, &plain), (2, &quotes)]);
        let list = |index: u32| {
            let mut data = id(OBJECT as u32, 0, index);
            data.extend(id(OBJECT as u32, 0, index));
            attr_v3("list", &dt_vlen_string(), &ds_1d(2), &data)
        };
        let fits = vlen_parse(&file, &list(1)).unwrap();
        assert_eq!(fits.value.len(), 2 * OBJECT + 6);
        let err = vlen_parse(&file, &list(2)).unwrap_err();
        assert!(err.to_string().contains("string attribute text"), "{err}");
    }

    /// A fixed-length string array's CDL is charged to the listing's text
    /// budget too. A 60,000-element array of one-byte `\x01` strings is
    /// 60,000 bytes in the file and 480,000 of CDL (`"\001", ` each), so of
    /// 35 such attributes in one listing, 34 fit under the cap. The last is
    /// kept as its first element, the text 0.6.0 read for it, and named as
    /// read in part rather than dropped (#1689).
    #[test]
    fn a_fixed_length_string_array_is_capped_on_its_cdl() {
        const COUNT: usize = 60_000;
        let msg = attr_v3("s", &dt_string(1), &ds_1d(COUNT as u64), &[1u8; COUNT]);
        let one = parse(&msg).unwrap();
        assert_eq!(one.value.len(), 8 * COUNT - 2);
        assert!(one.value.starts_with(r#""\001", "\001""#));
        let per = 8 * COUNT;
        let fit = (super::super::source::MAX_METADATA_BYTES as usize) / per;
        let mut bodies: Vec<Vec<u8>> = (0..=fit)
            .map(|i| {
                let name = format!("s{i:02}");
                attr_v3(&name, &dt_string(1), &ds_1d(COUNT as u64), &[1u8; COUNT])
            })
            .collect();
        // A small array after it fits in what is left: the one kept as its
        // first element was charged nothing (#1568).
        bodies.push(attr_v3("t", &dt_string(1), &ds_1d(2), b"xy"));
        let got = listing(&[], &bodies);
        assert_eq!(got.attributes.len(), fit + 2, "every attribute is listed");
        let t = got.attributes.iter().find(|a| a.name == "t").unwrap();
        assert_eq!(t.value, r#""x", "y""#, "read whole");
        let whole = got
            .attributes
            .iter()
            .filter(|a| a.value.len() == 8 * COUNT - 2 && a.is_string_array())
            .count();
        assert_eq!(whole, fit);
        let last = format!("s{fit:02}");
        let kept = got.attributes.iter().find(|a| a.name == last).unwrap();
        assert_eq!(kept.value, "\u{1}", "its first element");
        assert!(!kept.is_string_array(), "text, not CDL");
        let cap = FieldglassError::Array(ArrayError::listing_may_be_too_large(
            TEXT_BYTES,
            super::super::source::MAX_METADATA_BYTES,
            None,
        ));
        assert_eq!(
            got.unread.as_ref().expect("the cut is named").reason(),
            format!("attribute \"{last}\" read as the first element only: {cap}")
        );
    }

    /// Text that is not UTF-8 grows as it is decoded, each byte becoming a
    /// three-byte U+FFFD, and the growth is charged: a 6 MiB object of such
    /// bytes is 18 MiB of text, past the cap.
    #[test]
    fn non_utf8_text_is_capped_on_its_decoded_length() {
        const OBJECT: usize = 6 << 20;
        let bytes = vec![0xffu8; OBJECT];
        let file = collection(&[(1, &bytes)]);
        let msg = attr_v3(
            "s",
            &dt_vlen_string(),
            &ds_scalar(),
            &id(OBJECT as u32, 0, 1),
        );
        let err = vlen_parse(&file, &msg).unwrap_err();
        assert!(err.to_string().contains("string attribute text"), "{err}");
    }

    /// An empty string is a zero length and no heap object; libhdf5 writes the
    /// address as zero. Nothing is read, so a file with no heap at all serves.
    #[test]
    fn a_zero_length_vlen_string_is_empty_without_a_heap_read() {
        let msg = attr_v3("comment", &dt_vlen_string(), &ds_scalar(), &id(0, 0, 0));
        assert_eq!(vlen_parse(&[], &msg).unwrap().value, "");
        let undefined = attr_v3(
            "comment",
            &dt_vlen_string(),
            &ds_scalar(),
            &id(0, u64::MAX, 0),
        );
        assert_eq!(vlen_parse(&[], &undefined).unwrap().value, "");
    }

    /// Text that is not UTF-8 reads with replacement characters, as every
    /// other text attribute in this crate does, rather than being dropped.
    #[test]
    fn non_utf8_vlen_text_is_replaced_not_dropped() {
        let file = collection(&[(1, &[b'a', 0xff, b'b'])]);
        let msg = attr_v3("s", &dt_vlen_string(), &ds_scalar(), &id(3, 0, 1));
        assert_eq!(vlen_parse(&file, &msg).unwrap().value, "a\u{fffd}b");
    }

    /// Every malformed ID refuses the attribute without a panic, and the
    /// listing skips it while keeping its neighbors.
    #[test]
    fn malformed_vlen_ids_are_refused_and_skipped() {
        let file = collection(&[(1, b"noleap")]);
        let attr = |data: &[u8], ds: &[u8]| attr_v3("bad", &dt_vlen_string(), ds, data);
        let mut cut = file.clone();
        cut.truncate(20); // the collection's header claims more than the file has
        let cases: Vec<(&str, &[u8], Vec<u8>)> = vec![
            (
                "address past the file",
                &file,
                attr(&id(6, 1 << 40, 1), &ds_scalar()),
            ),
            (
                "address not a collection",
                &file,
                attr(&id(6, 8, 1), &ds_scalar()),
            ),
            (
                "index not in the collection",
                &file,
                attr(&id(6, 0, 9), &ds_scalar()),
            ),
            (
                "index 0, the free space",
                &file,
                attr(&id(6, 0, 0), &ds_scalar()),
            ),
            (
                "index past u16",
                &file,
                attr(&id(6, 0, 1 << 16 | 1), &ds_scalar()),
            ),
            (
                "length past the object",
                &file,
                attr(&id(7, 0, 1), &ds_scalar()),
            ),
            (
                "length near u32::MAX",
                &file,
                attr(&id(u32::MAX, 0, 1), &ds_scalar()),
            ),
            (
                "collection truncated",
                &cut,
                attr(&id(6, 0, 1), &ds_scalar()),
            ),
            (
                "ID cut short",
                &file,
                attr(&id(6, 0, 1)[..10], &ds_scalar()),
            ),
            (
                "more elements than IDs",
                &file,
                attr(&id(6, 0, 1), &ds_1d(2)),
            ),
            (
                "element count past usize",
                &file,
                attr(&id(6, 0, 1), &ds_1d(u64::MAX)),
            ),
        ];
        let good = attr_v3("units", &dt_string(1), &ds_scalar(), b"K");
        for (what, file, msg) in cases {
            let err = vlen_parse(file, &msg).expect_err(what);
            assert!(!matches!(err, FieldglassError::Io(_)), "{what}: {err}");
            assert_eq!(
                listed(file, &[msg, good.clone()]),
                [("units".to_string(), "K".to_string())],
                "{what}"
            );
        }
    }

    /// One object's attributes are held to `MAX_METADATA_BYTES` of text
    /// together, however often they refer to one heap object: past it, the
    /// rest are skipped rather than read, and named as left out (#1556).
    #[test]
    fn vlen_text_on_one_object_is_capped_together() {
        const OBJECT: usize = 1 << 20;
        let big = vec![b'x'; OBJECT];
        let file = collection(&[(1, &big)]);
        let refs = (super::super::source::MAX_METADATA_BYTES as usize) / OBJECT;
        let bodies: Vec<Vec<u8>> = (0..=refs)
            .map(|i| {
                let name = format!("a{i:03}");
                attr_v3(
                    &name,
                    &dt_vlen_string(),
                    &ds_scalar(),
                    &id(OBJECT as u32, 0, 1),
                )
            })
            .collect();
        let got = listing(&file, &bodies);
        assert_eq!(
            got.attributes.len(),
            refs,
            "the attribute past the cap is skipped"
        );
        assert!(got.attributes.iter().all(|a| a.value.len() == OBJECT));
        let (names, refusal) = unread(&got);
        assert_eq!(names, [format!("a{refs:03}")], "and named");
        assert!(
            matches!(
                refusal,
                FieldglassError::Array(ArrayError::ListingMayBeTooLarge { what, .. }) if *what == TEXT_BYTES
            ),
            "{refusal:?}"
        );
        let refusal = refusal.to_string();
        assert_eq!(
            got.unread.as_ref().unwrap().reason(),
            format!("attribute \"a{refs:03}\" not read: {refusal}")
        );
        // Under the cap, nothing is left out, and the listing is complete.
        let fits = listing(&file, &bodies[..refs]);
        assert!(fits.unread.is_none());
        assert_eq!(fits.attributes.len(), refs);
    }

    /// The attributes left out are named in name order, whatever order their
    /// messages come in.
    #[test]
    fn the_unread_are_named_in_name_order() {
        const OBJECT: usize = 1 << 20;
        let big = vec![b'x'; OBJECT];
        let file = collection(&[(1, &big)]);
        let refs = (super::super::source::MAX_METADATA_BYTES as usize) / OBJECT;
        let mut bodies: Vec<Vec<u8>> = (0..refs + 2)
            .map(|i| {
                attr_v3(
                    &format!("a{i:03}"),
                    &dt_vlen_string(),
                    &ds_scalar(),
                    &id(OBJECT as u32, 0, 1),
                )
            })
            .collect();
        bodies.reverse();
        let got = listing(&file, &bodies);
        assert_eq!(unread(&got).0, ["a000", "a001"]);
    }

    /// The report names at most eight unread attributes, in name order, and
    /// counts the rest.
    #[test]
    fn the_report_names_eight_and_counts_the_rest() {
        let unread = Unread {
            cuts: vec![Cut {
                names: (0..10).map(|i| format!("n{i}")).collect(),
                unnamed: 0,
                partial: false,
                refusal: Refusal::Cap(FieldglassError::Array(
                    ArrayError::listing_may_be_too_large(TEXT_BYTES, 1, None),
                )),
            }],
        };
        let reason = unread.reason();
        assert!(
            reason.starts_with(
                "attributes \"n0\", \"n1\", \"n2\", \"n3\", \"n4\", \"n5\", \"n6\", \"n7\" and 2 more not read: "
            ),
            "{reason}"
        );
        // The structured report has every name, not the eight the note shows.
        let notes = unread.notes(false);
        assert_eq!(notes.names().count(), 10);
        assert_eq!(notes.to_string(), unread.brief_reason());
    }

    /// A string that does not fit in what is left of the budget is left
    /// out, and charged nothing: a later, smaller one still reads (#1568).
    /// Kept, the failed charge put the count past the budget, and every
    /// later string was refused however short.
    #[test]
    fn a_string_past_the_budget_leaves_the_rest_its_room() {
        const MIB: usize = 1 << 20;
        let (ten, twelve) = (vec![b'x'; 10 * MIB], vec![b'y'; 12 * MIB]);
        let file = collection(&[(1, &ten), (2, &twelve), (3, b"noleap")]);
        let probe = Hdf5Probe::new(0, 8, 8);
        let mut text = HeapText::new(file.as_slice(), &probe);
        let bodies = [
            attr_v3(
                "a",
                &dt_vlen_string(),
                &ds_scalar(),
                &id(ten.len() as u32, 0, 1),
            ),
            attr_v3(
                "b",
                &dt_vlen_string(),
                &ds_scalar(),
                &id(twelve.len() as u32, 0, 2),
            ),
            attr_v3("calendar", &dt_vlen_string(), &ds_scalar(), &id(6, 0, 3)),
        ];
        let got = parse_bodies(&bodies, &mut text).unwrap();
        let names: Vec<&str> = got.attributes.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, ["a", "calendar"]);
        assert_eq!(got.attributes[1].value, "noleap");
        let (cut, refusal) = unread(&got);
        assert_eq!(cut, ["b"]);
        assert!(
            matches!(
                refusal,
                FieldglassError::Array(ArrayError::ListingMayBeTooLarge { what, .. }) if *what == TEXT_BYTES
            ),
            "{refusal:?}"
        );
        // What is counted is the text kept, and it is within the budget.
        assert_eq!(text.kept, (10 * MIB + 6) as u64);
    }

    /// An array of strings left out part way is charged nothing, not the
    /// strings read before the one that did not fit: they are not kept
    /// either. A later string that fits only once they are refunded reads.
    #[test]
    fn an_array_cut_part_way_is_charged_nothing() {
        const MIB: usize = 1 << 20;
        let (ten, four) = (vec![b'x'; 10 * MIB], vec![b'y'; 4 * MIB]);
        let file = collection(&[(1, &ten), (2, &four)]);
        let probe = Hdf5Probe::new(0, 8, 8);
        let mut text = HeapText::new(file.as_slice(), &probe);
        let four_id = id(four.len() as u32, 0, 2);
        let pair = [four_id.clone(), four_id.clone()].concat();
        let bodies = [
            attr_v3(
                "a",
                &dt_vlen_string(),
                &ds_scalar(),
                &id(ten.len() as u32, 0, 1),
            ),
            // 10 + 4 fits, and 10 + 4 + 4 does not.
            attr_v3("b", &dt_vlen_string(), &ds_1d(2), &pair),
            // 10 + 4 fits only if `b`'s first string was refunded.
            attr_v3("c", &dt_vlen_string(), &ds_scalar(), &four_id),
        ];
        let got = parse_bodies(&bodies, &mut text).unwrap();
        let names: Vec<&str> = got.attributes.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, ["a", "c"]);
        assert_eq!(unread(&got).0, ["b"]);
        assert_eq!(text.kept, (14 * MIB) as u64);
        let kept: usize = got.attributes.iter().map(|a| a.value.len()).sum();
        assert_eq!(kept as u64, text.kept, "the count is the text kept");
    }

    /// An array left out as damaged part way is refunded too: the strings
    /// read before its bad ID are not kept, whatever the reason it was left
    /// out. It is named as damaged, with every other string whose reference
    /// is (#1569), under one refusal that blames the file.
    #[test]
    fn an_array_left_out_as_damaged_is_charged_nothing() {
        const MIB: usize = 1 << 20;
        let (ten, four) = (vec![b'x'; 10 * MIB], vec![b'y'; 4 * MIB]);
        let file = collection(&[(1, &ten), (2, &four)]);
        let probe = Hdf5Probe::new(0, 8, 8);
        let mut text = HeapText::new(file.as_slice(), &probe);
        let four_id = id(four.len() as u32, 0, 2);
        // The second ID names object 9, which the collection does not hold.
        let bad = [four_id.clone(), id(4, 0, 9)].concat();
        let bodies = [
            attr_v3(
                "a",
                &dt_vlen_string(),
                &ds_scalar(),
                &id(ten.len() as u32, 0, 1),
            ),
            attr_v3("b", &dt_vlen_string(), &ds_1d(2), &bad),
            attr_v3("c", &dt_vlen_string(), &ds_scalar(), &four_id),
            attr_v3("d", &dt_vlen_string(), &ds_scalar(), &id(1, 0, 9)),
        ];
        let got = parse_bodies(&bodies, &mut text).unwrap();
        let names: Vec<&str> = got.attributes.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, ["a", "c"]);
        let unread = got.unread.as_ref().expect("the damaged are named");
        assert_eq!(
            unread.reason(),
            "attributes \"b\", \"d\" not read: the file's record of the text is damaged."
        );
        assert_eq!(text.kept, (14 * MIB) as u64);
        // And then one more 4 MiB string does not fit, so the count is not
        // simply refunded to zero.
        let more = parse_bodies(&bodies[2..3], &mut text).unwrap();
        assert!(more.attributes.is_empty() && more.unread.is_some());
        assert_eq!(text.kept, (14 * MIB) as u64);
    }

    /// Refunds bound the text kept, not the bytes read (#1569). Each of these
    /// arrays reads its first 10 MiB string and is then left out on its
    /// second, which does not fit, so it is refunded and the next reads as
    /// much again: without a read bound, every one costs 10 MiB. The read
    /// counter stops them at [`MAX_TEXT_READ`], and the one it stops is
    /// named with it.
    #[test]
    fn the_strings_one_listing_reads_are_bounded_though_refunded() {
        const MIB: usize = 1 << 20;
        let ten = vec![b'x'; 10 * MIB];
        let file = collection(&[(1, &ten), (2, &ten)]);
        let source = fieldglass_core::testing::Recording::new(file.as_slice());
        let pair = [id(ten.len() as u32, 0, 1), id(ten.len() as u32, 0, 2)].concat();
        let bodies: Vec<Vec<u8>> = (0..12)
            .map(|i| attr_v3(&format!("a{i:02}"), &dt_vlen_string(), &ds_1d(2), &pair))
            .collect();
        let probe = Hdf5Probe::new(0, 8, 8);
        let mut text = HeapText::new(&source, &probe);
        let got = parse_bodies(&bodies, &mut text).unwrap();
        assert!(got.attributes.is_empty());
        let read: u64 = source.reads().iter().map(|r| r.len).sum();
        let heads = 16 * 3 * bodies.len() as u64; // collection and object headers
        assert!(read <= MAX_TEXT_READ + heads, "read {read} bytes");
        assert_eq!(
            text.read,
            6 * (10 * MIB) as u64,
            "six strings fit in 64 MiB"
        );
        let unread = got.unread.as_ref().unwrap();
        let [text_cut, read_cut] = unread.cuts.as_slice() else {
            panic!("two refusals: {unread:?}");
        };
        assert_eq!(text_cut.names.len(), 6);
        assert_eq!(read_cut.names.len(), 6);
        assert!(
            matches!(
                &read_cut.refusal,
                Refusal::Cap(FieldglassError::Array(ArrayError::ListingMayBeTooLarge { what, .. }))
                    if *what == TEXT_READ_BYTES
            ),
            "{read_cut:?}"
        );
    }

    /// A source that fails a string's text read, however it fails, fails
    /// the listing with that failure, rather than leaving the attribute out
    /// as if the file lacked it (#2493): keys it was never given and a
    /// cancel were once skipped.
    #[test]
    fn a_string_whose_text_read_fails_fails_the_listing() {
        use fieldglass_core::testing::{FailsOne, Failure};
        let text = vec![b'n'; 200];
        let mut file = collection(&[(1, &text)]);
        file.truncate(file.len() - 16);
        let total = file.len() as u64;
        file[8..16].copy_from_slice(&total.to_le_bytes());
        let bodies = [attr_v3(
            "calendar",
            &dt_vlen_string(),
            &ds_scalar(),
            &id(200, 0, 1),
        )];
        let probe = Hdf5Probe::new(0, 8, 8);
        for &how in Failure::ALL {
            let mut failed = 0;
            for k in 0.. {
                let source = FailsOne::new(file.as_slice(), k, how);
                let got = parse_bodies(&bodies, &mut HeapText::new(&source, &probe));
                if source.reads() <= k {
                    assert!(got.is_ok(), "{how:?} read {k}: {got:?}");
                    break;
                }
                match got {
                    Err(e) => {
                        assert!(how.is(&e), "{how:?} read {k}: {e:?}");
                        failed += 1;
                    }
                    // Half of a window read past what it needs can still
                    // hold the whole string.
                    Ok(listed) if how == Failure::Short && listed.attributes.len() == 1 => {}
                    Ok(listed) => panic!("{how:?} read {k} failed and it listed {listed:?}"),
                }
            }
            assert!(
                failed > 0 || how == Failure::Short,
                "{how:?}: no read failed"
            );
        }
    }

    /// A source that serves a string's text short fails the listing as a
    /// short read, which a host can retry (#707), rather than leaving the
    /// attribute out as if the file lacked it (#1569 review).
    #[test]
    fn a_string_served_short_fails_the_listing() {
        // Longer than the scan's first window, so its text is a read of its
        // own rather than bytes the scan already holds. The free-space object
        // is dropped, so the run ends at the string and the scan reads
        // nothing past it: the one read served short is the text's.
        let text = vec![b'n'; 200];
        let mut file = collection(&[(1, &text)]);
        file.truncate(file.len() - 16);
        let total = file.len() as u64;
        file[8..16].copy_from_slice(&total.to_le_bytes());
        // Object 1's text starts after the collection and object headers.
        let source = fieldglass_core::testing::Short::new(file.as_slice(), 32, 1);
        let bodies = [attr_v3(
            "calendar",
            &dt_vlen_string(),
            &ds_scalar(),
            &id(200, 0, 1),
        )];
        let probe = Hdf5Probe::new(0, 8, 8);
        let got = parse_bodies(&bodies, &mut HeapText::new(&source, &probe));
        assert!(
            matches!(got, Err(FieldglassError::ShortRead { at: 32, .. })),
            "{got:?}"
        );
        // Served whole, it reads.
        assert_eq!(
            listed(&file, &bodies),
            [("calendar".into(), "n".repeat(200))]
        );
    }

    /// A string refused by the text budget is refused before its object is
    /// read: the bytes it would have cost are never fetched (#1569).
    #[test]
    fn a_string_past_the_budget_is_not_read() {
        const MIB: usize = 1 << 20;
        let (ten, twelve) = (vec![b'x'; 10 * MIB], vec![b'y'; 12 * MIB]);
        let file = collection(&[(1, &ten), (2, &twelve)]);
        let source = fieldglass_core::testing::Recording::new(file.as_slice());
        let bodies = [
            attr_v3(
                "a",
                &dt_vlen_string(),
                &ds_scalar(),
                &id(ten.len() as u32, 0, 1),
            ),
            attr_v3(
                "b",
                &dt_vlen_string(),
                &ds_scalar(),
                &id(twelve.len() as u32, 0, 2),
            ),
        ];
        let probe = Hdf5Probe::new(0, 8, 8);
        let got = parse_bodies(&bodies, &mut HeapText::new(&source, &probe)).unwrap();
        assert_eq!(unread(&got).0, ["b"]);
        let largest = source.reads().iter().map(|r| r.len).max().unwrap();
        assert_eq!(largest, (10 * MIB) as u64, "`b`'s 12 MiB is never read");
    }

    /// A length that does not match its object is damage, and is reported
    /// as damage even when the budget has no room left for it: a damaged ID
    /// is not text too large to read (#1569).
    #[test]
    fn a_damaged_length_is_damage_with_the_budget_spent() {
        const MIB: usize = 1 << 20;
        let sixteen = vec![b'x'; 16 * MIB];
        let file = collection(&[(1, &sixteen), (2, b"noleap")]);
        let bodies = [
            attr_v3(
                "a",
                &dt_vlen_string(),
                &ds_scalar(),
                &id(sixteen.len() as u32, 0, 1),
            ),
            attr_v3("calendar", &dt_vlen_string(), &ds_scalar(), &id(5, 0, 2)),
        ];
        let got = listing(&file, &bodies);
        assert_eq!(
            got.unread.as_ref().unwrap().reason(),
            "attribute \"calendar\" not read: the file's record of the text is damaged \
             (parse error: variable-length string length does not match its \
             global-heap object)."
        );
    }

    /// Attributes left out without a name, such as a dense attribute message
    /// past the heap-object cap, are counted in the reason (#1569).
    #[test]
    fn unnamed_attributes_are_counted() {
        let cap = || {
            Refusal::Cap(FieldglassError::Array(
                ArrayError::listing_may_be_too_large(TEXT_BYTES, 1, None),
            ))
        };
        let refusal = cap().to_string();
        let mut unread = Unread { cuts: Vec::new() };
        unread.push(None, cap(), false);
        assert_eq!(unread.reason(), format!("an attribute not read: {refusal}"));
        unread.push(None, cap(), false);
        assert_eq!(unread.reason(), format!("2 attributes not read: {refusal}"));
        unread.push(Some("units".into()), cap(), false);
        assert_eq!(
            unread.reason(),
            format!("attributes \"units\" and 2 more not read: {refusal}")
        );
    }

    /// A note ends with exactly one period whatever the order of its
    /// refusals, and none sits before a `; ` (#1677).
    #[test]
    fn a_note_ends_in_one_period_whatever_the_order() {
        let cap = || {
            Refusal::Cap(FieldglassError::Array(
                ArrayError::listing_may_be_too_large(TEXT_BYTES, 1, None),
            ))
        };
        let damaged = || Refusal::Damaged(FieldglassError::Parse("bad".into()));
        for (first, second) in [(cap(), damaged()), (damaged(), cap())] {
            let mut unread = Unread { cuts: Vec::new() };
            unread.push(Some("a".into()), first, false);
            unread.push(Some("b".into()), second, false);
            let note = unread.brief_reason();
            assert!(note.ends_with('.') && !note.ends_with(".."), "{note}");
            assert!(!note.contains(".;") && !note.contains(".."), "{note}");
            assert_eq!(note.matches("; ").count(), 1, "{note}");
        }
        let mut one = Unread { cuts: Vec::new() };
        one.push(Some("a".into()), damaged(), false);
        assert_eq!(
            one.brief_reason(),
            "attribute \"a\" not read: the file's record of the text is damaged."
        );
    }

    /// An object whose attributes meet two caps names each attribute with the
    /// cap it met, rather than all of them with the first (#1568): here one
    /// heap object larger than any listing reads, and one string past what is
    /// left of the text budget.
    #[test]
    fn each_cap_names_the_attributes_it_cut() {
        const MIB: usize = 1 << 20;
        let huge = vec![b'x'; 16 * MIB + 8];
        let nine = vec![b'y'; 9 * MIB];
        let file = collection(&[(1, &huge), (2, &nine)]);
        let nine_id = id(nine.len() as u32, 0, 2);
        let bodies = [
            attr_v3(
                "huge",
                &dt_vlen_string(),
                &ds_scalar(),
                &id(huge.len() as u32, 0, 1),
            ),
            attr_v3("first", &dt_vlen_string(), &ds_scalar(), &nine_id),
            attr_v3("second", &dt_vlen_string(), &ds_scalar(), &nine_id),
            attr_v3("third", &dt_vlen_string(), &ds_scalar(), &nine_id),
        ];
        let got = listing(&file, &bodies);
        let names: Vec<&str> = got.attributes.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, ["first"]);
        let too_large = |what| {
            FieldglassError::Array(ArrayError::listing_may_be_too_large(
                what,
                super::super::source::MAX_METADATA_BYTES,
                None,
            ))
            .to_string()
        };
        let object = too_large("bytes in one HDF5 global-heap object");
        let text = too_large(TEXT_BYTES);
        // The period closes the note, not the first refusal before a `; `.
        let object = object.trim_end_matches('.');
        assert_eq!(
            got.unread.as_ref().unwrap().reason(),
            format!(
                "attribute \"huge\" not read: {object}; attributes \"second\", \"third\" not read: {text}"
            )
        );
    }

    /// The budget spans the listing, not one object: objects listed through
    /// one reader, each referring once to the same large heap object, stop
    /// reading it at the cap rather than each costing its size.
    #[test]
    fn vlen_text_is_capped_across_the_objects_of_one_listing() {
        const OBJECT: usize = 1 << 20;
        let big = vec![b'x'; OBJECT];
        let file = collection(&[(1, &big)]);
        let probe = Hdf5Probe::new(0, 8, 8);
        let mut text = HeapText::new(file.as_slice(), &probe);
        let one = [attr_v3(
            "a",
            &dt_vlen_string(),
            &ds_scalar(),
            &id(OBJECT as u32, 0, 1),
        )];
        let refs = (super::super::source::MAX_METADATA_BYTES as usize) / OBJECT;
        let listings: Vec<Listed> = (0..=refs)
            .map(|_| parse_bodies(&one, &mut text).unwrap())
            .collect();
        let listed: usize = listings.iter().map(|l| l.attributes.len()).sum();
        assert_eq!(listed, refs);
        // The one object the budget ran out on says so; the ones before it
        // are complete.
        assert!(listings[..refs].iter().all(|l| l.unread.is_none()));
        assert_eq!(unread(&listings[refs]).0, ["a"]);
    }

    /// A numbers-only listing, which a value decode uses for `_FillValue`,
    /// reads no global heap and leaves the string out.
    #[test]
    fn a_numbers_only_listing_reads_no_text() {
        let file = collection(&[(1, b"noleap")]);
        let source = fieldglass_core::testing::Recording::new(file.as_slice());
        let bodies = [
            attr_v3("calendar", &dt_vlen_string(), &ds_scalar(), &id(6, 0, 1)),
            attr_v3(
                "_FillValue",
                &dt_int(4),
                &ds_scalar(),
                &(-1i32).to_le_bytes(),
            ),
        ];
        let probe = Hdf5Probe::new(0, 8, 8);
        let got = parse_bodies(&bodies, &mut HeapText::numbers_only(&source, &probe)).unwrap();
        assert!(got.unread.is_none(), "{:?}", got.unread);
        let got = got.attributes;
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].first_value(), Some(-1.0));
        assert!(source.reads().is_empty());
        let got = parse_bodies(&bodies, &mut HeapText::new(&source, &probe)).unwrap();
        assert!(got.unread.is_none(), "{:?}", got.unread);
        let got = got.attributes;
        assert_eq!(got.len(), 2);
        assert!(!source.reads().is_empty());
    }

    /// A vlen sequence is not text, and stays outside the human listing
    /// (`DIMENSION_LIST` is one, read through `raw_in_bodies`).
    #[test]
    fn a_vlen_sequence_is_not_read_as_text() {
        let file = collection(&[(1, b"noleap")]);
        let msg = attr_v3("seq", &dt_vlen_sequence(), &ds_scalar(), &id(6, 0, 1));
        assert!(vlen_parse(&file, &msg).is_err());
    }

    /// An array of fixed-length strings, as h5py writes a list of `bytes`,
    /// reads every element, and nothing is named as unread.
    #[test]
    fn a_fixed_length_string_array_reads_every_element() {
        let msg = attr_v3("fixed", &dt_string(3), &ds_1d(2), b"ab\0cde");
        let a = parse(&msg).unwrap();
        assert_eq!(a.value, r#""ab", "cde""#);
        assert!(a.is_string_array());
        assert!(listing(&[], &[msg]).unread.is_none());
    }

    /// An array of fixed-length strings with less data than its elements
    /// need is kept as its first element, as 0.6.0 read it, and named as
    /// read in part, the file blamed (#1689). Two 4-byte strings in 5 bytes
    /// read as `abcd`; with no room for even the first, as what there is.
    #[test]
    fn a_short_fixed_length_string_array_keeps_its_first_element() {
        let short = attr_v3("short", &dt_string(4), &ds_1d(2), b"abcde");
        let got = listing(&[], &[short]);
        let [a] = got.attributes.as_slice() else {
            panic!("listed: {:?}", got.attributes);
        };
        assert_eq!((a.name.as_str(), a.value.as_str()), ("short", "abcd"));
        assert!(!a.is_string_array(), "text, not CDL");
        // The datatype is the file's, equal to a decode of the same bytes:
        // how the attribute was read is not part of it.
        assert!(a.datatype.first_element_only);
        assert_eq!(a.datatype, datatype::decode(&dt_string(4)).unwrap());
        let damaged = FieldglassError::Parse("string attribute value past end of message".into());
        assert_eq!(
            got.unread
                .as_ref()
                .expect("the short array is named")
                .reason(),
            format!("attribute \"short\" read as the first element only: {DAMAGED} ({damaged}).")
        );
        let none = attr_v3("none", &dt_string(4), &ds_1d(2), b"ab");
        assert_eq!(listed(&[], &[none]), [("none".into(), "ab".into())]);
        let empty = attr_v3("empty", &dt_string(0), &ds_1d(2), b"");
        assert_eq!(listed(&[], &[empty]), [("empty".into(), String::new())]);
    }

    /// A nested group's attributes list in an earliest-format file whose Size
    /// of Offsets and Size of Lengths differ (#922). Moved here from
    /// `tests/hdf5_offset_length_sizes.rs` (#1076): no public output carries a
    /// group's attributes, so the check runs against the lister itself.
    #[test]
    fn a_group_attribute_lists_at_mismatched_sizes() {
        use crate::hdf5::group::{ChildKind, list_root_children};
        use serde_json::Value;
        use std::collections::BTreeMap;

        const MACHINERY: [&str; 4] = ["CLASS", "NAME", "DIMENSION_LIST", "REFERENCE_LIST"];
        let cases: [(&[u8], &str); 2] = [
            (
                include_bytes!("../../tests/fixtures/hdf5_sizes_o8_l4.h5"),
                include_str!("../../tests/fixtures/hdf5_sizes_o8_l4.h5.oracle.json"),
            ),
            (
                include_bytes!("../../tests/fixtures/hdf5_sizes_o4_l8.h5"),
                include_str!("../../tests/fixtures/hdf5_sizes_o4_l8.h5.oracle.json"),
            ),
        ];
        for (bytes, oracle) in cases {
            let oracle: Value = serde_json::from_str(oracle).unwrap();
            let source = oracle["source"].as_str().unwrap();
            let probe = crate::hdf5::probe(bytes).unwrap();
            let g = list_root_children(bytes, &probe)
                .unwrap()
                .into_iter()
                .find(|c| c.name == "g")
                .expect("group g");
            assert_eq!(g.kind, ChildKind::Group, "{source}");
            let got: BTreeMap<String, Value> =
                list_attributes(bytes, g.object_header_address, &probe)
                    .unwrap()
                    .iter()
                    .map(|a| {
                        let v = match a.first_value() {
                            Some(v) => Value::from(v),
                            None => Value::from(a.value.clone()),
                        };
                        (a.name.clone(), v)
                    })
                    .collect();
            let want: BTreeMap<String, Value> = oracle["attributes"]
                .get("/g")
                .and_then(Value::as_object)
                .into_iter()
                .flatten()
                .filter(|(k, _)| !MACHINERY.contains(&k.as_str()))
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            assert_eq!(got, want, "{source}");
        }
    }

    /// The h5py string-attribute fixture with its global `fixed_list` (two
    /// 3-byte strings) declared three long lists that attribute as read in
    /// part, by name (#1689). Moved here from
    /// `tests/hdf5_string_attributes.rs` (#1076): which global attributes were
    /// read in part is not public output, only the note is.
    #[test]
    fn a_short_fixed_list_at_the_root_is_named_read_in_part() {
        const DIMS: usize = 1152;
        let mut file = include_bytes!("../../tests/fixtures/h5py_string_attributes.h5").to_vec();
        assert_eq!(&file[1120..1131], b"fixed_list\0", "the attribute's name");
        // The current dimension, then the maximum: 2 declared as 3.
        for at in [DIMS, DIMS + 8] {
            assert_eq!(
                file[at..at + 8],
                2u64.to_le_bytes(),
                "the fixture's bytes at {at}"
            );
            file[at..at + 8].copy_from_slice(&3u64.to_le_bytes());
        }
        let probe = crate::hdf5::probe(file.as_slice()).unwrap();
        let root = crate::hdf5::root_group_address(file.as_slice(), &probe).unwrap();
        let listed = list_attributes(file.as_slice(), root, &probe).expect("the root lists");
        let (with, unread) =
            list_attributes_with_unread(file.as_slice(), root, &probe).expect("the root lists");
        assert_eq!(with, listed);
        let unread = unread.expect("fixed_list is named");
        assert_eq!(
            unread.to_string(),
            "attribute \"fixed_list\" read as the first element only: the file's record \
             of the text is damaged."
        );
        assert_eq!(unread.names().collect::<Vec<_>>(), ["fixed_list"]);
        assert_eq!(unread.read_in_part().collect::<Vec<_>>(), ["fixed_list"]);
        assert_eq!(unread.unnamed(), 0);
    }
}

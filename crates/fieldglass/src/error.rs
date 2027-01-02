//! One error type for the whole API surface (ADR-0006 decision 2).
//!
//! An [`Error`] says what kind of failure it is ([`Error::code`], stable),
//! where in the file it happened when a reader knows ([`Error::location`]),
//! and what a caller can do about it ([`Error::help`]). A failure that came
//! from a reader keeps that reader's error as its
//! [`source`](std::error::Error::source), and its own text does not repeat it
//! (#1072).

use fieldglass_core::error::counted;
use std::sync::Arc;

use fieldglass_core::FieldglassError;

/// Everything an API call can fail with.
///
/// One enum, not a per-operation family: a host maps errors once, and
/// [`code`](Error::code) is the stable string it maps on. The `code` and the
/// fields are part of the API — a host may branch on them — while
/// [`message`](Error::message) and `Display` are prose and may be reworded.
///
/// # Text
///
/// `Display` is this error's own sentence, lowercase and without a trailing
/// period. When a reader's error is behind it, that error is the
/// [`source`](std::error::Error::source) and `Display` does not repeat it, so
/// a report that walks the chain names each thing once.
/// [`message`](Error::message) is the whole of it on one line, for a host that
/// shows one string: what both hosts put in a thrown error's `message`.
///
/// So the reader's reason for a `decode` or `unsupported` error from a reader
/// is in [`message`](Error::message) and in
/// [`source`](std::error::Error::source), not in `Display`: a caller that
/// prints `{e}` alone sees "could not decode message 1, section 7, …" and
/// not why. Print [`message`](Error::message), or walk the source chain.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[non_exhaustive]
#[serde(tag = "code", rename_all = "snake_case")]
pub enum Error {
    /// The bytes are not a container this build can open.
    UnsupportedFormat {
        /// What was detected instead, in prose.
        detail: String,
    },
    /// The container opened but a section did not parse: the file is damaged
    /// or does not follow its format's specification.
    ///
    /// A section that is valid but stored in a way this build does not read,
    /// such as a packing template it does not decode, is `unsupported`
    /// instead (#1061).
    #[non_exhaustive]
    Decode {
        /// The reader's reason, in its words.
        detail: String,
        /// Where in the file, as far as the reader and the session know.
        /// Empty when read from an error written before it existed.
        #[serde(default)]
        location: ErrorLocation,
        /// The [`id`](crate::Rule::id) of the rule this refusal cites, to
        /// look up in [`rules`](crate::rules), or `null` when the refusal
        /// cites none.
        #[serde(default)]
        #[cfg_attr(feature = "schema", schemars(with = "Option<String>"))]
        rule: Option<RuleId>,
        /// The reader's error itself, for
        /// [`source`](std::error::Error::source). Not on the wire: a host
        /// carries [`detail`](Self::Decode::detail) and its own `cause`.
        #[serde(skip)]
        #[cfg_attr(feature = "schema", schemars(skip))]
        cause: Cause,
    },
    /// A message index outside `0..count()`.
    NoSuchMessage {
        /// The index that was asked for.
        index: u32,
        /// How many messages the session actually holds.
        count: u32,
    },
    /// The operation is defined but this message's family does not support it —
    /// a grid with no geometry asked to warp, a spectral field asked to probe —
    /// or there is nothing to draw: a slice across, or a line holding, an axis
    /// of length 0, or a field with no cells (#1425).
    ///
    /// It is also a read too large to make at once, at a size the file
    /// states. A damaged file can state such a size too, so this code does not
    /// say the file is valid (#2508). The sizes include a whole NetCDF
    /// variable past the reader's memory budget; a slice or a region of more
    /// values than one field may hold; a GRIB message in a Zarr chunk, or a
    /// TIFF strip or tile, of more values than one field may hold; a
    /// compressed NetCDF-4 or Zarr chunk that is stored as or decodes to more
    /// than one chunk may; a zstd chunk
    /// whose frame states a larger window than a chunk of its size may keep;
    /// a classic NetCDF
    /// header, an HDF5 structure, a TIFF block list, a ZIP entry or a Zarr
    /// shard index past a size this reader holds; and a GRIB grid of more
    /// points than this reader decodes in one field (#2556).
    ///
    /// It is also an HDF5 file that lists more than one listing holds: more
    /// objects, more links in one group, or more bytes of path-qualified
    /// names; or one whose objects share a dense attribute or link store or a
    /// local heap, which libhdf5 reads and this reader refuses.
    ///
    /// It is also a section stored in a way this build does not read, such as
    /// a packing template, a compression filter or codec, a datatype or a
    /// layout version it does not decode (#1061); or a code value this
    /// build's tables do not define and the file's may, one in a range left
    /// to local use or one the edition of the tables this build knows
    /// reserves. Those were `decode` before 0.7.0. A section that is damaged
    /// is still `decode`.
    #[non_exhaustive]
    Unsupported {
        /// Which operation, and what about this message refuses it.
        detail: String,
        /// Where in the file, for a read a reader refused; empty for an
        /// operation the session refused itself.
        #[serde(default)]
        // Boxed, unlike `Decode`'s, so `Error` stays within clippy's 128-byte
        // `result_large_err` limit: with `rule` this variant would be as
        // large as `Decode`, and two variants of the largest size leave the
        // code no spare bits, which costs 8 bytes. The wire form is the same.
        location: Box<ErrorLocation>,
        /// The [`id`](crate::Rule::id) of the rule this refusal cites, to
        /// look up in [`rules`](crate::rules), or `null` when it cites none,
        /// as most do. The ones that cite a rule are reader limits a
        /// validator reports under that rule when it reaches the field, such
        /// as a GRIB2 grid past its point cap or a GRIB2 matrix of values
        /// past its cell cap, so a host can match the error
        /// to that finding (#2573). A validation its budget stopped before
        /// the field has no such finding.
        #[serde(default)]
        #[cfg_attr(feature = "schema", schemars(with = "Option<String>"))]
        rule: Option<RuleId>,
        /// The reader's error, for a read a reader refused. Not on the wire,
        /// as [`Error::Decode`]'s.
        #[serde(skip)]
        #[cfg_attr(feature = "schema", schemars(skip))]
        cause: Cause,
    },
    /// The call belongs to the other addressing mode: a message index asked of
    /// a variable dataset, or a slice asked of a message stream.
    ///
    /// Distinct from [`Self::NoSuchMessage`] on purpose. A NetCDF file holds no
    /// messages *at all*, so answering "index 0 is outside the 0 available"
    /// would tell a caller its index was wrong when its whole question was.
    /// [`crate::Session::addressing`] is what to ask first.
    ///
    /// The calls are data as well as prose (#2144), named as the API the
    /// caller called names them: a [`crate::Session`] method in Rust, and in
    /// JavaScript the `Handle` method, the camelCase of the `Session` name
    /// (ADR-0006).
    #[non_exhaustive]
    WrongAddressing {
        /// The mode this session is in, named as the wire value.
        expected: String,
        /// Which call was made, and what to call instead, in prose.
        detail: String,
        /// The call that was made, by its name in the API the caller called.
        /// Empty in an error read from a document written before 0.7.0.
        #[serde(default)]
        called: String,
        /// A different call to make instead, named as `called` is. `null`
        /// when there is none: this session has no call for the question, or
        /// the call was right and only what it was given addresses the other
        /// mode, which `detail` says.
        #[serde(default)]
        instead: Option<String>,
    },
    /// A source served fewer bytes than it was asked for.
    ///
    /// Its own code, not [`Self::Decode`], because the two call for opposite
    /// responses: a truncated transfer is worth retrying and a corrupt file is
    /// not. A buffer cannot produce this — the reader bounds-checks a range
    /// against the source's own size — so it means the host's transport came back
    /// short, which is the one failure the host can do something about (#707).
    #[non_exhaustive]
    ShortRead {
        /// Offset in the source the read began at.
        at: u64,
        /// How many bytes came back.
        got: u64,
        /// How many were asked for.
        wanted: u64,
        /// Which part of the file the read was for.
        #[serde(default)]
        location: ErrorLocation,
    },
    /// A call on something the caller already closed: a handle, a decoded
    /// field, a display grid.
    ///
    /// The library has no such state, since a [`crate::Session`] is dropped, not
    /// closed. A host that exposes `close()` to a garbage-collected language
    /// does, and every call after it refuses with this one code, so a caller
    /// can tell "you released it" from "your input was wrong" (#1203).
    Closed {
        /// What was closed, as a noun for the message: `handle`, `field`.
        what: String,
    },
    /// A caller-supplied option is out of range or self-contradictory.
    InvalidOption {
        /// Which option, and what it would have had to be.
        detail: String,
        /// For a refused color range, the same refusal as fields: which end,
        /// the value given, and the field's own range (#1155). `null` for every
        /// other option, so a host checks it before pointing at a control.
        #[serde(default, rename = "rangeRefusal")]
        range_refusal: Option<crate::api::RangeRefusal>,
    },
    /// A store's source was never given objects the call needs (#1171).
    ///
    /// Not a broken store, and not the fill value: the host has not fetched
    /// them yet. A host fetches exactly [`keys`](Self::NotFetched::keys), gives
    /// them to the source (one the store does not hold as absent, a 404), and
    /// calls again. Only a store opened over a source that holds part of it
    /// can produce this; a directory or a map answers every key itself.
    #[non_exhaustive]
    NotFetched {
        /// The keys this read reached and the source was never given, each
        /// once, in the order the read covers them. Once they are given, a
        /// retry may name more: a slice names its values' chunks first and the
        /// chunks of the coordinates that place them on the next try. A shard
        /// the source holds only by range is named by its key.
        keys: Vec<String>,
        /// Which variable the call was reading, when it was one.
        #[serde(default)]
        location: ErrorLocation,
    },
    /// A variable name that names no variable (#1071): no variable listed by
    /// [`crate::Session::variables`] is called that, or ends in it. Nor does
    /// any array [`crate::Session::left_out`] lists, which is refused for
    /// its cause instead (#2729).
    #[non_exhaustive]
    NoSuchVariable {
        /// The name that was asked for, as given. Not `name`, which a
        /// thrown JavaScript error already has.
        variable: String,
    },
    /// A variable name that could mean more than one array (#1071): it is
    /// the end of several paths, such as `t2m` for both `analysis/t2m` and
    /// `forecast/t2m`, and the whole name of none. The paths are those of
    /// the variables [`crate::Session::variables`] lists and of the arrays
    /// [`crate::Session::left_out`] lists (#2729).
    ///
    /// Refused rather than picked, since either answer could be the wrong
    /// field. A host shows the candidates and asks for one by its whole name.
    /// That finds a variable, and for a left-out array gives the refusal a
    /// read of it gives.
    #[non_exhaustive]
    AmbiguousVariable {
        /// The name that was asked for, as given.
        variable: String,
        /// The whole name of every array it could mean: the variables first,
        /// in the order [`crate::Session::variables`] lists them, then the
        /// left-out arrays, in the order [`crate::Session::left_out`] lists
        /// them.
        candidates: Vec<String>,
    },
    /// The host canceled the call before it finished (#1527).
    ///
    /// Not a failure of the file: the same call made again, uncanceled, can
    /// succeed. Only a host that runs calls under a cancel flag, such as the
    /// Node addon's off-thread calls, can produce this.
    Canceled,
    /// A view document (#1528) this build does not read: not JSON, not an
    /// object, a version it does not read, or a value it refuses, such as a
    /// name no list holds or a latitude past a pole. Also a PNG view chunk
    /// that holds such a document, or a PNG with two view chunks.
    ///
    /// The document is refused whole rather than read in part, since a view
    /// read in part would draw something its writer did not ask for.
    #[non_exhaustive]
    InvalidView {
        /// What is wrong with it, in prose.
        detail: String,
        /// The version the document states, when that is newer than this
        /// build reads: a newer Fieldglass wrote it, and updating reads it.
        /// `null` for every other refusal.
        #[serde(default, rename = "newerVersion")]
        newer_version: Option<u32>,
        /// The Fieldglass version the document says wrote it, when the
        /// document is of a version this build reads but is refused for a
        /// name, kind or variant this build does not know, and that writer
        /// is newer than this build: the newer one may have added it, and
        /// updating may read it. `null` for every other refusal, a value out
        /// of range among them.
        #[serde(default, rename = "newerWriter")]
        newer_writer: Option<String>,
    },
    /// A call that would change something an `*Async` call still reads,
    /// such as `attachGrid` on a handle with a call made on it, or handed
    /// it, that has not settled (#2329).
    ///
    /// Like [`Closed`](Self::Closed), the library has no such state: a
    /// [`crate::Session`] is changed through `&mut`, which no call can hold
    /// while another reads it. A host that runs calls in the background
    /// does, and refuses the change rather than let a call see it halfway.
    /// The same call made once those calls have settled can succeed.
    Busy {
        /// What the calls read, as a noun for the message: `handle`.
        what: String,
    },
}

/// Where an error happened, as the hosts carry it (#1072).
///
/// Every field is `null` when nothing said: a GRIB reader knows the message,
/// the section and a byte offset, and for a data section the template it
/// unpacks; a session reading arrays knows the variable. A
/// [`Finding`](crate::Finding) says where it is with these fields too, and
/// adds a byte length and an object beside them (ADR-0022). Built from the
/// reader's
/// [`fieldglass_core::FieldglassErrorLocation`].
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "schema", schemars(rename_all = "camelCase"))]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct ErrorLocation {
    /// The message's index, counting from 0, within the bytes the reader was
    /// given. For a reader opened on one message, such as a GRIB reader's
    /// `from_message_at` or a GRIB2 `MessagePrefix`, that is that message,
    /// so 0, not its index in the file.
    ///
    /// For a GRIB2 message that carries several fields this is the entry's
    /// index, the one [`crate::Session::count`] counts and a host decodes by,
    /// and [`field_in_message`](Self::field_in_message) says which field.
    pub message_index: Option<u32>,
    /// Which field of a GRIB2 message that carries several, counting from 1,
    /// as [`crate::MessageInfo::field_in_message`] and wgrib2's `N.k` count
    /// them (#1840). `None` for a message of one field.
    ///
    /// A `u16`, which keeps [`Error`] as small as it was before this field:
    /// a message of more than 65,535 fields is not one a producer writes, and
    /// a field past that is `None` here, as a message index past `u32` is.
    pub field_in_message: Option<u16>,
    /// The first byte of what this location is about, within the bytes the
    /// reader was given. For a reader opened on one message it counts from
    /// that message's start, not the file's.
    ///
    /// On a [`Finding`](crate::Finding), the first byte the finding covers,
    /// and its byte length says how many. On an error that is a GRIB2
    /// reader's refusal, where the `fatal` finding for it starts, so the two
    /// agree (#2286): the first of the octets the check is about when that
    /// finding covers only those, such as section 0's length or a section
    /// header's number, and else the section's first byte. On any other
    /// error, the section's first byte when [`section`](Self::section) is
    /// known; on an error in a classic NetCDF header's lists of dimensions,
    /// attributes and variables, the first byte of the field it fails on;
    /// on a classic NetCDF variable's read that runs past the end of the
    /// file, the first byte of its `begin` field when its data or first
    /// record runs past the end of the file, or its record slab past the end
    /// of its record, and else of `numrecs` (byte 4), a later record being
    /// the one the file lacks (#2443), though no byte when its shape gives
    /// more bytes than any file can hold; on one refused because its `begin`
    /// lies inside the header (#2447), or because its `begin` puts a record
    /// variable's data before the end of the fixed variables' data, before
    /// the records or past the end of its record, or a fixed variable's
    /// among the records (#2453), the first byte of that `begin` field;
    /// else the first byte of the message the error is in, when the reader
    /// knows one (a TIFF's IFD counts as a message; an error in its header
    /// is in none, at byte 0, or at the first-IFD offset, byte 4 or in BigTIFF
    /// 8, when that offset is at fault). `null` when the reader knows no byte:
    /// an HDF5 or NetCDF-4 error, a Zarr error, and any other classic NetCDF
    /// error.
    pub byte_offset: Option<u64>,
    /// The section's number in its GRIB edition's own numbering.
    pub section: Option<u8>,
    /// The template the section is unpacked by, as WMO writes it: `5.51`.
    pub template: Option<String>,
    /// The variable or array, by its name in the file.
    pub variable: Option<String>,
}

impl ErrorLocation {
    /// A location in message `index`.
    #[must_use]
    pub fn message(index: u32) -> Self {
        Self {
            message_index: Some(index),
            ..Self::default()
        }
    }

    /// A location in the variable or array `name`.
    #[must_use]
    pub fn variable(name: impl Into<String>) -> Self {
        Self {
            variable: Some(name.into()),
            ..Self::default()
        }
    }

    /// Whether nothing is known.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// Fill each field this location does not know from `outer`.
    fn fill_from(&mut self, outer: ErrorLocation) {
        let ErrorLocation {
            message_index,
            field_in_message,
            byte_offset,
            section,
            template,
            variable,
        } = outer;
        self.message_index = self.message_index.or(message_index);
        self.field_in_message = self.field_in_message.or(field_in_message);
        self.byte_offset = self.byte_offset.or(byte_offset);
        self.section = self.section.or(section);
        self.template = self.template.take().or(template);
        self.variable = self.variable.take().or(variable);
    }
}

impl From<fieldglass_core::FieldglassErrorLocation> for ErrorLocation {
    fn from(l: fieldglass_core::FieldglassErrorLocation) -> Self {
        Self {
            // A message index past `u32` is not one a host can ask for; the
            // session counts messages in `u32` too.
            message_index: l.message_index.and_then(|i| u32::try_from(i).ok()),
            field_in_message: l.field_in_message.and_then(|k| u16::try_from(k).ok()),
            byte_offset: l.byte_offset,
            section: l.section,
            template: l.template,
            variable: l.variable,
        }
    }
}

impl std::fmt::Display for ErrorLocation {
    /// `variable "t2m"`, or `message 3, section 7, template 5.0, byte 1234`,
    /// naming only what is known.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut core = fieldglass_core::FieldglassErrorLocation::default();
        core.message_index = self.message_index.map(|i| i as usize);
        core.field_in_message = self.field_in_message.map(u32::from);
        core.byte_offset = self.byte_offset;
        core.section = self.section;
        core.template.clone_from(&self.template);
        core.variable.clone_from(&self.variable);
        // One rendering for both, so a reader's error and the session's say
        // a place in the same words.
        std::fmt::Display::fmt(&core, f)
    }
}

/// The id of the rule a `decode` or `unsupported` error cites
/// ([`Error::rule`]), which
/// crosses to a host as a plain string. How it is held is private, so it can
/// change.
#[derive(Debug, Clone, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(transparent)]
#[non_exhaustive]
// Boxed, one pointer wide, so `Error` stays within clippy's 128-byte
// `result_large_err` limit, where a `String` or a `Box<str>` would not.
#[allow(
    clippy::box_collection,
    reason = "one pointer wide keeps `Error` small"
)]
pub struct RuleId(Box<String>);

impl RuleId {
    /// The id, as [`Rule::id`](crate::Rule::id) gives it.
    fn new(id: &str) -> Self {
        Self(Box::new(id.to_string()))
    }

    /// The id, as [`Error::rule`] returns it.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// The id itself, as [`RuleId::as_str`] gives it.
impl std::fmt::Display for RuleId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The reader's error behind an [`Error`], kept for
/// [`source`](std::error::Error::source) (#1072).
///
/// Shared rather than owned so the error stays `Clone`. It is not on the wire,
/// and two causes always compare equal: an `Error` is equal to another when
/// what crosses to a host is, which is also what makes one read back from JSON
/// equal to the one written.
#[derive(Debug, Clone, Default)]
#[non_exhaustive]
pub struct Cause(Option<Arc<FieldglassError>>);

impl Cause {
    /// The reader's error, if the session kept one.
    #[must_use]
    pub fn get(&self) -> Option<&FieldglassError> {
        self.0.as_deref()
    }
}

impl PartialEq for Cause {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

// `Error` was unwind-safe before it kept a cause, and a caller may hold one
// across `catch_unwind`. The cause is never changed once made, so a panic
// cannot leave it half-written; only `FieldglassError::Io`'s boxed inner error
// keeps the compiler from seeing that.
impl std::panic::UnwindSafe for Cause {}
impl std::panic::RefUnwindSafe for Cause {}

impl Error {
    /// [`Self::Closed`] for `what`.
    pub fn closed(what: impl Into<String>) -> Self {
        Self::Closed { what: what.into() }
    }

    /// [`Self::Busy`] for `what`.
    pub fn busy(what: impl Into<String>) -> Self {
        Self::Busy { what: what.into() }
    }

    /// [`Self::InvalidOption`] with `detail`, for an option other than a color
    /// range.
    pub fn invalid_option(detail: impl Into<String>) -> Self {
        Self::InvalidOption {
            detail: detail.into(),
            range_refusal: None,
        }
    }

    /// [`Self::InvalidOption`] for a key an options object does not take,
    /// whose accepted keys are `accepted` (#1075).
    ///
    /// A key an earlier release took and this one replaced is refused naming
    /// its replacement: `flipY` (now `orientation`), `bilinear` (now
    /// `resampling`), `gridRelative` (now `componentFrame`), `holdB` (now
    /// `readB`) and a slice or line request's `sliceIndices` (now
    /// `selection`), and a `MessageFilter`'s `shortName` (now `abbreviation`) and
    /// `levelType` (now `typeOfLevel`). Any other key is refused as an unknown name, with the
    /// nearest accepted key when one is near. Both hosts word an unknown key
    /// with this, so a key one refuses the other refuses alike.
    #[cfg(any(feature = "render", feature = "analysis"))]
    #[must_use]
    pub fn unknown_option(key: &str, accepted: &[&'static str]) -> Self {
        let replaced_by = match key {
            "flipY" => Some("orientation"),
            "bilinear" => Some("resampling"),
            "gridRelative" => Some("componentFrame"),
            "holdB" => Some("readB"),
            // A slice or line request's list of one index per axis (#1075).
            "sliceIndices" => Some("selection"),
            // `MessageFilter`'s keys (#2053).
            "shortName" => Some("abbreviation"),
            "levelType" => Some("typeOfLevel"),
            _ => None,
        };
        match replaced_by {
            Some(new) if accepted.contains(&new) => Self::invalid_option(format!(
                "the option \"{key}\" was replaced by \"{new}\" and is no longer read"
            )),
            _ => fieldglass_core::UnknownName::new("option", key, accepted).into(),
        }
    }

    /// [`Self::Decode`] with `detail` and nothing behind it, for a failure the
    /// session or a host found itself.
    pub fn decode(detail: impl Into<String>) -> Self {
        Self::Decode {
            detail: detail.into(),
            location: ErrorLocation::default(),
            rule: None,
            cause: Cause::default(),
        }
    }

    /// [`Self::Unsupported`] with `detail`, for an operation the session
    /// refuses itself.
    pub fn unsupported(detail: impl Into<String>) -> Self {
        Self::Unsupported {
            detail: detail.into(),
            location: Box::default(),
            rule: None,
            cause: Cause::default(),
        }
    }

    /// [`Self::WrongAddressing`] for a session addressed by `mode`, asked
    /// `called`, a question of the other mode, with `instead` the call to
    /// make in its place (#2144).
    ///
    /// The calls are named as the API the caller called names them, and the
    /// `detail` is worded from them, so the prose and the fields cannot
    /// disagree. `instead` is `None` when there is no other call to make:
    /// this session has no call for the question, or the call is right and
    /// what it was given addresses the other mode. Add prose after the calls,
    /// such as what to pass, with [`with_hint`](Self::with_hint).
    #[must_use]
    pub fn wrong_addressing(mode: crate::Addressing, called: &str, instead: Option<&str>) -> Self {
        Self::WrongAddressing {
            expected: addressing_name(&mode).to_string(),
            detail: addressing_detail(&mode, called, instead),
            called: called.to_string(),
            instead: instead.map(str::to_string),
        }
    }

    /// This error with `hint` added to a `wrong_addressing` error's `detail`,
    /// after the calls it names: prose such as what to pass, or why the other
    /// mode has no answer. Every other error is returned as it is.
    ///
    /// A hint names no call: it is kept as written when
    /// [`in_javascript`](Self::in_javascript) renames the calls, so a call it
    /// quoted would keep its Rust name.
    #[must_use]
    pub fn with_hint(mut self, hint: &str) -> Self {
        if let Self::WrongAddressing { detail, .. } = &mut self {
            detail.push_str("; ");
            detail.push_str(hint);
        }
        self
    }

    /// This error as both JavaScript hosts throw it (#2144).
    ///
    /// A `wrong_addressing` error names its calls by their JavaScript names,
    /// in its fields and its text: the camelCase of the `Session` name, which
    /// is the `Handle` method's (ADR-0006's 2026-10-19 amendment). Its hint,
    /// added by [`with_hint`](Self::with_hint), is kept. Every other
    /// error, and a `wrong_addressing` error that names no call or a mode this
    /// build does not know, is returned as it is.
    #[must_use]
    pub fn in_javascript(self) -> Self {
        use serde::Deserialize as _;
        use serde::de::IntoDeserializer as _;
        let Self::WrongAddressing {
            expected,
            detail,
            called,
            instead,
        } = self
        else {
            return self;
        };
        // The mode as the enum, so a mode added to `Addressing` is worded by
        // `addressing_detail`'s match, which does not compile without it.
        let wire: serde::de::value::StrDeserializer<'_, serde::de::value::Error> =
            expected.as_str().into_deserializer();
        let mode = crate::Addressing::deserialize(wire);
        let (Ok(mode), false) = (mode, called.is_empty()) else {
            return Self::WrongAddressing {
                expected,
                detail,
                called,
                instead,
            };
        };
        // What the constructor added after the calls, kept as it was.
        let hint = detail
            .strip_prefix(&addressing_detail(&mode, &called, instead.as_deref()))
            .unwrap_or_default()
            .to_string();
        let called = javascript_name(&called);
        let instead = instead.as_deref().map(javascript_name);
        Self::WrongAddressing {
            detail: addressing_detail(&mode, &called, instead.as_deref()) + &hint,
            expected,
            called,
            instead,
        }
    }

    /// [`Self::ShortRead`] of `got` of `wanted` bytes at `at`.
    pub fn short_read(at: u64, got: u64, wanted: u64) -> Self {
        Self::ShortRead {
            at,
            got,
            wanted,
            location: ErrorLocation::default(),
        }
    }

    /// [`Self::NotFetched`] for `keys`.
    pub fn not_fetched(keys: Vec<String>) -> Self {
        Self::NotFetched {
            keys,
            location: ErrorLocation::default(),
        }
    }

    /// [`Self::NoSuchVariable`] for `name`.
    pub fn no_such_variable(name: impl Into<String>) -> Self {
        Self::NoSuchVariable {
            variable: name.into(),
        }
    }

    /// [`Self::AmbiguousVariable`] for `name`, which could mean each of
    /// `candidates`.
    pub fn ambiguous_variable(name: impl Into<String>, candidates: Vec<String>) -> Self {
        Self::AmbiguousVariable {
            variable: name.into(),
            candidates,
        }
    }

    /// [`Self::InvalidView`] with `detail`.
    pub fn invalid_view(detail: impl Into<String>) -> Self {
        Self::InvalidView {
            detail: detail.into(),
            newer_version: None,
            newer_writer: None,
        }
    }

    /// [`Self::InvalidView`] for a document of `version`, newer than the
    /// version `reads`, the one this build reads.
    #[must_use]
    pub fn newer_view(version: u32, reads: u32) -> Self {
        Self::InvalidView {
            detail: format!(
                "the view is version {version}, written by a newer Fieldglass; this build reads \
                 version {reads}"
            ),
            newer_version: Some(version),
            newer_writer: None,
        }
    }

    /// The refused color range this error carries, if it is one (#1155).
    pub fn range_refusal(&self) -> Option<&crate::api::RangeRefusal> {
        match self {
            Self::InvalidOption { range_refusal, .. } => range_refusal.as_ref(),
            _ => None,
        }
    }

    /// The [`id`](crate::Rule::id) of the rule a `decode` error's check
    /// enforces, when the check names one (ADR-0022): the rule the `fatal`
    /// [`Finding::refused`](crate::Finding::refused) builds from it cites.
    ///
    /// An `unsupported` error names one only for a reader limit that a
    /// validator reports under that rule when it reaches the field, such as
    /// a GRIB2 grid past its point cap or a GRIB2 matrix of values past its
    /// cell cap ([`Error::Unsupported`]'s `rule`), and
    /// `Finding::refused` builds no finding from it. Every other code names
    /// none.
    #[must_use]
    pub fn rule(&self) -> Option<&str> {
        match self {
            Self::Decode { rule, .. } | Self::Unsupported { rule, .. } => {
                rule.as_ref().map(RuleId::as_str)
            }
            _ => None,
        }
    }

    /// Where in the file this happened, for the codes that can say:
    /// `decode`, `unsupported`, `short_read` and `not_fetched`. Its fields
    /// are `None` where nothing said.
    pub fn location(&self) -> Option<&ErrorLocation> {
        match self {
            Self::Decode { location, .. }
            | Self::ShortRead { location, .. }
            | Self::NotFetched { location, .. } => Some(location),
            Self::Unsupported { location, .. } => Some(location),
            _ => None,
        }
    }

    /// This error, with each place `outer` names that it does not know
    /// already: what the session adds to a reader's error, such as the
    /// message it was asked for. A code with no [`location`](Self::location)
    /// is returned as it is, and so is a `decode` or `unsupported` error the
    /// session raised itself rather than a reader, whose text already names
    /// what it is about.
    #[must_use]
    pub fn at(mut self, outer: ErrorLocation) -> Self {
        match &mut self {
            Self::Decode {
                location,
                cause: Cause(Some(_)),
                ..
            }
            | Self::ShortRead { location, .. }
            | Self::NotFetched { location, .. } => location.fill_from(outer),
            Self::Unsupported {
                location,
                cause: Cause(Some(_)),
                ..
            } => location.fill_from(outer),
            _ => {}
        }
        self
    }

    /// What a caller can do about it, in a sentence, for the codes that have
    /// one thing to do. `None` when there is nothing to do but report it.
    ///
    /// Prose, like [`message`](Self::message): pick an action by
    /// [`code`](Self::code), and show this beside it.
    pub fn help(&self) -> Option<String> {
        match self {
            Self::ShortRead { .. } => {
                Some("the transfer came back short; read the file again".to_string())
            }
            Self::NotFetched { .. } => Some(
                "fetch the keys named, give them to the source (one the store does not \
                 hold as absent), and call again"
                    .to_string(),
            ),
            Self::NoSuchMessage { count, .. } => Some(if *count == 0 {
                "the file holds no messages".to_string()
            } else {
                format!("ask for a message from 0 to {}", count - 1)
            }),
            Self::Closed { .. } => Some("open or decode it again".to_string()),
            Self::Busy { .. } => Some(
                "await the calls that read it, or stop them with abortCalls() on the handle each \
                 was made on and await them, then call again"
                    .to_string(),
            ),
            Self::AmbiguousVariable { .. } => {
                Some("ask for one of the candidates by its whole name".to_string())
            }
            Self::InvalidView {
                newer_version: Some(_),
                ..
            }
            | Self::InvalidView {
                newer_writer: Some(_),
                ..
            } => Some("update Fieldglass to read it".to_string()),
            _ => None,
        }
    }

    /// The stable machine-readable tag. Matches the serde discriminant, so a
    /// host reading the JSON form and one calling this method cannot disagree.
    pub fn code(&self) -> &'static str {
        match self {
            Self::UnsupportedFormat { .. } => "unsupported_format",
            Self::Decode { .. } => "decode",
            Self::NoSuchMessage { .. } => "no_such_message",
            Self::Unsupported { .. } => "unsupported",
            Self::WrongAddressing { .. } => "wrong_addressing",
            Self::ShortRead { .. } => "short_read",
            Self::InvalidOption { .. } => "invalid_option",
            Self::Closed { .. } => "closed",
            Self::NotFetched { .. } => "not_fetched",
            Self::NoSuchVariable { .. } => "no_such_variable",
            Self::AmbiguousVariable { .. } => "ambiguous_variable",
            Self::Canceled => "canceled",
            Self::InvalidView { .. } => "invalid_view",
            Self::Busy { .. } => "busy",
        }
    }

    /// The whole of it on one line, for a host that shows one string: the
    /// reader's reason and where it happened. Not stable; branch on
    /// [`code`](Self::code).
    pub fn message(&self) -> String {
        match self {
            Self::Decode {
                detail, location, ..
            } => with_place(detail.clone(), location),
            Self::Unsupported {
                detail, location, ..
            } => with_place(detail.clone(), location),
            _ => self.to_string(),
        }
    }
}

/// The wire name of a session's addressing mode, `expected`'s value.
fn addressing_name(mode: &crate::Addressing) -> &'static str {
    match mode {
        crate::Addressing::Messages => "messages",
        crate::Addressing::Variables => "variables",
        crate::Addressing::Features => "features",
    }
}

/// The calls a session addressed by features answers (#1997), as `Session`
/// names them. A session of another mode refuses one of these, as `called`,
/// in its Rust or its JavaScript name.
const FEATURE_CALLS: [&str; 5] = [
    "report_messages",
    "report",
    "report_elements",
    "feature_types",
    "points",
];

/// A `wrong_addressing` error's prose before any hint: what `called` asked
/// about, and the call to make instead, in a session addressed by `mode`.
///
/// The match names every mode with no catch-all, so a mode `Addressing`
/// gains is worded here before this compiles.
fn addressing_detail(mode: &crate::Addressing, called: &str, instead: Option<&str>) -> String {
    let features = FEATURE_CALLS
        .iter()
        .any(|call| *call == called || javascript_name(call) == called);
    let other = match mode {
        // A message or variable call asked of reports, which are neither.
        crate::Addressing::Features => "messages or variables",
        _ if features => "features",
        crate::Addressing::Messages => "variables",
        crate::Addressing::Variables => "messages",
    };
    match instead {
        Some(instead) => format!("`{called}` addresses {other}; call `{instead}` instead"),
        None => format!("`{called}` was asked about {other}"),
    }
}

/// A `Session` method's name as JavaScript spells it: `decode_slice` is
/// `decodeSlice` (ADR-0006). `lonlat` is two words in JavaScript:
/// `vectors_lonlat` is `vectorsLonLat` (#2201).
fn javascript_name(rust: &str) -> String {
    if let Some(stem) = rust.strip_suffix("_lonlat") {
        return javascript_name(stem) + "LonLat";
    }
    let mut out = String::with_capacity(rust.len());
    let mut upper = false;
    for c in rust.chars() {
        if c == '_' {
            upper = true;
        } else if upper {
            out.extend(c.to_uppercase());
            upper = false;
        } else {
            out.push(c);
        }
    }
    out
}

/// `text`, then the place in parentheses when there is one.
fn with_place(text: String, location: &ErrorLocation) -> String {
    if location.is_empty() {
        text
    } else {
        format!("{text} (at {location})")
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let text = match self {
            Self::UnsupportedFormat { detail } => {
                format!("not a container this build can open: {detail}")
            }
            // The reader's reason is the source: say only what failed and
            // where.
            Self::Decode {
                location,
                cause: Cause(Some(_)),
                ..
            } => decode_failed("could not decode", location),
            Self::Unsupported {
                location,
                cause: Cause(Some(_)),
                ..
            } => decode_failed("refused to read", location),
            Self::Decode {
                detail, location, ..
            } => with_place(detail.clone(), location),
            Self::Unsupported {
                detail, location, ..
            } => with_place(detail.clone(), location),
            Self::ShortRead {
                at,
                got,
                wanted,
                location,
            } => with_place(
                format!(
                    "the source served {got} of {} at {at}; the transfer was short",
                    counted(*wanted, "byte")
                ),
                location,
            ),
            Self::NoSuchMessage { index, count } => {
                format!("message {index} is out of range; the file holds {count}")
            }
            Self::WrongAddressing {
                expected, detail, ..
            } => {
                format!("this session is addressed by {expected}: {detail}")
            }
            Self::InvalidOption { detail, .. } => detail.clone(),
            Self::Closed { what } => format!("this {what} was closed; open or decode it again"),
            Self::NotFetched { keys, location } => with_place(
                FieldglassError::not_fetched(keys.clone()).to_string(),
                location,
            ),
            Self::NoSuchVariable { variable } => {
                format!(
                    "no variable is called {}",
                    fieldglass_core::quoted(variable)
                )
            }
            Self::AmbiguousVariable {
                variable,
                candidates,
            } => format!(
                "{} could mean any of {} variables: {}",
                fieldglass_core::quoted(variable),
                candidates.len(),
                candidates
                    .iter()
                    .map(|c| fieldglass_core::quoted(c))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            Self::Canceled => "canceled".to_string(),
            Self::InvalidView { detail, .. } => format!("not a view this build reads: {detail}"),
            Self::Busy { what } => {
                format!("an *Async call that reads this {what} has not settled")
            }
        };
        f.write_str(&text)
    }
}

/// `could not decode message 3, section 7, byte 1234`, or `could not decode
/// the file` when nothing says where.
fn decode_failed(what: &str, location: &ErrorLocation) -> String {
    if location.is_empty() {
        format!("{what} the file")
    } else {
        format!("{what} {location}")
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Decode { cause, .. } | Self::Unsupported { cause, .. } => {
                cause.get().map(|e| e as &(dyn std::error::Error + 'static))
            }
            _ => None,
        }
    }
}

/// A string option no vocabulary holds is an [`Error::InvalidOption`], worded
/// with the nearest name when there is one (#1075).
#[cfg(any(feature = "render", feature = "analysis"))]
impl From<fieldglass_core::UnknownName> for Error {
    fn from(e: fieldglass_core::UnknownName) -> Self {
        Self::invalid_option(e.to_string())
    }
}

impl From<FieldglassError> for Error {
    fn from(e: FieldglassError) -> Self {
        // The place is lifted out into `location`, and the error behind it is
        // the source, so neither is said twice (#1072).
        let rule = e.rule().map(|r| RuleId::new(r.id()));
        let (place, kind) = e.into_parts();
        let location = ErrorLocation::from(place);
        // A short read keeps its shape across the boundary. Folding it into
        // `Decode` — which is what happened before #707 gave it a variant — told
        // a host its file was corrupt when its transfer was truncated, and those
        // call for opposite responses. Keys a store's source was never given
        // keep theirs too, as data (#1171). A variable past the whole-variable
        // budget, a read past the one-field cap, or a chunk decoding to or
        // stored as more than one chunk may decode to, is a read too large to
        // make at once, which a valid file can ask for, so it is `Unsupported`
        // rather than `Decode` (#847, #942, #970, #997). The size is one the
        // file states, so its message says the file may be damaged as well
        // (#2508). A zstd frame stating a window larger than its chunk's
        // decoder keeps is `Unsupported` too (#989), and so is a file listing
        // more objects or longer names than one listing holds (#921), or past
        // a limit on a size the file states, which may or may not be damage
        // (#2472), or sharing a dense store or a local heap that libhdf5 reads
        // (#987). A section the reader does not read is `Unsupported` too:
        // the file is valid and this build does not decode it, which `Decode`
        // (a damaged file) would misreport (#1061). So is a GRIB grid past
        // the points one field may hold (#2556). Either code keeps the rule
        // the reader's check cites, which for `Unsupported` is a limit a
        // validator also reports, such as GRIB2's point and matrix-cell
        // limits (#2573, #2572). A request the reader refused whatever the
        // file holds, such as a spectral synthesis grid past its budgets, is
        // the caller's to fix, so it is `InvalidOption`, the code a host
        // already branches on for its own bad input; no finding is made of
        // it (ADR-0022) and it carries no rule (#2667).
        // Everything else is still the long tail.
        match kind {
            FieldglassError::ShortRead { at, got, wanted } => Self::ShortRead {
                at,
                got,
                wanted,
                location,
            },
            FieldglassError::NotFetched { keys, .. } => Self::NotFetched { keys, location },
            FieldglassError::Canceled => Self::Canceled,
            FieldglassError::InvalidRequest { detail, .. } => {
                Self::invalid_option(with_place(detail, &location))
            }
            // A range that runs backward, as the chunk grid words it: the
            // caller's request, the code a reader's `InvalidRequest` for it
            // gives (#2748).
            refused @ FieldglassError::Array(
                fieldglass_core::array::ArrayError::RangeRunsBackward { .. },
            ) => Self::invalid_option(with_place(refused.to_string(), &location)),
            // An array name the container does not hold is the host's, the
            // same refusal a `Session` gives a name no variable has (#2697).
            FieldglassError::NoSuchArray { name, .. } => Self::no_such_variable(name),
            refused @ FieldglassError::Array(
                fieldglass_core::array::ArrayError::VariableTooLarge { .. }
                | fieldglass_core::array::ArrayError::FieldTooLarge { .. }
                | fieldglass_core::array::ArrayError::ChunkFieldTooLarge { .. }
                | fieldglass_core::array::ArrayError::ChunkTooLarge { .. }
                | fieldglass_core::array::ArrayError::StoredChunkTooLarge { .. }
                | fieldglass_core::array::ArrayError::ListingTooLarge { .. }
                | fieldglass_core::array::ArrayError::ListingMayBeTooLarge { .. }
                | fieldglass_core::array::ArrayError::SharedStorage { .. }
                | fieldglass_core::array::ArrayError::WindowTooLarge { .. },
            )
            | refused @ FieldglassError::UnsupportedSection(_) => Self::Unsupported {
                detail: refused.to_string(),
                location: Box::new(location),
                rule,
                cause: Cause(Some(Arc::new(refused))),
            },
            other => Self::Decode {
                detail: other.to_string(),
                location,
                rule,
                cause: Cause(Some(Arc::new(other))),
            },
        }
    }
}

/// A planner failure, in the codes a host already branches on (#1081).
///
/// Two codes cover it. A source entry or a clock the caller handed over that
/// the planner cannot use is the caller's to fix, so it is `invalid_option`.
/// A manifest that does not parse is a document that did not, which is what
/// `decode` already says about a container; the planner's own variant is kept
/// in the prose, which names the dialect and the line.
#[cfg(feature = "fetchplan")]
impl From<fieldglass_fetchplan::FetchPlanError> for Error {
    fn from(e: fieldglass_fetchplan::FetchPlanError) -> Self {
        use fieldglass_fetchplan::FetchPlanError as E;
        match e {
            E::UnknownPlaceholder { .. }
            | E::UnterminatedPlaceholder { .. }
            | E::NoCycleHours
            | E::CycleHourOutOfRange { .. }
            | E::UnsortedCycleHours { .. }
            | E::TooManyCandidates { .. }
            | E::TimeOutOfRange { .. }
            | E::OffsetPastEnd { .. }
            | E::UnfetchableRange { .. }
            | E::Array(fieldglass_core::array::ArrayError::RangeRunsBackward { .. }) => {
                Self::invalid_option(e.to_string())
            }
            other => Self::decode(other.to_string()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::error::Error as _;

    /// One of every variant.
    ///
    /// The `match` below names each variant with no wildcard. Inside this crate
    /// `#[non_exhaustive]` does not apply, so a variant added to `Error` fails
    /// to compile here until it is named, and the list it has to join is the
    /// one directly above. `api_rules` cannot do this from outside the crate,
    /// which is how `WrongAddressing` went unpinned by the conformance suite
    /// from #662 until #679.
    fn one_of_each() -> Vec<Error> {
        let all = vec![
            Error::UnsupportedFormat { detail: "x".into() },
            Error::decode("x"),
            Error::NoSuchMessage { index: 3, count: 1 },
            Error::unsupported("x"),
            Error::short_read(4, 7, 8),
            Error::wrong_addressing(crate::Addressing::Variables, "decode", Some("decode_slice")),
            Error::invalid_option("x"),
            Error::closed("handle"),
            Error::not_fetched(vec!["t/0.0".into()]),
            Error::no_such_variable("t2m"),
            Error::ambiguous_variable("t2m", vec!["a/t2m".into(), "b/t2m".into()]),
            Error::Canceled,
            Error::invalid_view("x"),
            Error::busy("handle"),
        ];
        for e in &all {
            match e {
                Error::UnsupportedFormat { .. }
                | Error::Decode { .. }
                | Error::NoSuchMessage { .. }
                | Error::Unsupported { .. }
                | Error::WrongAddressing { .. }
                | Error::ShortRead { .. }
                | Error::Closed { .. }
                | Error::InvalidOption { .. }
                | Error::NotFetched { .. }
                | Error::NoSuchVariable { .. }
                | Error::AmbiguousVariable { .. }
                | Error::Canceled
                | Error::InvalidView { .. }
                | Error::Busy { .. } => {}
            }
        }
        all
    }

    /// Every code this build can report is one the conformance suite pins, and
    /// the suite pins no code this build cannot report.
    #[cfg(feature = "conformance")]
    #[test]
    fn every_code_is_pinned_by_the_conformance_suite() {
        let mut codes: Vec<String> = one_of_each().iter().map(|e| e.code().to_string()).collect();
        codes.sort();
        codes.dedup();
        assert_eq!(codes, crate::conformance::error_codes());
    }

    /// The serde tag and `code()` are the same string by contract — a host
    /// that reads the JSON and one that calls the method must branch alike.
    #[test]
    fn the_serde_tag_is_the_code() {
        for e in one_of_each() {
            let json: serde_json::Value = serde_json::to_value(&e).expect("serialize");
            assert_eq!(
                json.get("code").and_then(|c| c.as_str()),
                Some(e.code()),
                "{e:?}"
            );
            assert!(!e.message().is_empty());
            // Both hosts copy every field onto the thrown JS `Error`, so none
            // may be one a JS error already has or one they set themselves.
            for taken in ["message", "name", "stack", "cause", "help"] {
                assert!(json.get(taken).is_none(), "{taken} in {json}");
            }
            // Lowercase, and no trailing period (C-GOOD-ERR).
            let text = e.to_string();
            assert!(!text.ends_with('.'), "{text}");
            assert!(!text.starts_with(char::is_uppercase), "{text}");
        }
    }

    /// A request a reader refused whatever the file holds is the caller's
    /// `invalid_option`, in the reader's words with the place it was refused
    /// at, when it has one; no new code reaches a host (#2667).
    #[test]
    fn a_readers_invalid_request_is_an_invalid_option() {
        let bare = Error::from(FieldglassError::invalid_request("a grid of 9 points"));
        assert_eq!(bare.code(), "invalid_option");
        assert_eq!(bare.to_string(), "a grid of 9 points");
        assert!(bare.location().is_none());
        let located = Error::from(
            FieldglassError::invalid_request("a grid of 9 points")
                .at(fieldglass_core::FieldglassErrorLocation::message(2)),
        );
        assert_eq!(located.code(), "invalid_option");
        assert_eq!(located.to_string(), "a grid of 9 points (at message 2)");
        // The core's own synthesis refusal, end to end.
        let refused = fieldglass_core::sht::synthesize_map(&[0.0; 5], 1).unwrap_err();
        let api = Error::from(refused);
        assert_eq!(api.code(), "invalid_option");
        assert!(
            api.to_string()
                .starts_with("spectral synthesis: got 5 coefficient values"),
            "{api}"
        );
    }

    /// A range that runs backward is the caller's `invalid_option` in every
    /// form it reaches a host (#2748): a reader's `InvalidRequest`, the chunk
    /// grid's own `ArrayError`, and the planner's, in the same words.
    #[test]
    #[allow(clippy::reversed_empty_ranges)]
    fn a_range_that_runs_backward_is_an_invalid_option() {
        let said = "the range 5..2 on axis 1 runs backward: it starts after it ends";
        let reader = fieldglass_core::array::check_region_runs_forward(&[0..1, 5..2]).unwrap_err();
        let grid = fieldglass_core::ChunkGrid::new(vec![4, 6], vec![2, 3])
            .unwrap()
            .chunks_covering(&[0..1, 5..2])
            .unwrap_err();
        for api in [
            Error::from(reader),
            Error::from(FieldglassError::from(grid.clone())),
        ] {
            assert_eq!(api.code(), "invalid_option", "{api}");
            assert_eq!(api.to_string(), said);
        }
        #[cfg(feature = "fetchplan")]
        {
            let api = Error::from(fieldglass_fetchplan::FetchPlanError::Array(grid));
            assert_eq!(api.code(), "invalid_option", "{api}");
            assert_eq!(api.to_string(), said);
        }
    }

    /// Each reader error maps to its own code: a mutation of the mapping (a
    /// short read folded into `decode`, the keys of an unfetched read dropped
    /// into prose, a too-large read called corrupt) fails here.
    #[test]
    fn each_reader_error_keeps_its_code() {
        use fieldglass_core::array::ArrayError;
        let cases: Vec<(FieldglassError, &str)> = vec![
            (FieldglassError::Parse("p".into()), "decode"),
            // A caller's index or region past the end keeps the code `Parse`
            // gave it before #2697 moved it to these.
            (FieldglassError::out_of_range(3, 1), "decode"),
            (
                FieldglassError::Array(ArrayError::WrongRank {
                    expected: 3,
                    found: 2,
                }),
                "decode",
            ),
            (
                FieldglassError::Array(ArrayError::PointOutOfRange {
                    axis: 0,
                    index: 4,
                    extent: 3,
                }),
                "decode",
            ),
            (
                FieldglassError::UnsupportedSection("5.99".into()),
                "unsupported",
            ),
            (
                FieldglassError::ShortRead {
                    at: 1,
                    got: 2,
                    wanted: 3,
                },
                "short_read",
            ),
            (
                FieldglassError::not_fetched(vec!["a".into()]),
                "not_fetched",
            ),
            (
                FieldglassError::invalid_request("a grid past the budget"),
                "invalid_option",
            ),
            (FieldglassError::no_such_array("t2m"), "no_such_variable"),
            (
                FieldglassError::Array(ArrayError::VariableTooLarge {
                    elements: 1,
                    element_bytes: 2,
                    bytes: 2,
                    limit: 1,
                }),
                "unsupported",
            ),
        ];
        for (e, code) in cases {
            let text = e.to_string();
            let located =
                e.at(fieldglass_core::FieldglassErrorLocation::section(7, 99).in_message(2));
            let api = Error::from(located);
            assert_eq!(api.code(), code, "{text}");
            // `invalid_option` has no location field: the place is in its
            // text (#2667).
            if code == "invalid_option" {
                assert!(api.location().is_none(), "{text}");
                assert!(
                    api.to_string()
                        .ends_with("(at message 2, section 7, byte 99)"),
                    "{api}"
                );
                continue;
            }
            // A name no array has is the `Session`'s own refusal of an
            // unknown name, which says no place (#2697).
            if code == "no_such_variable" {
                assert!(api.location().is_none(), "{text}");
                assert_eq!(api.to_string(), r#"no variable is called "t2m""#);
                continue;
            }
            let location = api.location().expect("a reader error says where");
            assert_eq!(location.message_index, Some(2), "{text}");
            assert_eq!(location.section, Some(7), "{text}");
            assert_eq!(location.byte_offset, Some(99), "{text}");
        }
    }

    /// A section the reader does not read is `unsupported`, not `decode`
    /// (#1061), and keeps the reason, the place and the reader's error that
    /// `decode` carried.
    #[test]
    fn an_unread_section_is_unsupported_and_keeps_what_decode_carried() {
        let reader = FieldglassError::UnsupportedSection("DRS template 5.99".into())
            .at(fieldglass_core::FieldglassErrorLocation::section(7, 120).in_message(3));
        let e = Error::from(reader);
        let Error::Unsupported {
            detail, location, ..
        } = &e
        else {
            panic!("not unsupported: {e:?}");
        };
        assert_eq!(detail, "unsupported: DRS template 5.99");
        assert_eq!(location.message_index, Some(3));
        assert_eq!(location.section, Some(7));
        assert_eq!(location.byte_offset, Some(120));
        let source = e.source().expect("the reader's error");
        assert!(
            matches!(
                source.downcast_ref::<FieldglassError>(),
                Some(FieldglassError::UnsupportedSection(_))
            ),
            "{source:?}"
        );
        assert_eq!(
            e.to_string(),
            "refused to read message 3, section 7, byte 120"
        );
        assert_eq!(
            e.message(),
            "unsupported: DRS template 5.99 (at message 3, section 7, byte 120)"
        );
        // A damaged section is still `decode`.
        let damaged = Error::from(FieldglassError::Parse("bitmap short".into()));
        assert_eq!(damaged.code(), "decode");
    }

    /// The reader's error is the source, its text is not repeated in the
    /// error's own, and the one-line message has both.
    #[test]
    fn a_reader_error_is_the_source_and_is_said_once() {
        let reader = FieldglassError::Parse("bitmap is 3 bytes short".into())
            .at(fieldglass_core::FieldglassErrorLocation::section(6, 120).in_message(0));
        let e = Error::from(reader).at(ErrorLocation::message(9));
        assert_eq!(
            e.to_string(),
            "could not decode message 0, section 6, byte 120"
        );
        let source = e.source().expect("the reader's error");
        assert_eq!(source.to_string(), "parse error: bitmap is 3 bytes short");
        assert!(
            source.downcast_ref::<FieldglassError>().is_some(),
            "the typed error, not its text"
        );
        assert_eq!(
            e.message(),
            "parse error: bitmap is 3 bytes short (at message 0, section 6, byte 120)"
        );
        // The session's message index does not overwrite the reader's own.
        assert_eq!(e.location().and_then(|l| l.message_index), Some(0));
    }

    /// An error with nothing behind it says its detail itself.
    #[test]
    fn an_error_with_no_source_says_its_detail() {
        let e = Error::decode("the manifest is not JSON");
        assert!(e.source().is_none());
        assert_eq!(e.to_string(), "the manifest is not JSON");
        assert_eq!(e.message(), "the manifest is not JSON");
    }

    /// An error written by 0.6, before `location` existed, still reads, with
    /// the place unknown.
    #[test]
    fn an_error_from_before_the_location_existed_still_reads() {
        let old: Error = serde_json::from_str(r#"{"code":"decode","detail":"x"}"#).unwrap();
        assert_eq!(old, Error::decode("x"));
        assert_eq!(old.location(), Some(&ErrorLocation::default()));
        let old: Error = serde_json::from_str(r#"{"code":"unsupported","detail":"x"}"#).unwrap();
        assert_eq!(old, Error::unsupported("x"));
        let old: Error =
            serde_json::from_str(r#"{"code":"short_read","at":1,"got":2,"wanted":3}"#).unwrap();
        assert_eq!(old, Error::short_read(1, 2, 3));
        let old: Error = serde_json::from_str(r#"{"code":"not_fetched","keys":["a"]}"#).unwrap();
        assert_eq!(old, Error::not_fetched(vec!["a".into()]));
        // A `wrong_addressing` error from before it named its calls reads,
        // and a JavaScript host leaves its prose as it was.
        let old: Error = serde_json::from_str(
            r#"{"code":"wrong_addressing","expected":"messages","detail":"`decode_slice` x"}"#,
        )
        .unwrap();
        assert_eq!(old.clone().in_javascript(), old);
        assert_eq!(
            old.to_string(),
            "this session is addressed by messages: `decode_slice` x"
        );
    }

    /// A `wrong_addressing` error's three shapes, in Rust and as both
    /// JavaScript hosts throw it (#2144).
    #[test]
    fn a_wrong_addressing_error_names_its_calls_in_the_api_called() {
        use crate::Addressing;
        let e = Error::wrong_addressing(
            Addressing::Variables,
            "decode_display",
            Some("decode_slice"),
        );
        assert_eq!(
            e.to_string(),
            "this session is addressed by variables: `decode_display` addresses messages; call \
             `decode_slice` instead"
        );
        let js = e.in_javascript();
        assert_eq!(
            js.to_string(),
            "this session is addressed by variables: `decodeDisplay` addresses messages; call \
             `decodeSlice` instead"
        );
        assert_eq!(
            serde_json::to_value(&js).unwrap(),
            serde_json::json!({
                "code": "wrong_addressing",
                "expected": "variables",
                "detail": "`decodeDisplay` addresses messages; call `decodeSlice` instead",
                "called": "decodeDisplay",
                "instead": "decodeSlice",
            })
        );

        // A hint is kept, after the renamed calls, and names no call.
        let js = Error::wrong_addressing(Addressing::Messages, "decode_line", Some("decode"))
            .with_hint("a message has no axes to read along")
            .in_javascript();
        assert_eq!(
            js.to_string(),
            "this session is addressed by messages: `decodeLine` addresses variables; call \
             `decode` instead; a message has no axes to read along"
        );

        // The right call given the other mode's target: no other call.
        let js = Error::wrong_addressing(Addressing::Messages, "render_grid", None)
            .with_hint("pass a message index")
            .in_javascript();
        assert_eq!(
            js.to_string(),
            "this session is addressed by messages: `renderGrid` was asked about variables; pass \
             a message index"
        );
        // `null`, not a missing key: indexing a `Value` reads both as `Null`.
        assert_eq!(
            serde_json::to_value(&js).unwrap().get("instead"),
            Some(&serde_json::Value::Null)
        );

        // No call for the question.
        let js =
            Error::wrong_addressing(Addressing::Variables, "attach_grid", None).in_javascript();
        assert_eq!(
            js.to_string(),
            "this session is addressed by variables: `attachGrid` was asked about messages"
        );

        // A hint on any other error is no hint at all.
        let other = Error::invalid_option("x");
        assert_eq!(other.clone().with_hint("y"), other);

        // A mode this build does not know is left as it was, not worded as
        // another (#2144).
        let unknown: Error = serde_json::from_str(
            r#"{"code":"wrong_addressing","expected":"stations","detail":"`x_y` d","called":"x_y"}"#,
        )
        .unwrap();
        assert_eq!(unknown.clone().in_javascript(), unknown);

        // Reports (#1997): a message call asked of them, and a report call
        // asked of a message stream, each in the API called.
        let js =
            Error::wrong_addressing(Addressing::Features, "decode", Some("report")).in_javascript();
        assert_eq!(
            js.to_string(),
            "this session is addressed by features: `decode` addresses messages or \
             variables; call `report` instead"
        );
        let js = Error::wrong_addressing(Addressing::Messages, "report_messages", Some("message"))
            .in_javascript();
        assert_eq!(
            js.to_string(),
            "this session is addressed by messages: `reportMessages` addresses features; call \
             `message` instead"
        );

        // A name of one word, or of several, and every other error as it was.
        assert_eq!(javascript_name("variable"), "variable");
        assert_eq!(
            javascript_name("decode_line_combined"),
            "decodeLineCombined"
        );
        let other = Error::invalid_option("`decode_slice`");
        assert_eq!(other.clone().in_javascript(), other);
    }

    /// Keeping a cause took none of the auto traits 0.6 `Error` had.
    #[test]
    fn an_error_is_still_send_sync_and_unwind_safe() {
        fn traits<T: Send + Sync + std::panic::UnwindSafe + std::panic::RefUnwindSafe>() {}
        traits::<Error>();
        traits::<Cause>();
    }

    /// The keys cross as an array, and read back.
    #[test]
    fn not_fetched_carries_its_keys_as_data() {
        let e = Error::from(FieldglassError::not_fetched(vec![
            "t/0.0".into(),
            "t/0.1".into(),
        ]))
        .at(ErrorLocation::variable("t"));
        let json = serde_json::to_value(&e).expect("serialize");
        assert_eq!(json["code"], "not_fetched");
        assert_eq!(json["keys"], serde_json::json!(["t/0.0", "t/0.1"]));
        assert_eq!(json["location"]["variable"], "t");
        assert_eq!(json["location"]["messageIndex"], serde_json::Value::Null);
        let back: Error = serde_json::from_value(json).expect("deserialize");
        assert_eq!(back, e);
        assert!(e.help().is_some());
    }

    /// An `unsupported` refusal keeps the rule its reader's check cites
    /// (#2573): `rule()` returns it and the wire carries it as `rule`, as a
    /// `decode` one's. One that cites none, or that the session raised
    /// itself, carries `null`, and one written before the key existed reads
    /// back as citing none. `Finding::refused` builds no finding from either.
    #[test]
    fn an_unsupported_refusal_keeps_the_rule_it_cites() {
        static LIMIT: fieldglass_core::Rule =
            fieldglass_core::Rule::new("test.limit", "Reader limit", &[]);
        let cited = Error::from(
            FieldglassError::UnsupportedSection("too many points".into())
                .at(fieldglass_core::FieldglassErrorLocation::section(3, 16).in_message(0))
                .citing(&LIMIT),
        );
        assert_eq!(cited.code(), "unsupported");
        assert_eq!(cited.rule(), Some("test.limit"));
        let json = serde_json::to_value(&cited).expect("serialize");
        assert_eq!(json["rule"], "test.limit");
        assert_eq!(json["location"]["section"], 3);
        let back: Error = serde_json::from_value(json).expect("deserialize");
        assert_eq!(back.rule(), Some("test.limit"));
        assert!(crate::Finding::refused(&cited).is_none());
        assert!(crate::Finding::refused(&back).is_none());

        for bare in [
            Error::from(FieldglassError::UnsupportedSection(
                "DRS template 5.99".into(),
            )),
            Error::unsupported("a spectral field has no points to probe"),
        ] {
            assert_eq!(bare.rule(), None, "{bare:?}");
            let json = serde_json::to_value(&bare).expect("serialize");
            // Present on the wire as `null`, not left out.
            assert_eq!(
                json.as_object().expect("an object").get("rule"),
                Some(&serde_json::Value::Null),
                "{json}"
            );
        }
        let old: Error =
            serde_json::from_value(serde_json::json!({"code": "unsupported", "detail": "x"}))
                .expect("an error written before 0.7.0");
        assert_eq!(old.rule(), None);
    }

    /// A rule id prints as its string, crosses as one, and hashes as a key.
    #[test]
    fn a_rule_id_is_its_string() {
        let id = RuleId::new("grib2.section.order");
        assert_eq!(id.to_string(), "grib2.section.order");
        assert_eq!(serde_json::to_value(&id).unwrap(), "grib2.section.order");
        let set: std::collections::HashSet<RuleId> = [id.clone(), id].into_iter().collect();
        assert_eq!(set.len(), 1);
    }
}

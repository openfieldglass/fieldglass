//! Error types and helpers: [`FieldglassError`], plus [`printable_bytes`],
//! which turns raw bytes into readable text for an error message, and the
//! [`Rule`] and [`Reference`] a reader cites when it refuses or repairs input,
//! and the [`Finding`] it reports, capped by [`listed`]
//! (ADR-0022).
//!
//! Every reader in the workspace returns `FieldglassError`, so a program that
//! reads several formats handles one error type. Its variants split failures
//! into cases a host can act on differently:
//!
//! - [`InvalidMagic`](FieldglassError::InvalidMagic): the file doesn't start
//!   with the signature of the format it was opened as.
//! - [`Parse`](FieldglassError::Parse): the format is right, but a section
//!   didn't parse.
//! - [`UnsupportedSection`](FieldglassError::UnsupportedSection): the section
//!   parsed, but uses a template or packing this build doesn't decode, or
//!   packs values wider than it reads.
//! - [`ShortRead`](FieldglassError::ShortRead): a source returned fewer bytes
//!   than it was asked for. This is a transfer problem, not a broken file, so
//!   a host can retry it.
//! - [`WrongLayout`](FieldglassError::WrongLayout),
//!   [`OutOfRange`](FieldglassError::OutOfRange) and
//!   [`Array`](FieldglassError::Array): the request didn't fit the file, such
//!   as an index past the end or a read too large to hold.
//! - [`Io`](FieldglassError::Io): reading from disk failed.
//! - [`NotFetched`](FieldglassError::NotFetched): a keyed source was never
//!   given objects the read needs. The keys are data, so a host fetches them
//!   and calls again.
//! - [`InvalidRequest`](FieldglassError::InvalidRequest): the caller asked
//!   for something the call refuses whatever the file holds, such as a
//!   spectral synthesis onto a grid past its budgets. Nothing about the
//!   file is wrong.
//! - [`NoSuchArray`](FieldglassError::NoSuchArray): the caller asked for an
//!   array by a name the container does not hold. That is the caller's
//!   request too, kept apart so a host can say which name was wrong.
//! - [`Located`](FieldglassError::Located): any of the above, with where in
//!   the file it happened. A reader adds a [`FieldglassErrorLocation`] at its section and
//!   message boundaries, and [`FieldglassError::kind`] looks past it.
//!
//! The enum is `#[non_exhaustive]`, so a new variant isn't a breaking change.
//! A `match` on it needs a wildcard arm.
//!
//! `printable_bytes` escapes anything unprintable, so a message about
//! unexpected bytes never puts raw binary into a log.

/// Everything the parsing and decode surface can fail with.
///
/// `#[non_exhaustive]` (#554) because four crates carrying this type are
/// published, so without it *every* new variant is a breaking change for a
/// downstream `match` — which is what has kept the structured variants this
/// enum still wants out of it. Adding one is now additive, and a consumer
/// matching on it needs a wildcard arm.
// No `Clone` and no `PartialEq` (#556), and the compiler settles it rather
// than taste: the `Io` variant holds a `std::io::Error`, which implements
// neither.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum FieldglassError {
    /// Reading the file failed.
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    /// The bytes are the right format but a section did not parse.
    ///
    /// That includes a section that states something its format does not
    /// define: a value a code table reserves, or codes as missing where the
    /// decode needs it, or an indicator with nothing to point at. The file is
    /// damaged, as opposed to [`Self::UnsupportedSection`] (#1061).
    ///
    /// For GRIB2, "reserves" means reserved in the tables this build knows
    /// (WMO GRIB2 tables version 37), and only in a message whose §1 states
    /// that version or an earlier published one (1 to 37). Template numbers
    /// are excepted: see [`Self::UnsupportedSection`].
    ///
    /// The long tail, deliberately (#554): a variant per message would be a
    /// hundred of them. A recurring *shape* earns a variant; a one-off does
    /// not.
    #[error("parse error: {0}")]
    Parse(String),
    /// The leading bytes are not the magic this reader expects.
    ///
    /// Built with [`Self::invalid_magic`], which renders `found` printably.
    #[error("invalid magic bytes: expected {expected}, found {found}")]
    InvalidMagic {
        /// The magic this reader requires, as it would be written.
        expected: &'static str,
        /// What was there instead, escaped for display.
        found: String,
    },
    /// The section parsed, but names a template or packing this build does not
    /// decode, or packs values wider than it reads (see
    /// [`Self::packed_width`]), or states a grid of more points, a matrix
    /// of values of more cells, or a spectral truncation of more
    /// coefficients, than it decodes in one field (see
    /// [`Self::too_many_points`],
    /// [`matrix_cell_count`](crate::matrix::matrix_cell_count) and
    /// [`coefficient_count`](crate::sht::coefficient_count)).
    ///
    /// Only for what the format defines: a value in a code table's range for
    /// local use counts, a reserved one is [`Self::Parse`] (#1061). Two
    /// exceptions, because a later edition of a table can define a value the
    /// one this build knows (WMO GRIB2 tables version 37) reserves, so a file
    /// that uses it may be valid and only not read here:
    ///
    /// - A template number (GRIB2 Code Tables 3.1, 4.0 and 5.0, GRIB1's data
    ///   representation type) this build does not read is this variant,
    ///   whether the table defines the number or reserves it.
    /// - A GRIB2 value reserved in version 37 is this variant in a message
    ///   whose §1 states a newer master tables version (38 to 254), 0, the
    ///   experimental tables, or 255, which says only local tables are in
    ///   use.
    ///
    /// Every reader returns it, for a filter, codec, compression or data type
    /// as well, so its text is `unsupported: …` and names no section; a GRIB
    /// reader's location names the section (#2057).
    #[error("unsupported: {0}")]
    UnsupportedSection(String),
    /// The call does not apply to the layout the reader opened — asking a
    /// classic NetCDF file for its NetCDF-4 / HDF5 metadata, say. Nothing
    /// failed to decode; the question was put to the wrong file, which is why
    /// this is not [`Self::Parse`]. A caller that matched on the layout first
    /// cannot produce it.
    #[error("not applicable to this file's layout: {0}")]
    WrongLayout(String),
    /// An index outside the collection it addresses.
    #[error("index {index} is outside the {bound} available")]
    OutOfRange {
        /// The index that was asked for.
        index: usize,
        /// How many there are, so the valid range is `0..bound`.
        bound: usize,
    },
    /// A source served fewer bytes than it was asked for.
    ///
    /// Its own variant, not [`Self::Parse`], because it is not a statement
    /// about the file: the bytes that arrived are fine as far as they go, and
    /// there are simply fewer of them than were requested. An in-memory buffer
    /// cannot produce this — [`ByteSource::read`](crate::bytes::ByteSource::read)
    /// bounds-checks against its own size — so it means a transport, and the
    /// right answer to a truncated transfer is to retry it. A corrupt file is
    /// to be reported. A host that saw both as `Parse` could not tell which it
    /// had (#707).
    #[error("the source served {got} of {} at {at}", counted(*.wanted, "byte"))]
    ShortRead {
        /// Offset in the source the read began at.
        at: u64,
        /// How many bytes came back.
        got: u64,
        /// How many were asked for.
        wanted: u64,
    },
    /// The array arithmetic refused something: a chunk-grid index or region,
    /// or a whole-variable read past [`MAX_VARIABLE_BYTES`](crate::MAX_VARIABLE_BYTES).
    ///
    /// Carried rather than flattened into a string so a reader that returns
    /// this type still hands back the numbers that failed: the axis and
    /// extent, or the element count and bytes.
    /// [`ArrayError`](crate::array::ArrayError) is its own type because
    /// callers keep it in enums deriving `Clone` and `PartialEq`, which this
    /// one cannot.
    #[error(transparent)]
    Array(#[from] crate::array::ArrayError),
    /// A keyed source was never given objects the read needs (#1171).
    ///
    /// Not the fill value and not a broken store: the host has not fetched
    /// them yet. The keys are data so a host can fetch exactly those and call
    /// again, rather than parse them out of prose. A key held only in part (a
    /// shard given by range) is named whole.
    ///
    /// Build one with [`FieldglassError::not_fetched`].
    #[error("{} not fetched: {}", count_keys(keys.len()), name_keys(keys))]
    #[non_exhaustive]
    NotFetched {
        /// The keys this read reached and the source was never given, in the
        /// order the read would have asked for them, each once. Once they are
        /// given, a retry may name more: a read that needs one object to find
        /// the next stops at the first it lacks.
        keys: Vec<String>,
    },
    /// The caller canceled the work through a
    /// [`CancelFlag`](crate::cancel::CancelFlag) (#1527).
    #[error("canceled")]
    Canceled,
    /// The caller's request is refused, whatever the file holds (#2667).
    ///
    /// The arguments ask for something the call does not do, such as a spectral
    /// synthesis onto a grid past its budgets or from a coefficient array of
    /// the wrong length, byte ranges handed to a
    /// [`PrefetchedObjects`](crate::bytes::PrefetchedObjects) that disagree
    /// about their object (which a remote object rewritten between two
    /// fetches can cause, as well as a host's mistake), a forward search
    /// for no bytes at all, or a slice that draws one axis twice (#2697).
    /// An array by a name the container does not hold is
    /// [`Self::NoSuchArray`]. The file is not damaged, as
    /// [`Self::Parse`] would say, and the source did not fail, so it is not
    /// [`is_source_failure`](Self::is_source_failure). The caller fixes the
    /// request; calling again with the same one fails the same way.
    ///
    /// Build one with [`FieldglassError::invalid_request`].
    #[error("invalid request: {detail}")]
    #[non_exhaustive]
    InvalidRequest {
        /// What was refused, and what it would have had to be.
        detail: String,
    },
    /// The caller named an array the container does not hold (#2697).
    ///
    /// No array, variable or image of the container is called `name`, and
    /// none was left out under it: one the container lists in
    /// [`ArraySource::left_out`](crate::array::ArraySource::left_out) is
    /// refused as [`LeftOut::refusal`](crate::array::LeftOut::refusal) says.
    /// Like [`Self::InvalidRequest`], the file is not damaged and the source
    /// did not fail; the caller asks again by a name the container lists.
    ///
    /// Build one with [`FieldglassError::no_such_array`].
    #[error("no array is called {}", quoted(.name))]
    #[non_exhaustive]
    NoSuchArray {
        /// The name that was asked for, as given.
        name: String,
    },
    /// Another error, with where in the file it happened (#1072).
    ///
    /// Its text is the error's, then the place: `parse error: … (at message
    /// 3, section 7, byte 1234)`. The error is in the text rather than the
    /// [`source`](std::error::Error::source), never both, so a caller that
    /// prints this with `{}` loses nothing. Built with [`FieldglassError::at`],
    /// which merges into an existing location rather than nesting a second
    /// one, so an error holds at most one of these and it is the outermost.
    /// Match on [`FieldglassError::kind`] to see past it.
    ///
    /// It also carries the [`Rule`] the failing check enforces, when the
    /// check names one ([`FieldglassError::citing`], ADR-0022): a refusal
    /// is then the same thing as a validator's `fatal` finding of that rule.
    /// A location built only to carry a rule, with no place known, adds
    /// nothing to the text.
    #[error("{error}{}", place_suffix(location))]
    #[non_exhaustive]
    Located {
        /// Where the failure happened, as far as the reader knows.
        location: FieldglassErrorLocation,
        /// The failure.
        error: Box<FieldglassError>,
        /// The rule the failing check enforces, when it names one.
        rule: Option<&'static Rule>,
    },
}

/// ` (at …)` for a [`FieldglassError::Located`] text, or nothing when no
/// place is known.
fn place_suffix(location: &FieldglassErrorLocation) -> String {
    if location.is_empty() {
        String::new()
    } else {
        format!(" (at {location})")
    }
}

/// The count half of a [`FieldglassError::NotFetched`] text.
fn count_keys(n: usize) -> String {
    if n == 1 {
        "1 key is".to_string()
    } else {
        format!("{n} keys are")
    }
}

/// The names half of a [`FieldglassError::NotFetched`] text: the first few
/// keys, since a read can owe thousands of chunks and the full list is data.
fn name_keys(keys: &[String]) -> String {
    const NAMED: usize = 4;
    let mut out: Vec<String> = keys.iter().take(NAMED).map(|k| quoted(k)).collect();
    if keys.len() > NAMED {
        out.push(format!("and {} more", keys.len() - NAMED));
    }
    out.join(", ")
}

/// Where an error happened, as far as the reader that raised it knows
/// (#1072).
///
/// Every field is optional because each format knows different things: a GRIB
/// reader knows the message, the section and a byte offset, and for a data
/// section the template it decodes; an array reader knows the variable. The
/// fields are the ones a host can act on or show. A validator's finding says
/// where it is with these fields too, and adds beside them how many bytes it
/// covers and the object it is about, which an error does not need
/// (ADR-0022).
///
/// `#[non_exhaustive]`, so build one with the constructors and setters below,
/// and a new field is not a breaking change.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct FieldglassErrorLocation {
    /// The message's index, counting from 0, within the bytes the reader was
    /// given. For a reader opened on one message, such as a GRIB reader's
    /// `from_message_at` or a GRIB2 `MessagePrefix`, that is that message,
    /// so 0, not its index in the file.
    ///
    /// A GRIB2 message that carries several fields (FM 92 code form, Note 4)
    /// is one entry per field, and this is the entry's index: the index a
    /// caller decodes it by. [`field_in_message`](Self::field_in_message)
    /// then says which field of its message that entry is.
    pub message_index: Option<usize>,
    /// Which field of a GRIB2 message that carries several, counting from 1
    /// as wgrib2's `N.k` does (#1840). `None` for a message of one field, and
    /// for every format that has no such thing.
    pub field_in_message: Option<u32>,
    /// The first byte of what this location is about, within the bytes the
    /// reader was given. For a reader opened on one message it counts from
    /// that message's start, not the file's.
    ///
    /// In a [`Finding`] it is the first byte the finding covers, which may
    /// lie within the section, such as the octets of the one value it is
    /// about; the finding's byte length says how many. In an error that is a
    /// GRIB2 reader's refusal it is where the `fatal` finding for it starts,
    /// so the two agree (#2286): the first of the octets the check is about
    /// when that finding covers only those, such as section 0's length or a
    /// section header's number, and else the section's first byte. In any
    /// other error it is the section's first byte when
    /// [`section`](Self::section) is known; in an error in a classic NetCDF
    /// header's lists of dimensions, attributes and variables, the first byte
    /// of the field it fails on; in a classic NetCDF variable's read that runs
    /// past the end of the file, the first byte of its `begin` field when its
    /// data or first record runs past the end of the file, or its record slab
    /// past the end of its record, and else of `numrecs` (byte 4), a later
    /// record being the one the file lacks (#2443), though no byte when its
    /// shape gives more bytes than any file can hold; in one refused because
    /// its `begin` lies inside the header (#2447), or because its `begin`
    /// puts a record variable's data before the end of the fixed variables'
    /// data, before the records or past the end of its record, or a fixed
    /// variable's among the records (#2453), the first byte of that `begin`
    /// field; else the first byte of the message the error is in,
    /// when the reader knows one (a TIFF's IFD counts as a message; an error
    /// in its header is in none, at byte 0, or at the first-IFD offset, byte 4
    /// or in BigTIFF 8, when that offset is at fault). `None` when the reader
    /// knows no byte: an HDF5 or NetCDF-4 error, a Zarr error, and any other
    /// classic NetCDF error.
    pub byte_offset: Option<u64>,
    /// The section's number in its edition's own numbering: GRIB2 sections 0
    /// to 8, GRIB1 sections 0 to 5.
    pub section: Option<u8>,
    /// The template the section is decoded by, as WMO writes it: `5.51`.
    pub template: Option<String>,
    /// The variable or array, by its name in the file.
    pub variable: Option<String>,
}

impl FieldglassErrorLocation {
    /// A location in message `index`.
    #[must_use]
    pub fn message(index: usize) -> Self {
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

    /// Section `number`, at byte `offset`: where the section starts, or the
    /// first byte within it that the location is about.
    #[must_use]
    pub fn section(number: u8, offset: u64) -> Self {
        Self {
            section: Some(number),
            byte_offset: Some(offset),
            ..Self::default()
        }
    }

    /// This location, starting at byte `offset`.
    #[must_use]
    pub fn at_offset(mut self, offset: u64) -> Self {
        self.byte_offset = Some(offset);
        self
    }

    /// This location, in message `index`.
    #[must_use]
    pub fn in_message(mut self, index: usize) -> Self {
        self.message_index = Some(index);
        self
    }

    /// This location, in field `field` of its message, counting from 1.
    #[must_use]
    pub fn in_field(mut self, field: u32) -> Self {
        self.field_in_message = Some(field);
        self
    }

    /// This location, decoded by template `section.number`.
    #[must_use]
    pub fn with_template(mut self, section: u8, number: u16) -> Self {
        self.template = Some(format!("{section}.{number}"));
        self
    }

    /// Whether nothing is known.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// Fill each field this location does not know from `outer`.
    ///
    /// The inner location is the more specific one: a section's offset wins
    /// over its message's.
    pub fn fill_from(&mut self, outer: &FieldglassErrorLocation) {
        let FieldglassErrorLocation {
            message_index,
            field_in_message,
            byte_offset,
            section,
            template,
            variable,
        } = outer;
        self.message_index = self.message_index.or(*message_index);
        self.field_in_message = self.field_in_message.or(*field_in_message);
        self.byte_offset = self.byte_offset.or(*byte_offset);
        self.section = self.section.or(*section);
        if self.template.is_none() {
            self.template.clone_from(template);
        }
        if self.variable.is_none() {
            self.variable.clone_from(variable);
        }
    }
}

impl std::fmt::Display for FieldglassErrorLocation {
    /// `message 3, section 7, template 5.0, byte 1234`, naming only what is
    /// known, or `an unknown place` when nothing is.
    ///
    /// For a field of a message that carries several, the index counts
    /// fields, not messages, so it is named an entry and the field is said
    /// beside it: `entry 3 (field 2 of its message), section 7, …` (#1840).
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut parts = Vec::new();
        if let Some(v) = &self.variable {
            parts.push(format!("variable {}", quoted(v)));
        }
        match (self.message_index, self.field_in_message) {
            (Some(i), Some(k)) => parts.push(format!("entry {i} (field {k} of its message)")),
            (Some(i), None) => parts.push(format!("message {i}")),
            (None, Some(k)) => parts.push(format!("field {k} of its message")),
            (None, None) => {}
        }
        if let Some(s) = self.section {
            parts.push(format!("section {s}"));
        }
        if let Some(t) = &self.template {
            parts.push(format!("template {t}"));
        }
        if let Some(o) = self.byte_offset {
            parts.push(format!("byte {o}"));
        }
        if parts.is_empty() {
            f.write_str("an unknown place")
        } else {
            f.write_str(&parts.join(", "))
        }
    }
}

impl FieldglassError {
    /// An [`InvalidMagic`](Self::InvalidMagic) naming what was expected and
    /// what the bytes held.
    ///
    /// A constructor rather than a struct literal at each call site so the
    /// rendering of `found` happens once: a reader that built the string itself
    /// would be free to print raw bytes, which is the thing
    /// [`printable_bytes`] exists to prevent. Pass the bytes at the position
    /// the magic was expected; only the leading few are kept, since a magic is
    /// never long and the rest is unbounded attacker data.
    #[must_use]
    pub fn invalid_magic(expected: &'static str, found: &[u8]) -> Self {
        const KEPT: usize = 8;
        Self::InvalidMagic {
            expected,
            found: printable_bytes(&found[..found.len().min(KEPT)]),
        }
    }

    /// An [`OutOfRange`](Self::OutOfRange) for `index` against a collection of
    /// `bound` items.
    #[must_use]
    pub fn out_of_range(index: usize, bound: usize) -> Self {
        Self::OutOfRange { index, bound }
    }

    /// The refusal for a packed field `bits` wide, which a caller makes for a
    /// width over the 32 bits [`BitReader`](crate::bits::BitReader) reads at
    /// once. `what` names the field, as in `"simple packing: bits_per_value"`.
    ///
    /// Neither GRIB edition limits a packed width to 32 bits, so a field 33 to
    /// 64 bits wide can be valid, and it is
    /// [`UnsupportedSection`](Self::UnsupportedSection): not read by this
    /// build (#2155). A field wider than 64 bits is [`Parse`](Self::Parse),
    /// as eccodes refuses one wider than the `long` it reads a packed value
    /// into, 64 bits on 64-bit Linux and macOS.
    #[must_use]
    pub fn packed_width(what: &str, bits: u64) -> Self {
        if bits <= 64 {
            Self::UnsupportedSection(format!(
                "{what} of {bits} bits is wider than the 32 bits Fieldglass reads"
            ))
        } else {
            Self::Parse(format!("{what} of {bits} bits is wider than 64 bits"))
        }
    }

    /// The refusal for a grid of `points` points, more than the
    /// [`MAX_FIELD_POINTS`](crate::MAX_FIELD_POINTS) one field may hold.
    /// `grid` names the grid as the message states it, as in `"the grid
    /// 10000×10000"`.
    ///
    /// Neither GRIB edition limits a grid to that many points, so a grid this
    /// large can be valid, and it is
    /// [`UnsupportedSection`](Self::UnsupportedSection): a limit of this
    /// reader, as [`packed_width`](Self::packed_width)'s is. The count
    /// follows from fields the file states, though, and a damaged field reads
    /// the same as a large valid grid, so the text says the file may be fine
    /// or may be damaged, as
    /// [`ArrayError::ListingMayBeTooLarge`](crate::array::ArrayError::ListingMayBeTooLarge)'s
    /// does (#2556). Before they reach it, the GRIB readers refuse as damage
    /// a grid whose bit map, or whose data packed at one width a value, is
    /// too short for its points.
    #[must_use]
    pub fn too_many_points(grid: &str, points: u64) -> Self {
        Self::UnsupportedSection(format!(
            "{grid} has {points} points, more than the {} this reader decodes in one \
             field. The file may be fine, or it may be damaged.",
            crate::MAX_FIELD_POINTS
        ))
    }

    /// [`NotFetched`](Self::NotFetched) for `keys`.
    #[must_use]
    pub fn not_fetched(keys: Vec<String>) -> Self {
        Self::NotFetched { keys }
    }

    /// [`InvalidRequest`](Self::InvalidRequest) saying `detail`.
    #[must_use]
    pub fn invalid_request(detail: impl Into<String>) -> Self {
        Self::InvalidRequest {
            detail: detail.into(),
        }
    }

    /// [`NoSuchArray`](Self::NoSuchArray) for `name`.
    #[must_use]
    pub fn no_such_array(name: impl Into<String>) -> Self {
        Self::NoSuchArray { name: name.into() }
    }

    /// This error, at `location`.
    ///
    /// An error that already has a location keeps what it knows and takes
    /// only the fields it lacks from `location`, so a reader can add the
    /// section and its caller the message without nesting. An empty location
    /// changes nothing.
    #[must_use]
    pub fn at(self, location: FieldglassErrorLocation) -> Self {
        match self {
            Self::Located {
                location: mut inner,
                error,
                rule,
            } => {
                inner.fill_from(&location);
                Self::Located {
                    location: inner,
                    error,
                    rule,
                }
            }
            other if location.is_empty() => other,
            other => Self::Located {
                location,
                error: Box::new(other),
                rule: None,
            },
        }
    }

    /// This error, raised by a check of `rule` (ADR-0022 decision 5).
    ///
    /// The innermost check names the rule: an error that names one already
    /// keeps it, so a section parser's specific rule is not replaced by a
    /// caller's broader one. The error's text is unchanged.
    #[must_use]
    pub fn citing(self, rule: &'static Rule) -> Self {
        match self {
            Self::Located {
                location,
                error,
                rule: named,
            } => Self::Located {
                location,
                error,
                rule: named.or(Some(rule)),
            },
            other => Self::Located {
                location: FieldglassErrorLocation::default(),
                error: Box::new(other),
                rule: Some(rule),
            },
        }
    }

    /// The rule the failing check enforces, when it named one with
    /// [`citing`](Self::citing).
    #[must_use]
    pub fn rule(&self) -> Option<&'static Rule> {
        match self {
            Self::Located { rule, .. } => *rule,
            _ => None,
        }
    }

    /// Where this error happened, if a reader said.
    #[must_use]
    pub fn location(&self) -> Option<&FieldglassErrorLocation> {
        match self {
            Self::Located { location, .. } if !location.is_empty() => Some(location),
            _ => None,
        }
    }

    /// The error itself, past any [`Located`](Self::Located) wrapper: what
    /// to `match` on.
    #[must_use]
    pub fn kind(&self) -> &Self {
        match self {
            Self::Located { error, .. } => error.kind(),
            other => other,
        }
    }

    /// Whether this is the source failing rather than the file (#2512): an
    /// [`Io`](Self::Io) error, a [`ShortRead`](Self::ShortRead), a
    /// [`NotFetched`](Self::NotFetched) or a [`Canceled`](Self::Canceled),
    /// past any [`Located`](Self::Located) wrapper.
    ///
    /// None of them says anything about the bytes the read was for, so a
    /// reader that answers a question about the file from a read passes these
    /// on as errors, rather than reading one as a message it does not
    /// support or a section that does not parse.
    #[must_use]
    pub fn is_source_failure(&self) -> bool {
        // Every variant by name, so a new one has to be placed on one side.
        match self {
            Self::Io(_) | Self::ShortRead { .. } | Self::NotFetched { .. } | Self::Canceled => true,
            Self::Parse(_)
            | Self::InvalidMagic { .. }
            | Self::UnsupportedSection(_)
            | Self::WrongLayout(_)
            | Self::OutOfRange { .. }
            | Self::Array(_)
            | Self::InvalidRequest { .. }
            | Self::NoSuchArray { .. } => false,
            Self::Located { error, .. } => error.is_source_failure(),
        }
    }

    /// What a finding made from this error says (ADR-0022 decision 5,
    /// #2408): the reader's own words, without the place a
    /// [`Located`](Self::Located) adds, which the finding carries as its
    /// location, and without the lead its kind puts first: the
    /// `parse error: ` of a [`Parse`](Self::Parse) error and the
    /// `unsupported: ` of an [`UnsupportedSection`](Self::UnsupportedSection)
    /// one. Any other kind gives its whole text: an invalid magic's says what
    /// was expected and what was found.
    ///
    /// The error's own text is unchanged: this is only the finding's.
    #[must_use]
    pub fn finding_message(&self) -> String {
        match self.kind() {
            Self::Parse(said) | Self::UnsupportedSection(said) => said.clone(),
            other => other.to_string(),
        }
    }

    /// The location (empty if none) and the error itself, taken apart. The
    /// [`rule`](Self::rule) is not among the parts: read it first.
    #[must_use]
    pub fn into_parts(self) -> (FieldglassErrorLocation, Self) {
        match self {
            Self::Located {
                location, error, ..
            } => {
                let (mut inner, kind) = error.into_parts();
                inner.fill_from(&location);
                (inner, kind)
            }
            other => (FieldglassErrorLocation::default(), other),
        }
    }
}

/// `result`'s value, or `None` for an error that is not a failure of the
/// source, which is passed on (#2512).
///
/// For a reader's answer that has a "cannot tell" of its own, such as a
/// packing label for a header that does not parse: an error about the bytes
/// is that answer, and a failure of the source
/// ([`FieldglassError::is_source_failure`]) is the caller's error, not an
/// answer about the file.
///
/// # Errors
///
/// `result`'s error, when it is a failure of the source.
pub fn unless_source_failed<T>(
    result: Result<T, FieldglassError>,
) -> Result<Option<T>, FieldglassError> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(e) if e.is_source_failure() => Err(e),
        Err(_) => Ok(None),
    }
}

/// Render bytes for an error message, escaping anything unprintable.
///
/// The "found" half of a magic mismatch is arbitrary binary — a stale offset
/// lands in packed data — and printing it raw would put control characters into
/// a host's log or a test's assertion output. Public because
/// `fieldglass-fetchplan` reports the same mismatch about a fetched message and
/// had its own copy of this; one implementation means the two cannot render the
/// same bytes differently.
#[must_use]
pub fn printable_bytes(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|&b| {
            if b.is_ascii_graphic() || b == b' ' {
                (b as char).to_string()
            } else {
                format!("\\x{b:02x}")
            }
        })
        .collect()
}

/// `count` of `noun`, with an `s` unless the count is 1, for a message:
/// "1 byte", "0 bytes", "2 octets". The readers' wording, not an API to build
/// on.
#[doc(hidden)]
#[must_use]
pub fn counted<N: std::fmt::Display + PartialEq + From<u8>>(count: N, noun: &str) -> String {
    let s = if count == N::from(1) { "" } else { "s" };
    format!("{count} {noun}{s}")
}

/// A shape for a message, `3 × 4`, or `scalar` for one with no dimensions.
/// The readers' wording, not an API to build on.
#[doc(hidden)]
#[must_use]
pub fn shape_words<N: std::fmt::Display>(shape: &[N]) -> String {
    if shape.is_empty() {
        return "scalar".to_string();
    }
    let sizes: Vec<String> = shape.iter().map(ToString::to_string).collect();
    sizes.join(" × ")
}

/// Quote a name from a file or a request for an error message: wrapped in
/// `"`, with only what would break the quoting or hide in it escaped.
///
/// Rust's `{:?}` is not that: it also escapes every combining mark, so
/// `temperature` typed with a decomposed `e` and an acute accent (what a Zarr
/// directory made on a macOS HFS+ volume holds) reads back as
/// `"tempe\u{301}rature"`, while the variables list shows it as typed. This
/// writes text as it was typed, except for:
///
/// - `"` and `\`, escaped with a backslash, so the quoted text ends where the
///   name ends;
/// - the control characters (Unicode category Cc), as `\n`, `\r`, `\t`, `\0`
///   or `\u{..}`;
/// - the format characters (category Cf: the zero-width space and joiners,
///   the bidirectional marks, the byte order mark, the soft hyphen), the line
///   and paragraph separators (U+2028, U+2029), the Hangul fillers (U+115F,
///   U+1160, U+3164, U+FFA0) and the combining grapheme joiner (U+034F), as
///   `\u{..}`. These draw nothing, so a refusal that names one would
///   otherwise look like it quoted a name identical to the one beside it;
/// - a combining (grapheme-extending) mark that begins the name, as
///   `\u{..}`, because written there it would draw on the opening quote.
///   The test is Rust's own, so a character it cannot print is escaped there
///   too, unless it is a space or a private-use character.
///
/// Everything else passes through unchanged: combining marks after a
/// character, composed or decomposed letters, emoji and their variation
/// selectors, and every other character. Other invisible characters, such as
/// the space characters, are not escaped. The text is wording for a message,
/// not a format to parse back.
#[must_use]
pub fn quoted(name: &str) -> String {
    let mut out = String::with_capacity(name.len() + 2);
    out.push('"');
    escape_into(&mut out, name);
    out.push('"');
    out
}

/// Text from a file as a finding's `found` or `used` gives it (#2408): what
/// [`quoted`] writes between its quotes, so a control or invisible character
/// shows as it does there, and an empty text as `an empty string`.
///
/// For format crates building a [`Finding`]; not advertised API.
#[doc(hidden)]
#[must_use]
pub fn bare_text(text: &str) -> String {
    if text.is_empty() {
        return "an empty string".to_string();
    }
    let mut out = String::with_capacity(text.len());
    escape_into(&mut out, text);
    out
}

/// A container's rendering of a value that is no text, such as NetCDF's
/// `"a", "b"` for several strings or a Zarr attribute's JSON, as a
/// finding's `found` or a message gives it (#2783): [`bare_text`], but for
/// `"` and `\`, which are the rendering's own and are kept as written.
///
/// For format crates building a [`Finding`]; not advertised API.
#[doc(hidden)]
#[must_use]
pub fn bare_rendering(rendering: &str) -> String {
    if rendering.is_empty() {
        return "an empty string".to_string();
    }
    let mut out = String::with_capacity(rendering.len());
    escape(&mut out, rendering, false);
    out
}

/// [`quoted`]'s escaping of `name`, without the quotes, onto `out`.
fn escape_into(out: &mut String, name: &str) {
    escape(out, name, true);
}

/// [`escape_into`], escaping `"` and `\` only when `quotes` is set.
fn escape(out: &mut String, name: &str, quotes: bool) {
    use std::fmt::Write as _;
    for (at, c) in name.chars().enumerate() {
        match c {
            // `escape_debug` escapes the grapheme-extending (combining) marks,
            // and also the characters it cannot print. Of those, a space or
            // a private-use character is kept as typed; what is left at the
            // start is a mark that would attach to the opening quote.
            c if at == 0
                && c.escape_debug().to_string().starts_with("\\u{")
                && !c.is_whitespace()
                && !is_private_use(c) =>
            {
                let _ = write!(out, "\\u{{{:x}}}", u32::from(c));
            }
            '"' if quotes => out.push_str("\\\""),
            '\\' if quotes => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\0' => out.push_str("\\0"),
            c if c.is_control() || is_invisible_format(c) => {
                let _ = write!(out, "\\u{{{:x}}}", u32::from(c));
            }
            c => out.push(c),
        }
    }
}

/// A private-use character: the writer's own, drawn as the font draws it.
fn is_private_use(c: char) -> bool {
    matches!(u32::from(c), 0xE000..=0xF8FF | 0xF_0000..=0xF_FFFD | 0x10_0000..=0x10_FFFD)
}

/// A character that draws nothing and is not a control character: Unicode
/// category Cf, plus the line and paragraph separators (Zl, Zp). The standard
/// library has no test for the category, and a table crate would add a
/// dependency to every format reader, so the ranges are listed here (Unicode
/// 16; the category is stable and new members are rare).
fn is_invisible_format(c: char) -> bool {
    matches!(
        u32::from(c),
        0x00AD
            | 0x034F
            | 0x115F..=0x1160
            | 0x3164
            | 0xFFA0
            | 0x0600..=0x0605
            | 0x061C
            | 0x06DD
            | 0x070F
            | 0x0890..=0x0891
            | 0x08E2
            | 0x180E
            | 0x200B..=0x200F
            | 0x2028..=0x202E
            | 0x2060..=0x2064
            | 0x2066..=0x206F
            | 0xFEFF
            | 0xFFF9..=0xFFFB
            | 0x110BD
            | 0x110CD
            | 0x13430..=0x1343F
            | 0x1BCA0..=0x1BCA3
            | 0x1D173..=0x1D17A
            | 0xE0001
            | 0xE0020..=0xE007F
    )
}

/// A rule of a file format that a reader checks, with the documents it comes
/// from (ADR-0022).
///
/// A reader declares each rule once, as a `static`, beside the code that
/// checks it, and a finding that code reports names it. That is what keeps a
/// validator's findings and the decoder's behavior one thing: the rule a
/// finding cites is the rule the decoder enforced, not a second copy of it.
///
/// `#[non_exhaustive]`, so build one with [`Rule::new`].
#[derive(Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct Rule {
    id: &'static str,
    title: &'static str,
    references: &'static [Reference],
}

impl Rule {
    /// A rule called `id`, stated as `title`, citing `references`.
    ///
    /// `id` is the rule's stable name: lowercase, dot-separated, starting
    /// with the format (`tiff.ifd.chain`). Once published, an id keeps its
    /// meaning; a rule that splits gets new ids. `title` is the rule in one
    /// sentence, as a host shows it beside a finding.
    #[must_use]
    pub const fn new(
        id: &'static str,
        title: &'static str,
        references: &'static [Reference],
    ) -> Self {
        Self {
            id,
            title,
            references,
        }
    }

    /// The rule's stable name.
    #[must_use]
    pub const fn id(&self) -> &'static str {
        self.id
    }

    /// The rule in one sentence.
    #[must_use]
    pub const fn title(&self) -> &'static str {
        self.title
    }

    /// Where the rule is written down: a specification's section or table,
    /// or for a rule a reference tool sets, that tool's documentation.
    #[must_use]
    pub const fn references(&self) -> &'static [Reference] {
        self.references
    }
}

/// One document a [`Rule`] cites: which part, which edition, and a link to it.
///
/// `#[non_exhaustive]`, so build one with [`Reference::new`].
#[derive(Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct Reference {
    label: &'static str,
    edition: &'static str,
    url: &'static str,
}

impl Reference {
    /// The part of a document called `label`, in `edition`, found at `url`.
    ///
    /// `label` names the document and its section or table ("TIFF 6.0
    /// Section 2, Image File Directory"), so the citation still reads when a
    /// link can only reach the document. `edition` is the version cited, and
    /// `url` opens that edition, as deep into it as the source allows.
    #[must_use]
    pub const fn new(label: &'static str, edition: &'static str, url: &'static str) -> Self {
        Self {
            label,
            edition,
            url,
        }
    }

    /// The document and the section or table.
    #[must_use]
    pub const fn label(&self) -> &'static str {
        self.label
    }

    /// The edition or version cited.
    #[must_use]
    pub const fn edition(&self) -> &'static str {
        self.edition
    }

    /// A link to that edition's section or table.
    #[must_use]
    pub const fn url(&self) -> &'static str {
        self.url
    }
}

/// What a reader did about input that breaks a [`Rule`] (ADR-0022).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
#[non_exhaustive]
pub enum ReaderAction {
    /// Refused it, with an error.
    Refused,
    /// Read it with a value it worked out in place of the one the file has.
    Repaired,
    /// Read past it: a value, a tag or the rest of a chain left out.
    Ignored,
    /// Read it as written.
    ReadAsWritten,
}

impl ReaderAction {
    /// Every action, in declaration order.
    pub const ALL: &'static [Self] = &[
        Self::Refused,
        Self::Repaired,
        Self::Ignored,
        Self::ReadAsWritten,
    ];

    /// How bad a finding is when the reader did this: `fatal` for a refusal,
    /// `repaired` for a repair or something left out, `suspicious` for input
    /// read as written.
    #[must_use]
    pub const fn severity(self) -> Severity {
        match self {
            Self::Refused => Severity::Fatal,
            Self::Repaired | Self::Ignored => Severity::Repaired,
            Self::ReadAsWritten => Severity::Suspicious,
        }
    }

    /// The action's name, as it is serialized.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Refused => "refused",
            Self::Repaired => "repaired",
            Self::Ignored => "ignored",
            Self::ReadAsWritten => "read_as_written",
        }
    }
}

/// How bad a [`Finding`] is: what its [`ReaderAction`] implies.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
#[non_exhaustive]
pub enum Severity {
    /// The reader refused what the finding is about: the file, a message, an
    /// array. Nothing of it was read.
    Fatal,
    /// The input was wrong and the reader read it anyway, by changing or
    /// leaving out part of it. What was read is not exactly what the file
    /// says.
    Repaired,
    /// The input breaks a rule but was read as written.
    Suspicious,
}

impl Severity {
    /// Every severity, in declaration order.
    pub const ALL: &'static [Self] = &[Self::Fatal, Self::Repaired, Self::Suspicious];

    /// The severity's name, as it is serialized.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Fatal => "fatal",
            Self::Repaired => "repaired",
            Self::Suspicious => "suspicious",
        }
    }
}

/// The most findings of one rule a reader lists for one file (ADR-0022): the
/// current cap, which may change in any release. A rule's refusals are
/// capped apart from its other findings, each at this many, so a refusal is
/// never lost behind the repairs of its rule. The last one listed says how
/// many more there were ([`Finding::unlisted`]), so a crafted file of many
/// faults costs a bounded number of records, and nothing is dropped without
/// being counted.
pub const FINDINGS_PER_RULE: usize = 100;

/// Something a reader found wrong in a file: the [`Rule`] it broke, where,
/// and what the reader did about it (ADR-0022).
///
/// A reader builds one where its check runs, so the rule is the one the check
/// enforces. `fieldglass`'s `Finding` is its wire form.
///
/// `#[non_exhaustive]`, so build one with [`Finding::new`] and the `with_`
/// setters.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Finding {
    rule: &'static Rule,
    action: ReaderAction,
    location: FieldglassErrorLocation,
    byte_length: Option<u64>,
    object: Option<String>,
    found: Option<String>,
    expected: Option<String>,
    used: Option<String>,
    unlisted: u64,
    message: String,
}

impl Finding {
    /// A finding of `rule` at `location`, where the reader did `action`,
    /// described by `message`.
    #[must_use]
    pub fn new(
        rule: &'static Rule,
        action: ReaderAction,
        location: FieldglassErrorLocation,
        message: impl Into<String>,
    ) -> Self {
        Self {
            rule,
            action,
            location,
            byte_length: None,
            object: None,
            found: None,
            expected: None,
            used: None,
            unlisted: 0,
            message: message.into(),
        }
    }

    /// This finding, covering `length` bytes from its location's offset.
    #[must_use]
    pub fn with_byte_length(mut self, length: u64) -> Self {
        self.byte_length = Some(length);
        self
    }

    /// This finding, about `object` within its location: a tag, a key, a
    /// path.
    #[must_use]
    pub fn with_object(mut self, object: impl Into<String>) -> Self {
        self.object = Some(object.into());
        self
    }

    /// This finding, with the value the file has, bare: a string without
    /// its quotes, with a control or invisible character escaped as
    /// [`quoted`] escapes it, a number in digits and its unit when it has
    /// one. A short
    /// phrase for what is there (`a list`, `missing`) only where no one
    /// value is (#2408).
    #[must_use]
    pub fn with_found(mut self, found: impl Into<String>) -> Self {
        self.found = Some(found.into());
        self
    }

    /// This finding, with what the rule allows, bare as
    /// [`with_found`](Self::with_found) says: the one value, or a short
    /// phrase when the rule allows more than one (`array or group`).
    #[must_use]
    pub fn with_expected(mut self, expected: impl Into<String>) -> Self {
        self.expected = Some(expected.into());
        self
    }

    /// This finding, with what the reader read in place of the file's value,
    /// bare as [`with_found`](Self::with_found) says.
    #[must_use]
    pub fn with_used(mut self, used: impl Into<String>) -> Self {
        self.used = Some(used.into());
        self
    }

    /// This finding, counting `n` more findings of its rule that were found
    /// and not listed. For the last finding a reader lists of a rule, when
    /// it found more than it kept.
    #[must_use]
    pub fn with_unlisted(mut self, n: u64) -> Self {
        self.unlisted = n;
        self
    }

    /// The rule the file broke.
    #[must_use]
    pub fn rule(&self) -> &'static Rule {
        self.rule
    }

    /// What the reader did.
    #[must_use]
    pub fn action(&self) -> ReaderAction {
        self.action
    }

    /// How bad it is: [`ReaderAction::severity`] of [`action`](Self::action).
    #[must_use]
    pub fn severity(&self) -> Severity {
        self.action.severity()
    }

    /// Where it is.
    #[must_use]
    pub fn location(&self) -> &FieldglassErrorLocation {
        &self.location
    }

    /// How many bytes from the location's offset it covers, when known.
    #[must_use]
    pub fn byte_length(&self) -> Option<u64> {
        self.byte_length
    }

    /// What within the location it is about, when the location does not say.
    #[must_use]
    pub fn object(&self) -> Option<&str> {
        self.object.as_deref()
    }

    /// The value the file has, when there is one to show.
    #[must_use]
    pub fn found(&self) -> Option<&str> {
        self.found.as_deref()
    }

    /// What the rule allows, when there is one value to show.
    #[must_use]
    pub fn expected(&self) -> Option<&str> {
        self.expected.as_deref()
    }

    /// What the reader read in place of the file's value, when it repaired
    /// and knows.
    #[must_use]
    pub fn used(&self) -> Option<&str> {
        self.used.as_deref()
    }

    /// How many more findings of this rule the reader found and did not
    /// list, past [`FINDINGS_PER_RULE`]. [`listed`] puts it on the last one it
    /// keeps of a rule. A reader that counts what it did apart puts it on the
    /// last of the rule for which it did the same, when one is listed.
    #[must_use]
    pub fn unlisted(&self) -> u64 {
        self.unlisted
    }

    /// What was wrong, in words.
    #[must_use]
    pub fn message(&self) -> &str {
        &self.message
    }
}

/// The findings a reader lists for `items`, in their order: at most
/// [`FINDINGS_PER_RULE`] of each rule's refusals and as many of its other
/// findings, the last of each counting the rest in [`Finding::unlisted`].
///
/// `kind_of` names each item's rule and what the reader did about it, and
/// `build` makes the finding of an item that is listed, so an item past the
/// cap is counted and never built.
pub fn listed<T>(
    items: &[T],
    kind_of: impl Fn(&T) -> (&'static Rule, ReaderAction),
    build: impl Fn(&T) -> Finding,
) -> Vec<Finding> {
    use std::collections::HashMap;
    // By the rule's address, one static being one rule, and whether a
    // refusal, which is capped apart.
    let key_of = |item: &T| {
        let (rule, action) = kind_of(item);
        (std::ptr::from_ref(rule), action == ReaderAction::Refused)
    };
    let mut total: HashMap<(*const Rule, bool), u64> = HashMap::new();
    for item in items {
        *total.entry(key_of(item)).or_default() += 1;
    }
    let mut kept: HashMap<(*const Rule, bool), usize> = HashMap::new();
    let mut out = Vec::new();
    for item in items {
        let key = key_of(item);
        let n = kept.entry(key).or_default();
        if *n == FINDINGS_PER_RULE {
            continue;
        }
        *n += 1;
        let mut finding = build(item);
        if *n == FINDINGS_PER_RULE {
            finding.unlisted = total[&key] - FINDINGS_PER_RULE as u64;
        }
        out.push(finding);
    }
    out
}

/// `findings` with at most [`FINDINGS_PER_RULE`] of each rule's refusals and
/// as many of its other findings, in their order. Each one dropped is
/// counted, with the findings it already counted in its own
/// [`Finding::unlisted`], in the `unlisted` of the last one kept of its rule
/// and kind. A list already within the cap comes back as it was.
#[must_use]
pub fn capped(findings: Vec<Finding>) -> Vec<Finding> {
    use std::collections::HashMap;
    // By the rule's address, one static being one rule, and whether a
    // refusal. The value is how many are kept and the index in `out` of the
    // last kept.
    let mut kept: HashMap<(*const Rule, bool), (usize, usize)> = HashMap::new();
    let mut out: Vec<Finding> = Vec::new();
    for finding in findings {
        let key = (
            std::ptr::from_ref(finding.rule),
            finding.action == ReaderAction::Refused,
        );
        match kept.get_mut(&key) {
            Some((n, last)) if *n == FINDINGS_PER_RULE => {
                out[*last].unlisted += 1 + finding.unlisted;
            }
            Some((n, last)) => {
                *n += 1;
                *last = out.len();
                out.push(finding);
            }
            None => {
                kept.insert(key, (1, out.len()));
                out.push(finding);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_shape_reads_in_words() {
        assert_eq!(super::shape_words(&[3usize, 4]), "3 × 4");
        assert_eq!(super::shape_words(&[7u64]), "7");
        assert_eq!(super::shape_words::<usize>(&[]), "scalar");
    }

    #[test]
    fn counted_is_singular_at_one_only() {
        assert_eq!(super::counted(0usize, "byte"), "0 bytes");
        assert_eq!(super::counted(1u64, "octet"), "1 octet");
        assert_eq!(
            super::counted(2u32, "compressed byte"),
            "2 compressed bytes"
        );
    }

    use super::*;

    /// A grid past the one-field cap is a limit of this reader, not damage,
    /// and its text says the file may be either (#2556).
    #[test]
    fn a_grid_past_the_point_cap_may_be_fine() {
        let e = FieldglassError::too_many_points("the grid 10000×10000", 100_000_000);
        assert!(matches!(e, FieldglassError::UnsupportedSection(_)), "{e:?}");
        assert_eq!(
            e.to_string(),
            "unsupported: the grid 10000×10000 has 100000000 points, more than the \
             67108864 this reader decodes in one field. The file may be fine, or it may \
             be damaged."
        );
    }

    /// A caller's refused request says so, not that the file is damaged
    /// (#2667).
    #[test]
    fn an_invalid_request_reads_as_the_callers() {
        let e = FieldglassError::invalid_request("a grid of 9 points");
        assert!(
            matches!(&e, FieldglassError::InvalidRequest { detail } if detail == "a grid of 9 points"),
            "{e:?}"
        );
        assert_eq!(e.to_string(), "invalid request: a grid of 9 points");
    }

    /// An unknown array name is the caller's, and says the name (#2697).
    #[test]
    fn an_unknown_array_name_reads_as_the_callers() {
        let e = FieldglassError::no_such_array("t\"2m");
        assert!(
            matches!(&e, FieldglassError::NoSuchArray { name } if name == "t\"2m"),
            "{e:?}"
        );
        assert_eq!(e.to_string(), r#"no array is called "t\"2m""#);
    }

    /// The four failures of a source are passed on, located or not; every
    /// error about the bytes is the answer's "cannot tell" (#2512).
    #[test]
    fn only_a_failure_of_the_source_is_passed_on() {
        let place = FieldglassErrorLocation::message(0);
        let failed = || {
            [
                FieldglassError::Io(std::io::Error::other("down")),
                FieldglassError::ShortRead {
                    at: 0,
                    got: 1,
                    wanted: 2,
                },
                FieldglassError::not_fetched(vec!["k".into()]),
                FieldglassError::Canceled,
            ]
        };
        let located = failed().map(|e| e.at(place.clone()));
        for e in failed().into_iter().chain(located) {
            let text = e.to_string();
            assert!(e.is_source_failure(), "{text}");
            let passed = unless_source_failed::<()>(Err(e)).expect_err("passed on");
            assert_eq!(passed.to_string(), text);
        }
        // Every other variant of the enum, bare and located.
        let about_the_bytes = || {
            [
                FieldglassError::Parse("bad".into()),
                FieldglassError::invalid_magic("GRIB", b"GRIX"),
                FieldglassError::UnsupportedSection("no".into()),
                FieldglassError::WrongLayout("not this layout".into()),
                FieldglassError::out_of_range(3, 2),
                FieldglassError::Array(crate::array::ArrayError::RankMismatch {
                    shape: 2,
                    chunks: 3,
                }),
                FieldglassError::invalid_request("too big"),
                FieldglassError::no_such_array("t2m"),
            ]
        };
        let about_the_bytes = about_the_bytes()
            .into_iter()
            .chain(about_the_bytes().map(|e| e.at(place.clone())));
        for e in about_the_bytes {
            assert!(!e.is_source_failure(), "{e}");
            assert!(
                unless_source_failed::<()>(Err(e))
                    .expect("an answer")
                    .is_none()
            );
        }
        assert_eq!(unless_source_failed(Ok(7)).expect("a value"), Some(7));
    }

    static OUTER: Rule = Rule::new("test.outer", "The outer rule", &[]);
    static INNER: Rule = Rule::new("test.inner", "The inner rule", &[]);

    /// A finding's message is the reader's words: no place, and not the
    /// lead its kind puts first; the error's own text keeps both (#2408).
    #[test]
    fn a_findings_message_is_the_readers_words_alone() {
        let place = FieldglassErrorLocation::message(0).at_offset(8);
        let parse = FieldglassError::Parse("bad".into())
            .at(place.clone())
            .citing(&OUTER);
        assert_eq!(parse.finding_message(), "bad");
        assert_eq!(parse.to_string(), "parse error: bad (at message 0, byte 8)");
        let unsupported = FieldglassError::UnsupportedSection("no".into()).at(place.clone());
        assert_eq!(unsupported.finding_message(), "no");
        assert_eq!(
            unsupported.to_string(),
            "unsupported: no (at message 0, byte 8)"
        );
        let magic = FieldglassError::invalid_magic("GRIB", b"GRIM").at(place);
        assert_eq!(
            magic.finding_message(),
            "invalid magic bytes: expected GRIB, found GRIM"
        );
    }

    #[test]
    fn an_error_carries_the_rule_its_check_names() {
        let bare = FieldglassError::Parse("bad".into());
        assert!(bare.rule().is_none());
        let ruled = FieldglassError::Parse("bad".into()).citing(&INNER);
        assert_eq!(ruled.rule().map(Rule::id), Some("test.inner"));
        // A rule alone is no place: the text is the error's and no location
        // is reported.
        assert_eq!(ruled.to_string(), "parse error: bad");
        assert!(ruled.location().is_none());
        // The innermost check's rule stays, through a location and a broader
        // rule added by a caller.
        let outer = ruled
            .at(FieldglassErrorLocation::section(3, 37))
            .citing(&OUTER)
            .at(FieldglassErrorLocation::message(2));
        assert_eq!(outer.rule().map(Rule::id), Some("test.inner"));
        assert_eq!(
            outer.to_string(),
            "parse error: bad (at message 2, section 3, byte 37)"
        );
        // A located error takes a rule without losing its place.
        let placed = FieldglassError::Parse("bad".into())
            .at(FieldglassErrorLocation::message(0))
            .citing(&OUTER);
        assert_eq!(placed.rule().map(Rule::id), Some("test.outer"));
        assert_eq!(placed.location().and_then(|l| l.message_index), Some(0));
    }

    /// clippy's `result_large_err` fails a `Result` whose error passes 128
    /// bytes (ADR-0022 decision 1); the rule on `Located` must fit.
    #[test]
    fn the_error_stays_within_clippys_large_error_limit() {
        assert!(std::mem::size_of::<FieldglassError>() <= 128);
    }

    #[test]
    fn quoted_writes_a_decomposed_name_as_typed() {
        // `e` then U+0301, as HFS+ stores it: `{:?}` writes `\u{301}`.
        assert_eq!(quoted("tempe\u{301}rature"), "\"tempe\u{301}rature\"");
        assert_eq!(quoted("temp\u{e9}rature"), "\"temp\u{e9}rature\"");
        assert_eq!(
            quoted("\u{6e29}\u{5ea6} \u{1f321}"),
            "\"\u{6e29}\u{5ea6} \u{1f321}\""
        );
    }

    #[test]
    fn quoted_escapes_what_breaks_or_hides_in_the_quotes() {
        assert_eq!(quoted(r#"a"b\c"#), r#""a\"b\\c""#);
        assert_eq!(quoted("a\nb\t\r\0"), r#""a\nb\t\r\0""#);
        assert_eq!(quoted("\u{1b}\u{7f}\u{85}"), r#""\u{1b}\u{7f}\u{85}""#);
        // The invisible format characters are made visible: zero-width
        // space, joiner, byte order mark, right-to-left override, soft
        // hyphen and line separator.
        assert_eq!(quoted("a\u{200b}b"), r#""a\u{200b}b""#);
        assert_eq!(
            quoted("\u{200d}\u{feff}\u{202e}\u{ad}\u{2028}"),
            r#""\u{200d}\u{feff}\u{202e}\u{ad}\u{2028}""#
        );
        assert_eq!(quoted(""), "\"\"");
        // The fillers and the combining grapheme joiner draw nothing either.
        assert_eq!(
            quoted("a\u{115f}\u{1160}\u{3164}\u{ffa0}\u{34f}b"),
            r#""a\u{115f}\u{1160}\u{3164}\u{ffa0}\u{34f}b""#
        );
        // An emoji keeps its variation selector.
        assert_eq!(quoted("\u{2764}\u{fe0f}"), "\"\u{2764}\u{fe0f}\"");
    }

    #[test]
    fn bare_text_is_what_quoted_writes_between_its_quotes() {
        for text in [
            "table",
            "a\nb",
            "a\u{200b}b",
            "t\\0",
            "say \"hi\"",
            "\u{301}e",
            "\0\x07",
        ] {
            let q = quoted(text);
            assert_eq!(bare_text(text), q[1..q.len() - 1], "{text:?}");
        }
        assert_eq!(bare_text("-9999\x07"), "-9999\\u{7}");
        assert_eq!(bare_text(""), "an empty string");
    }

    #[test]
    fn quoted_escapes_a_combining_mark_only_at_the_start() {
        assert_eq!(quoted("\u{301}x"), r#""\u{301}x""#);
        assert_eq!(quoted("x\u{301}"), "\"x\u{301}\"");
        assert_eq!(quoted("\u{20d0}"), r#""\u{20d0}""#);
        // A space or a private-use character at the start is not a mark.
        assert_eq!(quoted("\u{a0}x"), "\"\u{a0}x\"");
        assert_eq!(quoted("\u{e000}x"), "\"\u{e000}x\"");
    }

    #[test]
    fn printable_bytes_escapes_the_unprintable_and_keeps_the_rest() {
        assert_eq!(printable_bytes(b"GRIB"), "GRIB");
        assert_eq!(printable_bytes(&[0x00, 0x1f, 0x7f]), "\\x00\\x1f\\x7f");
        // A space is kept: it is what separates fields in the formats that
        // have text headers, so escaping it would make the output harder to
        // read rather than safer.
        assert_eq!(printable_bytes(b"a b"), "a b");
    }

    #[test]
    fn invalid_magic_keeps_only_the_leading_bytes() {
        // The buffer is attacker-sized; the message must not be.
        let err = FieldglassError::invalid_magic("GRIB", &[b'X'; 4096]);
        let FieldglassError::InvalidMagic { expected, found } = &err else {
            panic!("expected InvalidMagic, got {err:?}");
        };
        assert_eq!(*expected, "GRIB");
        assert_eq!(found, "XXXXXXXX", "eight bytes kept, not four thousand");
    }

    #[test]
    fn invalid_magic_takes_a_buffer_shorter_than_the_window() {
        // The slice is `..min(len, KEPT)`, so a two-byte buffer must not panic.
        let err = FieldglassError::invalid_magic("CDF", b"\x89H");
        assert_eq!(
            err.to_string(),
            "invalid magic bytes: expected CDF, found \\x89H"
        );
    }

    #[test]
    fn a_location_merges_rather_than_nesting() {
        let err = FieldglassError::Parse("bad bitmap".into())
            .at(FieldglassErrorLocation::section(6, 120))
            .at(FieldglassErrorLocation::message(3).at_offset(100));
        let FieldglassError::Located {
            location, error, ..
        } = &err
        else {
            panic!("expected Located, got {err:?}");
        };
        // The section's offset wins over the message's; the message index is
        // filled in from outside.
        assert_eq!(location.byte_offset, Some(120));
        assert_eq!(location.section, Some(6));
        assert_eq!(location.message_index, Some(3));
        assert!(
            matches!(**error, FieldglassError::Parse(_)),
            "one layer only"
        );
        assert!(matches!(err.kind(), FieldglassError::Parse(_)));
        assert_eq!(
            err.to_string(),
            "parse error: bad bitmap (at message 3, section 6, byte 120)"
        );
        assert!(
            std::error::Error::source(&err).is_none(),
            "the failure is in the text, so it is not the source as well"
        );
    }

    /// Every reader returns this variant, and only GRIB and BUFR have
    /// sections, so its text names none (#2057): a NetCDF, Zarr or TIFF
    /// refusal read `unsupported section: …`.
    #[test]
    fn an_unsupported_refusal_names_no_section() {
        let err = FieldglassError::UnsupportedSection("Zarr dtype \"<f2\"".into());
        assert_eq!(err.to_string(), "unsupported: Zarr dtype \"<f2\"");
    }

    #[test]
    fn an_empty_location_changes_nothing() {
        let err = FieldglassError::Parse("x".into()).at(FieldglassErrorLocation::default());
        assert!(matches!(err, FieldglassError::Parse(_)));
        assert!(err.location().is_none());
    }

    #[test]
    fn not_fetched_names_a_few_keys_and_keeps_them_all() {
        let keys: Vec<String> = (0..6).map(|i| format!("t/0.{i}")).collect();
        let err = FieldglassError::NotFetched { keys: keys.clone() };
        assert_eq!(
            err.to_string(),
            "6 keys are not fetched: \"t/0.0\", \"t/0.1\", \"t/0.2\", \"t/0.3\", and 2 more"
        );
        let one = FieldglassError::NotFetched {
            keys: vec!["t/.zattrs".into()],
        };
        assert_eq!(one.to_string(), "1 key is not fetched: \"t/.zattrs\"");
    }

    #[test]
    fn out_of_range_states_the_index_and_the_bound() {
        let err = FieldglassError::out_of_range(7, 3);
        assert_eq!(err.to_string(), "index 7 is outside the 3 available");
    }

    static ONE: Rule = Rule::new("test.one", "one", &[]);
    static TWO: Rule = Rule::new("test.two", "two", &[]);

    /// `ALL` lists every variant: the match is exhaustive here, so a new one
    /// fails to compile until it is added.
    #[test]
    fn every_action_and_severity_is_listed_once() {
        let action = |a: ReaderAction| match a {
            ReaderAction::Refused
            | ReaderAction::Repaired
            | ReaderAction::Ignored
            | ReaderAction::ReadAsWritten => a.name(),
        };
        let names: Vec<&str> = ReaderAction::ALL.iter().map(|&a| action(a)).collect();
        assert_eq!(names, ["refused", "repaired", "ignored", "read_as_written"]);
        let severity = |s: Severity| match s {
            Severity::Fatal | Severity::Repaired | Severity::Suspicious => s.name(),
        };
        let names: Vec<&str> = Severity::ALL.iter().map(|&s| severity(s)).collect();
        assert_eq!(names, ["fatal", "repaired", "suspicious"]);
    }

    /// At most `FINDINGS_PER_RULE` of a rule are built, the last counting the
    /// rest; another rule's are kept in order beside them; a rule under the
    /// cap counts nothing.
    #[test]
    fn listed_keeps_a_hundred_of_a_rule_and_counts_the_rest() {
        let items: Vec<(bool, usize)> = (0..250).map(|i| (i % 50 != 0, i)).collect();
        let built = std::cell::Cell::new(0);
        let rule = |one: bool| -> &'static Rule { if one { &ONE } else { &TWO } };
        let out = listed(
            &items,
            |&(one, _)| (rule(one), ReaderAction::Ignored),
            |&(one, i)| {
                built.set(built.get() + 1);
                Finding::new(
                    rule(one),
                    ReaderAction::Ignored,
                    FieldglassErrorLocation::default(),
                    i.to_string(),
                )
            },
        );
        let ones: Vec<&Finding> = out.iter().filter(|f| f.rule().id() == "test.one").collect();
        let twos: Vec<&Finding> = out.iter().filter(|f| f.rule().id() == "test.two").collect();
        assert_eq!(ones.len(), FINDINGS_PER_RULE);
        assert_eq!(twos.len(), 5);
        assert_eq!(built.get(), FINDINGS_PER_RULE + 5);
        assert_eq!(
            ones.last().unwrap().unlisted(),
            245 - FINDINGS_PER_RULE as u64
        );
        assert!(
            ones[..FINDINGS_PER_RULE - 1]
                .iter()
                .all(|f| f.unlisted() == 0)
        );
        assert!(twos.iter().all(|f| f.unlisted() == 0));
        assert_eq!(out[0].message(), "0");
        assert_eq!(out[1].message(), "1");
    }

    /// A rule with exactly `FINDINGS_PER_RULE` findings lists them all and
    /// counts none unlisted.
    #[test]
    fn listed_at_the_cap_counts_nothing_unlisted() {
        let items = vec![(); FINDINGS_PER_RULE];
        let out = listed(
            &items,
            |()| (&ONE, ReaderAction::Ignored),
            |()| {
                Finding::new(
                    &ONE,
                    ReaderAction::Ignored,
                    FieldglassErrorLocation::default(),
                    "x",
                )
            },
        );
        assert_eq!(out.len(), FINDINGS_PER_RULE);
        assert!(out.iter().all(|f| f.unlisted() == 0));
    }

    /// `capped` keeps the first `FINDINGS_PER_RULE` of a rule and adds each
    /// one dropped, with what it already counted, to the last one kept.
    #[test]
    fn capped_counts_what_it_drops_on_the_last_kept() {
        let one = |unlisted: u64| {
            Finding::new(
                &ONE,
                ReaderAction::Ignored,
                FieldglassErrorLocation::default(),
                "x",
            )
            .with_unlisted(unlisted)
        };
        let two = Finding::new(
            &TWO,
            ReaderAction::Repaired,
            FieldglassErrorLocation::default(),
            "y",
        );
        let mut items: Vec<Finding> = (0..FINDINGS_PER_RULE).map(|_| one(0)).collect();
        items.insert(3, two.clone());
        items.push(one(0));
        items.push(one(5));
        let out = capped(items);
        assert_eq!(out.len(), FINDINGS_PER_RULE + 1);
        assert_eq!(out[3], two);
        assert_eq!(out.last().unwrap().unlisted(), 1 + 1 + 5);
        // Within the cap, nothing changes.
        let small = vec![one(0), two.clone(), one(7)];
        assert_eq!(capped(small.clone()), small);
    }

    /// `listed` caps a rule's refusals apart from its other findings: a
    /// refusal after more repairs of its rule than the cap is listed, and the
    /// repairs past the cap are counted on the last repair listed.
    #[test]
    fn listed_keeps_a_refusal_after_a_full_cap_of_its_rule() {
        let extra = 4;
        let mut items: Vec<ReaderAction> = vec![ReaderAction::Repaired; FINDINGS_PER_RULE + extra];
        items.push(ReaderAction::Refused);
        let out = listed(
            &items,
            |&action| (&ONE, action),
            |&action| Finding::new(&ONE, action, FieldglassErrorLocation::default(), "x"),
        );
        assert_eq!(out.len(), FINDINGS_PER_RULE + 1);
        assert_eq!(out[FINDINGS_PER_RULE - 1].action(), ReaderAction::Repaired);
        assert_eq!(out[FINDINGS_PER_RULE - 1].unlisted(), extra as u64);
        let last = out.last().unwrap();
        assert_eq!(last.action(), ReaderAction::Refused);
        assert_eq!(last.unlisted(), 0);
    }

    /// A refusal after a full cap of its rule's other findings is kept: the
    /// two kinds are capped apart.
    #[test]
    fn capped_keeps_a_refusal_after_a_full_cap_of_its_rule() {
        let of = |action| Finding::new(&ONE, action, FieldglassErrorLocation::default(), "x");
        let mut items: Vec<Finding> = (0..FINDINGS_PER_RULE + 2)
            .map(|_| of(ReaderAction::Repaired))
            .collect();
        items.push(of(ReaderAction::Refused));
        let out = capped(items);
        assert_eq!(out.len(), FINDINGS_PER_RULE + 1);
        assert_eq!(out[FINDINGS_PER_RULE - 1].unlisted(), 2);
        let last = out.last().unwrap();
        assert_eq!(last.action(), ReaderAction::Refused);
        assert_eq!(last.unlisted(), 0);
    }
}

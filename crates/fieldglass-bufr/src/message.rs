//! What sections 0 to 3 of a message say: [`Message`] and the parts of it.

use std::ops::RangeInclusive;
use std::sync::Arc;

use fieldglass_core::{ByteRange, FieldglassError, FieldglassErrorLocation};

use crate::Descriptor;
use crate::tables::{self, FileTables};

/// One message the scan found, as sections 0 to 3 describe it.
///
/// Every `BUFR` the scan finds is listed, a message that can't be read
/// included, so nothing in a file is dropped without a word. Such a message
/// carries its [`refusal`](Self::refusal), and what of sections 0 to 3 could
/// be read.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Message {
    pub(crate) index: usize,
    pub(crate) offset: u64,
    pub(crate) length: Option<u64>,
    pub(crate) edition: Option<u8>,
    pub(crate) identification: Option<Identification>,
    pub(crate) description: Option<DataDescription>,
    /// Section 2, the local section, when the message has one.
    pub(crate) local_section: Option<ByteRange>,
    /// Section 4, the data, header included.
    pub(crate) data_section: Option<ByteRange>,
    pub(crate) refusal: Option<Refusal>,
    /// The tables the file's tables messages before this one define, when
    /// the message reads with them.
    pub(crate) file_tables: Option<Arc<FileTables>>,
}

impl Message {
    /// The message's place in the file, counting from 0.
    pub fn index(&self) -> usize {
        self.index
    }

    /// Where the message's `BUFR` starts, in bytes from the start of the
    /// source.
    pub fn offset(&self) -> u64 {
        self.offset
    }

    /// The total length section 0 states, in bytes. `None` for edition 0 or
    /// 1, whose section 0 doesn't state one, and for a `BUFR` too close to the
    /// end of the source to hold a section 0.
    pub fn length(&self) -> Option<u64> {
        self.length
    }

    /// The edition section 0 states. `None` for a `BUFR` too close to the
    /// end of the source to hold a section 0.
    pub fn edition(&self) -> Option<u8> {
        self.edition
    }

    /// Section 1. `None` when the message is of an edition this reader
    /// doesn't read (it reads 3 and 4), or when sections 0 to 3 don't fit in
    /// the bytes the message has.
    pub fn identification(&self) -> Option<&Identification> {
        self.identification.as_ref()
    }

    /// Section 3. `None` when section 1 is, or when section 3 doesn't fit in
    /// the bytes the message has.
    pub fn description(&self) -> Option<&DataDescription> {
        self.description.as_ref()
    }

    /// Why the message can't be decoded, when sections 0 to 3 or the
    /// expansion of its descriptors already show it. `None` says nothing
    /// found so far stands in the way; reading section 4 may still find a
    /// cause.
    pub fn refusal(&self) -> Option<&Refusal> {
        self.refusal.as_ref()
    }

    /// The DX tables messages whose Table B and Table D entries the
    /// message reads with, first and last index, when it reads with any.
    ///
    /// A DX tables message is one of data category 11 whose section 1
    /// month, day and hour are 0, as NCEP's BUFRLIB recognizes one; any
    /// other message, of category 11 or not, is data. A run of consecutive
    /// DX tables messages defines entries for every later message, whatever
    /// its center, until the next run replaces it, as BUFRLIB applies its
    /// DX tables. A DX tables message of no subsets, or any other message,
    /// ends a run. Entries a file's tables define come before those of the
    /// bundled local and master tables. A DX tables message with subsets
    /// reads with the master tables alone. One that can't be read is
    /// refused, and so is every message that reads with its run, naming it:
    /// the run's tables are incomplete. One of no subsets holds no entries,
    /// and its descriptors are read with the bundled local table too:
    /// refusing it for them leaves the run's tables whole. One refused for
    /// its sections or master table leaves its run incomplete, with subsets
    /// or without.
    pub fn file_tables(&self) -> Option<RangeInclusive<usize>> {
        let (first, last) = self.file_tables.as_ref()?.messages;
        Some(first..=last)
    }

    /// The bytes of section 2, the local section, header included, when
    /// section 1 says the message has one. Its content is the originating
    /// center's own and isn't read.
    pub fn local_section(&self) -> Option<ByteRange> {
        self.local_section
    }

    /// The bytes of section 4, the data, header included, when sections 0
    /// to 3 could be read and section 4 fits in the message.
    pub fn data_section(&self) -> Option<ByteRange> {
        self.data_section
    }

    /// The message's refusal as an error, located at the message. `None`
    /// when it has none.
    pub fn refusal_error(&self) -> Option<FieldglassError> {
        self.refusal.as_ref().map(|r| {
            r.to_error()
                .at(FieldglassErrorLocation::message(self.index).at_offset(self.offset))
        })
    }
}

/// Section 1 of an edition 3 or 4 message: who made it, what it holds, its
/// table versions and its typical time.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Identification {
    pub(crate) master_table: u8,
    pub(crate) centre: u16,
    pub(crate) sub_centre: u16,
    pub(crate) update_sequence: u8,
    pub(crate) has_local_section: bool,
    pub(crate) data_category: u8,
    pub(crate) international_subcategory: Option<u8>,
    pub(crate) local_subcategory: u8,
    pub(crate) master_table_version: u8,
    pub(crate) local_table_version: u8,
    pub(crate) typical_time: TypicalTime,
}

impl Identification {
    /// The BUFR master table number: 0 for meteorology, 10 for oceanography.
    /// The tables this crate holds are master table 0's.
    pub fn master_table(&self) -> u8 {
        self.master_table
    }

    /// The originating center, from Common Code Table C-11 (edition 4) or
    /// C-1 (edition 3, one octet).
    pub fn centre(&self) -> u16 {
        self.centre
    }

    /// The originating sub-center (Common Code Table C-12).
    pub fn sub_centre(&self) -> u16 {
        self.sub_centre
    }

    /// The update sequence number: 0 for an original message, then 1, 2 and
    /// so on for each update.
    pub fn update_sequence(&self) -> u8 {
        self.update_sequence
    }

    /// Whether section 1's flag says the message has a section 2.
    pub fn has_local_section(&self) -> bool {
        self.has_local_section
    }

    /// The data category, from BUFR Table A: 0 surface data on land, 1 at
    /// sea, 2 vertical soundings other than satellite, 7 synoptic features
    /// such as cyclone tracks, 11 BUFR tables.
    pub fn data_category(&self) -> u8 {
        self.data_category
    }

    /// The international data subcategory (Common Code Table C-13). Edition
    /// 4 only: `None` in edition 3, which has no such octet.
    pub fn international_subcategory(&self) -> Option<u8> {
        self.international_subcategory
    }

    /// The data subcategory the originating center defines locally.
    pub fn local_subcategory(&self) -> u8 {
        self.local_subcategory
    }

    /// The master table version the message names.
    pub fn master_table_version(&self) -> u8 {
        self.master_table_version
    }

    /// The master table version the reader decodes the message with, from
    /// [`tables::master_table_version_used`]: the one named when the tables
    /// were built from it, otherwise the next one up, and the latest for one
    /// newer than the latest. A host shows a note when it differs from
    /// [`master_table_version`](Self::master_table_version).
    ///
    /// `None` when the master table isn't 0, since no table here applies.
    pub fn master_table_version_used(&self) -> Option<u8> {
        (self.master_table == 0)
            .then(|| tables::master_table_version_used(self.master_table_version))
    }

    /// The local table version. The WMO asks for 0 when the message uses no
    /// local tables, though NCEP writes 0 with its local descriptors, and
    /// ECMWF has a local table version 0.
    pub fn local_table_version(&self) -> u8 {
        self.local_table_version
    }

    /// The typical date and time of the message's content.
    pub fn typical_time(&self) -> TypicalTime {
        self.typical_time
    }
}

/// Section 1's typical date and time, as the message states it.
///
/// The fields are as written, not checked as a calendar date.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct TypicalTime {
    pub(crate) year: Year,
    pub(crate) month: u8,
    pub(crate) day: u8,
    pub(crate) hour: u8,
    pub(crate) minute: u8,
    pub(crate) second: Option<u8>,
}

impl TypicalTime {
    /// The year, as the edition writes it.
    pub fn year(&self) -> Year {
        self.year
    }

    /// The month, 1 to 12.
    pub fn month(&self) -> u8 {
        self.month
    }

    /// The day of the month.
    pub fn day(&self) -> u8 {
        self.day
    }

    /// The hour, 0 to 23.
    pub fn hour(&self) -> u8 {
        self.hour
    }

    /// The minute.
    pub fn minute(&self) -> u8 {
        self.minute
    }

    /// The second. Edition 4 only: `None` in edition 3, which stops at the
    /// minute.
    pub fn second(&self) -> Option<u8> {
        self.second
    }
}

/// The year of a typical time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Year {
    /// The full year, as edition 4 writes it.
    Full(u16),
    /// The year of the century alone, as edition 3 writes it, which leaves
    /// the century unstated. eccodes reads it as in the 21st century, so 26
    /// as 2026, and an archive from the 1990s then reads as the 2090s.
    OfCentury(u8),
}

/// Section 3 of a message: how many subsets it holds, two flags, and its
/// descriptors as written, before any expansion.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct DataDescription {
    pub(crate) subset_count: u16,
    pub(crate) observed: bool,
    pub(crate) compressed: bool,
    pub(crate) descriptors: Option<Vec<Descriptor>>,
}

impl DataDescription {
    /// How many data subsets, each one report, the message holds. It may be
    /// 0: NCEP writes messages of no subsets that carry only section 1's
    /// time.
    pub fn subset_count(&self) -> u16 {
        self.subset_count
    }

    /// Whether the data are observed (bit 1 of the flags) rather than of
    /// another kind, such as a forecast.
    pub fn observed(&self) -> bool {
        self.observed
    }

    /// Whether the data are compressed (bit 2 of the flags): stored element
    /// by element across subsets rather than subset by subset.
    pub fn compressed(&self) -> bool {
        self.compressed
    }

    /// The descriptors section 3 lists, in order, before Table D expansion.
    ///
    /// `None` when the message is malformed: its stated length doesn't end
    /// in `7777`, or its sections don't add up to that length. The list is
    /// read only from a message whose sections walk cleanly to its end, so
    /// the bytes a damaged message claims aren't read.
    pub fn descriptors(&self) -> Option<&[Descriptor]> {
        self.descriptors.as_deref()
    }
}

/// Why a message can't be decoded.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Refusal {
    pub(crate) kind: RefusalKind,
    pub(crate) descriptor: Option<Descriptor>,
    pub(crate) reason: String,
}

impl Refusal {
    pub(crate) fn unsupported(reason: impl Into<String>) -> Self {
        Self {
            kind: RefusalKind::Unsupported,
            descriptor: None,
            reason: reason.into(),
        }
    }

    pub(crate) fn malformed(reason: impl Into<String>) -> Self {
        Self {
            kind: RefusalKind::Malformed,
            descriptor: None,
            reason: reason.into(),
        }
    }

    pub(crate) fn naming(mut self, descriptor: Descriptor) -> Self {
        self.descriptor = Some(descriptor);
        self
    }

    /// Whether the message is valid and beyond this reader, or malformed.
    pub fn kind(&self) -> RefusalKind {
        self.kind
    }

    /// The descriptor the refusal is about, when there is one.
    pub fn descriptor(&self) -> Option<Descriptor> {
        self.descriptor
    }

    /// The cause, worded for a person. A caller decides on
    /// [`kind`](Self::kind) and [`descriptor`](Self::descriptor), not on
    /// this text.
    pub fn reason(&self) -> &str {
        &self.reason
    }

    /// The refusal as the error a decode of the message fails with:
    /// [`FieldglassError::UnsupportedSection`] for
    /// [`RefusalKind::Unsupported`], [`FieldglassError::Parse`] for
    /// [`RefusalKind::Malformed`].
    pub fn to_error(&self) -> FieldglassError {
        match self.kind {
            RefusalKind::Unsupported => FieldglassError::UnsupportedSection(self.reason.clone()),
            RefusalKind::Malformed => FieldglassError::Parse(self.reason.clone()),
        }
    }
}

/// Which kind of cause a [`Refusal`] has.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum RefusalKind {
    /// The message is valid as far as it was read, and uses something this
    /// reader doesn't read: an edition other than 3 or 4, a master table
    /// other than 0, a local descriptor no table read defines, an operator
    /// out of scope, or a size past one of the reader's limits.
    Unsupported,
    /// The message breaks the format: its sections don't add up, it has no
    /// `7777`, or its descriptors can't be expanded as written.
    Malformed,
}

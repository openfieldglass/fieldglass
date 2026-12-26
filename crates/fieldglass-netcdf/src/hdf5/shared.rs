//! Shared header messages (#2290).
//!
//! A dataspace, datatype, fill value, filter pipeline or attribute message
//! may be *shared*: the header flags it (message flag bit 1), and its body is
//! then a Shared Message record that says where the message is. So is the
//! datatype or dataspace inside an attribute message whose flag bit 0 or 1 is
//! set. The record names one of two places:
//!
//! * another object's header, a *committed* message: a named datatype is the
//!   one libhdf5 writes, and its datatype message is what a dataset or
//!   attribute of that type shares;
//! * the file's shared object header message (SOHM) heap, a fractal heap the
//!   superblock extension's Shared Message Table locates, which stores each
//!   message two or more objects carry once.
//!
//! [`message_data`] gives a header message's data either way, and
//! [`resolve`] reads through a record found anywhere else.
//!
//! Reference: HDF5 file format specification 3.0, IV.A.2 "Disk Format: Level
//! 2A2 - Data Object Header Messages" (Shared Message, versions 1 to 3),
//! III.I "Shared Object Header Message Table" and IV.A.2.p "The Shared
//! Message Table Message". libhdf5's `H5O__shared_decode` and
//! `H5SM__cache_table_deserialize` are the oracle.

use super::Hdf5Probe;
use super::heap::{FractalHeap, HeapReads, HeldBytes};
use super::object_header::{self, HeaderMessage, ObjectHeader, read_uint_le};
use super::source::{ClaimedRanges, read_at};
use fieldglass_core::FieldglassError;
use fieldglass_core::array::ArrayError;
use fieldglass_core::bytes::ByteSource;
use std::borrow::Cow;

/// Dataspace message type.
pub(crate) const MSG_DATASPACE: u16 = 0x0001;
/// Datatype message type.
pub(crate) const MSG_DATATYPE: u16 = 0x0003;
/// Attribute message type.
pub(crate) const MSG_ATTRIBUTE: u16 = 0x000C;
/// Shared Message Table message type, found in the superblock extension.
const MSG_SHARED_TABLE: u16 = 0x000F;

/// The SOHM master table's signature.
const SMTB_SIGNATURE: &[u8; 4] = b"SMTB";

/// Bytes of one SOHM index header besides its two addresses: version, index
/// type, message type flags (2), minimum message size (4), list cutoff (2),
/// B-tree cutoff (2) and number of messages (2), as libhdf5 reads them
/// (`H5SM_INDEX_HEADER_SIZE`).
const INDEX_FIXED_BYTES: usize = 14;

/// The length of a heap ID in the SOHM heap, which a Shared Message record of
/// type 1 holds.
const SOHM_HEAP_ID_BYTES: usize = 8;

/// The bytes of a version-1 Shared Message record before its link name
/// offset: version, type and six reserved.
const V1_FIXED_BYTES: usize = 8;

/// How many committed messages one read follows before it refuses the chain.
/// libhdf5 never writes a committed message that names another: a named
/// datatype's own datatype message is the type. A record that leads to one is
/// followed this far, and a longer chain, or a loop, is refused.
const MAX_HOPS: usize = 8;

/// Where a Shared Message record says its message is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Location {
    /// In the object header at this address: a committed message.
    Committed(u64),
    /// In the SOHM heap, under this heap ID.
    Heap([u8; SOHM_HEAP_ID_BYTES]),
}

/// What a message of type `msg_type` is called in an error.
fn message_name(msg_type: u16) -> &'static str {
    match msg_type {
        MSG_DATASPACE => "dataspace",
        MSG_DATATYPE => "datatype",
        0x0004 | 0x0005 => "fill value",
        0x000B => "filter pipeline",
        MSG_ATTRIBUTE => "attribute",
        _ => "header",
    }
}

/// The error for a Shared Message record version this build does not read,
/// or `None` when it reads it or the record is empty. Versions 1 to 3 are
/// defined; 0 is not a version, and a higher one may be a newer edition's
/// (#1061).
pub(crate) fn version_error(record: &[u8]) -> Option<FieldglassError> {
    let version = *record.first()?;
    (!(1..=3).contains(&version))
        .then(|| super::version_out_of_range("shared message", version, 1, 3))
}

/// Decode a Shared Message record.
///
/// Version 2 holds a committed message's object header address after the
/// version and type bytes. The specification defines only type 0 for it, but
/// libhdf5 since 1.8 writes type 2, its value for a committed message in
/// version 3 (`H5O__shared_encode` writes `H5O_SHARE_TYPE_COMMITTED`), and
/// reads any type but 1 as committed. Every file with a named datatype that
/// libhdf5 1.8 or later wrote has it, so 2 is read as 0 is: a known
/// divergence from the specification, recorded in the fixtures' NOTICE.md.
/// Type 1, the shared heap, is version 3's and is damage here.
///
/// Version 3 puts either that address (type 2) or an 8-byte SOHM heap ID
/// (type 1) there; its types 0 and 3 say the message is not shared, which a
/// record under the shared flag contradicts.
///
/// Version 1, which libhdf5 1.4.5 to 1.6.2 wrote, holds the version, a type,
/// six reserved bytes, a link name offset of "Size of Lengths" bytes, unused,
/// and then the address (HDF5 file format specification 4.0, IV.A.2 "Data
/// Object Header Shared Message Encoding"; libhdf5 `H5O__shared_decode` reads it the same way). Its
/// type byte is not read, as libhdf5 does not read it: every version-1
/// record names a committed message.
fn decode_record(
    record: &[u8],
    offset_size: u8,
    length_size: u8,
) -> Result<Location, FieldglassError> {
    if let Some(err) = version_error(record) {
        return Err(err);
    }
    let (&version, rest) = record
        .split_first()
        .ok_or_else(|| FieldglassError::Parse("empty HDF5 shared message".into()))?;
    let kind = *rest.first().ok_or_else(|| {
        FieldglassError::Parse("HDF5 shared message ends after its version".into())
    })?;
    let o = usize::from(offset_size);
    let committed = |at: usize| -> Result<Location, FieldglassError> {
        let address = read_uint_le(record, at, o).map_err(|_| {
            FieldglassError::Parse("HDF5 shared message ends before its address".into())
        })?;
        if object_header::is_undefined_address(address, offset_size) {
            return Err(FieldglassError::Parse(
                "HDF5 shared message names the undefined address".into(),
            ));
        }
        Ok(Location::Committed(address))
    };
    match (version, kind) {
        (1, _) => committed(V1_FIXED_BYTES + usize::from(length_size)),
        (2, 0 | 2) | (3, 2) => committed(2),
        (3, 1) => {
            let id = record
                .get(2..2 + SOHM_HEAP_ID_BYTES)
                .and_then(|id| <[u8; SOHM_HEAP_ID_BYTES]>::try_from(id).ok())
                .ok_or_else(|| {
                    FieldglassError::Parse("HDF5 shared message ends before its heap ID".into())
                })?;
            Ok(Location::Heap(id))
        }
        (3, 0 | 3) => Err(FieldglassError::Parse(format!(
            "HDF5 shared message of type {kind} says the message is not shared, under a \
             header flag that says it is"
        ))),
        (version, kind) => Err(FieldglassError::Parse(format!(
            "HDF5 shared message version {version} type {kind} is not defined"
        ))),
    }
}

/// The data of `message`: its body, or, when the header flags it as shared,
/// the message its Shared Message record names.
pub(crate) fn message_data<'m, S: ByteSource + ?Sized>(
    source: &S,
    probe: &Hdf5Probe,
    message: &'m HeaderMessage,
    reads: &mut SharedReads,
) -> Result<Cow<'m, [u8]>, FieldglassError> {
    if message.is_shared() {
        resolve(source, probe, message.msg_type, &message.body, reads).map(Cow::Owned)
    } else {
        Ok(Cow::Borrowed(&message.body))
    }
}

/// The data of the first message of type `msg_type` in `header`, by
/// [`message_data`], or `None` when the header has none.
pub(crate) fn find<'h, S: ByteSource + ?Sized>(
    source: &S,
    probe: &Hdf5Probe,
    header: &'h ObjectHeader,
    msg_type: u16,
    reads: &mut SharedReads,
) -> Option<Result<Cow<'h, [u8]>, FieldglassError>> {
    header
        .messages
        .iter()
        .find(|m| m.msg_type == msg_type)
        .map(|m| message_data(source, probe, m, reads))
}

/// The message of type `msg_type` that the Shared Message record `record`
/// names: the first message of that type in the committed object's header,
/// or the SOHM heap's object.
///
/// # Errors
///
/// [`FieldglassError::Parse`] for a record or table the format does not
/// define, a committed object without such a message, or a chain of
/// committed messages past [`MAX_HOPS`]; and
/// [`FieldglassError::UnsupportedSection`] for a record version this build
/// does not read. A read of the source that fails, fails it.
pub(crate) fn resolve<S: ByteSource + ?Sized>(
    source: &S,
    probe: &Hdf5Probe,
    msg_type: u16,
    record: &[u8],
    reads: &mut SharedReads,
) -> Result<Vec<u8>, FieldglassError> {
    let name = message_name(msg_type);
    let mut record = Cow::Borrowed(record);
    for _ in 0..MAX_HOPS {
        match decode_record(&record, probe.offset_size, probe.length_size)? {
            Location::Heap(id) => return sohm_message(source, probe, msg_type, &id, reads),
            Location::Committed(address) => {
                let header = probe.header(source, address)?;
                let message = header
                    .messages
                    .iter()
                    .find(|m| m.msg_type == msg_type)
                    .ok_or_else(|| {
                        FieldglassError::Parse(format!(
                            "the object a shared HDF5 {name} message names, at {address}, \
                             has no {name} message"
                        ))
                    })?;
                if !message.is_shared() {
                    return Ok(message.body.clone());
                }
                record = Cow::Owned(message.body.clone());
            }
        }
    }
    Err(FieldglassError::Parse(format!(
        "a shared HDF5 {name} message leads through more than {MAX_HOPS} committed messages"
    )))
}

/// A heap of the shared message table as one traversal found it.
enum SharedHeap {
    Parsed(FractalHeap),
    Refused(Refusal),
}

/// A refusal that came from a heap's own bytes, kept to give again: damage,
/// a version this build does not read, or one of this reader's limits.
/// A failed read of the source (I/O, a short read, keys not fetched, a
/// cancel) is not kept, so the next message tries the heap again.
/// [`FieldglassError`] is not `Clone`, so the refusal keeps what makes it.
enum Refusal {
    Parse(String),
    Unsupported(String),
    Array(ArrayError),
}

impl Refusal {
    /// The refusal `err` is, if it is one to keep.
    fn of(err: &FieldglassError) -> Option<Self> {
        match err {
            FieldglassError::Parse(m) => Some(Self::Parse(m.clone())),
            FieldglassError::UnsupportedSection(m) => Some(Self::Unsupported(m.clone())),
            FieldglassError::Array(e) => Some(Self::Array(e.clone())),
            _ => None,
        }
    }

    /// The refusal, again.
    fn error(&self) -> FieldglassError {
        match self {
            Self::Parse(m) => FieldglassError::Parse(m.clone()),
            Self::Unsupported(m) => FieldglassError::UnsupportedSection(m.clone()),
            Self::Array(e) => FieldglassError::Array(e.clone()),
        }
    }
}

/// One index of the SOHM master table, as far as a read needs it.
struct SohmIndex {
    /// The message types the index tracks, as libhdf5 writes them: bit `t`
    /// set for message type `t` (see [`type_flag`]).
    types: u16,
    /// The address of the index's fractal heap.
    heap_address: u64,
}

/// What one traversal has read through shared messages (#2290): the bytes
/// its attributes have charged, and the SOHM master table and each of its
/// heaps, parsed once for the traversal rather than once a message.
///
/// The heaps are kept by address, not by index, so indexes that name one
/// heap share one parse of it, and they are charged to one total of the
/// bytes they hold (#2584): the table may list up to five indexes, one a
/// message type, and each heap alone may hold up to the heap limit.
///
/// Held by the traversal, on its stack, beside its claimed file ranges
/// ([`ClaimedRanges::shared`]), rather than in the probe's memo: a field
/// there made the probe 8 bytes larger on wasm32, which moved a gated
/// scrub's peak by a page (docs/performance.md). A file of 80,000 shared
/// attributes read the table and parsed its heap once each, 6 s for a
/// listing that takes 0.24 s with them read once.
#[derive(Default)]
pub(crate) struct SharedReads {
    /// Bytes of shared messages attributes read through, against
    /// `attribute::SHARED_BYTES`.
    pub(crate) bytes: u64,
    /// The SOHM master table's indexes, read on the first message in its
    /// heap.
    table: Option<Vec<SohmIndex>>,
    /// The table's heaps, by address, each parsed on its first use in this
    /// traversal, or the refusal its bytes gave, which every later message
    /// in it is given again rather than parse the heap once an object.
    heaps: Vec<(u64, SharedHeap)>,
    /// The bytes the parsed heaps hold between them, against the heap
    /// limit ([`HeldBytes::shared`]).
    held: u64,
    /// How many heaps this traversal parsed.
    #[cfg(test)]
    heap_parses: usize,
    /// What the attributes of datasets the listing leaves out read through
    /// (#2273), kept apart so they never spend what a listed one may read.
    pub(crate) declined: DeclinedReads,
}

/// The shared messages read for the datasets a listing leaves out, whose
/// attributes are read only to learn whether each is a dimension scale
/// (#2273).
#[derive(Default)]
pub(crate) struct DeclinedReads {
    /// Whether the reads now under way are for such a dataset, and charged
    /// here rather than to [`SharedReads::bytes`].
    pub(crate) active: bool,
    /// Bytes read for them, against the same cap as the listing's own.
    pub(crate) bytes: u64,
    /// The name of each whole attribute message read from the SOHM heap for
    /// them, by heap ID, or `None` where it could not be split, so a message
    /// many of them share is read once. Empty, and unallocated, for a file
    /// that has none.
    pub(crate) names: std::collections::HashMap<[u8; SOHM_HEAP_ID_BYTES], Option<String>>,
}

impl std::fmt::Debug for SharedReads {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SharedReads")
            .field("bytes", &self.bytes)
            .field("table", &self.table.as_ref().map(Vec::len))
            .field("heaps", &self.heaps.len())
            .field("held", &self.held)
            .finish()
    }
}

/// The bit of the master table's message type flags for `msg_type`.
///
/// libhdf5, the only writer of the table, sets bit `t` for message type `t`
/// (`H5SM__type_to_flag`, and `H5O_SHMESG_SDSPACE_FLAG` is `1 << 0x0001` in
/// its public header), and files the old fill value message with the new.
/// The specification (III.I) gives bits 0 to 4 to dataspace, datatype, fill
/// value, filter pipeline and attribute instead, which no file follows: a
/// known divergence, recorded in the fixtures' NOTICE.md. Bit 1 means a
/// dataspace to libhdf5 and a datatype to the specification, so the two
/// cannot both be read.
fn type_flag(msg_type: u16) -> Option<u16> {
    match msg_type {
        0x0004 => Some(1 << 0x0005),
        MSG_DATASPACE | MSG_DATATYPE | 0x0005 | 0x000B | MSG_ATTRIBUTE => Some(1 << msg_type),
        _ => None,
    }
}

/// The SOHM heap ID a Shared Message record names, or `None` for a record
/// that names a committed message or does not decode.
pub(crate) fn heap_id(record: &[u8], probe: &Hdf5Probe) -> Option<[u8; SOHM_HEAP_ID_BYTES]> {
    match decode_record(record, probe.offset_size, probe.length_size) {
        Ok(Location::Heap(id)) => Some(id),
        _ => None,
    }
}

/// The message of type `msg_type` stored in the SOHM heap under `id`.
pub(crate) fn sohm_message<S: ByteSource + ?Sized>(
    source: &S,
    probe: &Hdf5Probe,
    msg_type: u16,
    id: &[u8; SOHM_HEAP_ID_BYTES],
    reads: &mut SharedReads,
) -> Result<Vec<u8>, FieldglassError> {
    let name = message_name(msg_type);
    let indexes = match &mut reads.table {
        Some(indexes) => indexes,
        slot @ None => match read_sohm_table(source, probe)? {
            Some(indexes) => slot.insert(indexes),
            // The object's damage, not the file's: libhdf5 opens such a
            // file and fails each object that shares through the heap
            // (#2331, NOTICE.md).
            None => {
                return Err(FieldglassError::Parse(
                    "a shared HDF5 message is in the shared message heap, but the file has \
                     no shared message table"
                        .into(),
                ));
            }
        },
    };
    let flag = type_flag(msg_type).unwrap_or(0);
    let index = indexes
        .iter()
        .find(|index| index.types & flag != 0)
        .ok_or_else(|| {
            FieldglassError::Parse(format!(
                "a shared HDF5 {name} message is in the shared message heap, but no index \
                 of the file's shared message table tracks {name} messages"
            ))
        })?;
    if object_header::is_undefined_address(index.heap_address, probe.offset_size) {
        return Err(FieldglassError::Parse(format!(
            "the shared message index for {name} messages has no heap"
        )));
    }
    let address = index.heap_address;
    let at = match reads.heaps.iter().position(|(a, _)| *a == address) {
        Some(at) => at,
        None => {
            #[cfg(test)]
            {
                reads.heap_parses += 1;
            }
            // Claimed in a set of its own: the heap is the file's, not one
            // listing's, and every object that shares a message reads it.
            let mut held = HeldBytes::shared(reads.held);
            let parsed = FractalHeap::parse_charged(
                source,
                address,
                probe.offset_size,
                probe.length_size,
                &mut ClaimedRanges::default(),
                &mut held,
            );
            reads.held = held.bytes();
            match parsed {
                Ok(heap) => reads.heaps.push((address, SharedHeap::Parsed(heap))),
                Err(err) => {
                    if let Some(refusal) = Refusal::of(&err) {
                        reads.heaps.push((address, SharedHeap::Refused(refusal)));
                    }
                    return Err(err);
                }
            }
            reads.heaps.len() - 1
        }
    };
    let heap = match &reads.heaps[at].1 {
        SharedHeap::Parsed(heap) => heap,
        SharedHeap::Refused(refusal) => return Err(refusal.error()),
    };
    // Each read claims only its own object: many objects name one message,
    // which is what the heap is for.
    let mut file = ClaimedRanges::default();
    heap.object(source, id, &mut HeapReads::new(&mut file))
}

/// Read the file's shared message table into `reads` before a listing walks
/// its objects, when the superblock extension holds a Shared Message Table
/// message (#2331). The extension and the table are the file's structure,
/// not one object's (HDF5 file format specification 4.0, III.I and
/// IV.A.2.p), and libhdf5 fails to open a file whose extension or table is
/// damaged, so a [`FieldglassError::Parse`] here fails the listing. Read
/// lazily instead, on the first message in the heap, the same damage would
/// leave out each object that shares through it one by one.
///
/// A file with no extension reads nothing: the probe's read of the
/// superblock already holds its address. One whose extension has no table
/// reads nothing more than the extension's header. An extension header or a
/// table in a version this build does not read is left to the lazy read, as
/// before. A table message that lists no table fails the listing, as libhdf5
/// fails the file.
///
/// A file whose extension holds no table message at all, and whose objects
/// still name messages in the heap, is not failed here: libhdf5 opens it and
/// refuses each object that shares through the heap, and so does the lazy
/// read.
pub(crate) fn read_table_up_front<S: ByteSource + ?Sized>(
    source: &S,
    probe: &Hdf5Probe,
    reads: &mut SharedReads,
) -> Result<(), FieldglassError> {
    // Known from the probe's read of the superblock, so a file with no
    // extension, such as one netCDF-C writes with its defaults, pays no
    // request here.
    let Some(extension) = probe.superblock_extension() else {
        return Ok(());
    };
    // Walked outside the probe's memo, so a file with no table holds nothing
    // more for it: read lazily, the header would be in the memo only for a
    // file that shares a message through the heap.
    let walked =
        object_header::walk_chunks(source, extension, probe.offset_size, probe.length_size);
    let header = match walked {
        Ok((header, _)) => header,
        Err(FieldglassError::UnsupportedSection(_)) => return Ok(()),
        Err(e) => return Err(e),
    };
    if !header
        .messages
        .iter()
        .any(|m| m.msg_type == MSG_SHARED_TABLE)
    {
        return Ok(());
    }
    drop(header);
    match read_sohm_table(source, probe) {
        Ok(indexes) => {
            reads.table = indexes;
            Ok(())
        }
        Err(FieldglassError::UnsupportedSection(_)) => Ok(()),
        Err(e) => Err(e),
    }
}

/// Read the indexes of the SOHM master table the superblock extension's
/// Shared Message Table message locates, or `None` when the file has no
/// extension or its extension no such message.
fn read_sohm_table<S: ByteSource + ?Sized>(
    source: &S,
    probe: &Hdf5Probe,
) -> Result<Option<Vec<SohmIndex>>, FieldglassError> {
    super::superblock_at_base(source)?;
    let Some(extension) = probe.superblock_extension() else {
        return Ok(None);
    };
    let header = probe.header(source, extension)?;
    let Some(message) = header
        .messages
        .iter()
        .find(|m| m.msg_type == MSG_SHARED_TABLE)
    else {
        return Ok(None);
    };
    let o = usize::from(probe.offset_size);
    let body = &message.body;
    let version = *body
        .first()
        .ok_or_else(|| FieldglassError::Parse("empty HDF5 shared message table message".into()))?;
    super::check_version("shared message table message", version, 0, 0)?;
    let address = read_uint_le(body, 1, o)?;
    let count = usize::from(*body.get(1 + o).ok_or_else(|| {
        FieldglassError::Parse("HDF5 shared message table message ends early".into())
    })?);
    if object_header::is_undefined_address(address, probe.offset_size) || count == 0 {
        return Err(FieldglassError::Parse(
            "the superblock extension's shared message table message lists no table".into(),
        ));
    }
    // Signature, the index headers, then the checksum. At most 255 indexes of
    // at most 30 bytes each, so the read is bounded by the format.
    let entry = INDEX_FIXED_BYTES + 2 * o;
    let len = 4 + count * entry + 4;
    let bytes = read_at(source, address, len)?;
    if bytes.get(..4) != Some(SMTB_SIGNATURE.as_slice()) {
        return Err(FieldglassError::Parse(format!(
            "no HDF5 shared message table (SMTB) at {address}"
        )));
    }
    let checksum_at = len - 4;
    let stored = read_uint_le(&bytes, checksum_at, 4)? as u32;
    if object_header::checksum_lookup3(&bytes[..checksum_at]) != stored {
        return Err(FieldglassError::Parse(format!(
            "HDF5 shared message table at {address} fails its checksum"
        )));
    }
    (0..count)
        .map(|i| {
            let at = 4 + i * entry;
            super::check_version("shared message index", bytes[at], 0, 0)?;
            Ok(SohmIndex {
                types: read_uint_le(&bytes, at + 2, 2)? as u16,
                heap_address: read_uint_le(&bytes, at + INDEX_FIXED_BYTES + o, o)?,
            })
        })
        .collect::<Result<_, _>>()
        .map(Some)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hdf5::object_header::MSG_FLAG_SHARED as MSG_SHARED_FLAG;

    fn record(version: u8, kind: u8, rest: &[u8]) -> Vec<u8> {
        let mut r = vec![version, kind];
        r.extend_from_slice(rest);
        r
    }

    #[test]
    fn a_committed_record_names_its_object_header() {
        let address = 0x1234u64.to_le_bytes();
        // Version 2 type 2 is what libhdf5 writes; see `decode_record`.
        for (version, kind) in [(2u8, 0u8), (2, 2), (3, 2)] {
            assert_eq!(
                decode_record(&record(version, kind, &address), 8, 8).unwrap(),
                Location::Committed(0x1234),
                "version {version}"
            );
        }
        // At a 4-byte offset size.
        assert_eq!(
            decode_record(&record(2, 0, &[7, 0, 0, 0]), 4, 8).unwrap(),
            Location::Committed(7)
        );
    }

    /// Version 1 puts the address after six reserved bytes and a link name
    /// offset of "Size of Lengths" bytes, and any type byte names a committed
    /// message (specification 4.0; libhdf5 `H5O__shared_decode`).
    #[test]
    fn a_version_1_record_names_its_object_header_past_the_name_offset() {
        for (kind, offset_size, length_size) in [(0u8, 8u8, 8u8), (1, 8, 4), (0, 4, 8), (2, 4, 4)] {
            let mut rest = vec![0xaa; 6 + usize::from(length_size)];
            rest.extend_from_slice(&0x1234u64.to_le_bytes()[..usize::from(offset_size)]);
            assert_eq!(
                decode_record(&record(1, kind, &rest), offset_size, length_size).unwrap(),
                Location::Committed(0x1234),
                "type {kind}, offsets {offset_size}, lengths {length_size}"
            );
        }
        // One byte short of its address.
        let short = record(1, 0, &[0; 6 + 8 + 7]);
        assert!(matches!(
            decode_record(&short, 8, 8),
            Err(FieldglassError::Parse(_))
        ));
    }

    /// A traversal reads the shared message table and parses each of its
    /// heaps once, however many messages it reads from them (#2290): every
    /// dataset of `hdf5_sohm.h5` shares its dataspace, datatype, fill value,
    /// pipeline and attributes through its one index's heap, and a listing
    /// of all of them, its describes and its attribute reads, parses that
    /// heap once. Parsed once a message, a file of 80,000 shared attributes
    /// took 6 s to list rather than 0.24 s.
    #[test]
    fn a_traversal_parses_each_shared_heap_once() {
        let file: &[u8] = include_bytes!("../../tests/fixtures/hdf5_sohm.h5");
        let probe = crate::hdf5::probe(file).unwrap();
        let children = crate::hdf5::group::all_children(file, &probe).unwrap();
        let mut ranges = ClaimedRanges::default();
        let mut read = 0;
        for child in children.iter() {
            let address = child.object_header_address;
            let described =
                crate::hdf5::dataset::describe_with_header(file, address, &probe, ranges.shared());
            if described.is_ok() {
                read += 1;
            }
            let bodies =
                crate::hdf5::attribute::message_bodies_in(file, address, &probe, &mut ranges)
                    .unwrap();
            read += usize::from(!bodies.messages.is_empty());
        }
        // Seven datasets described, and `v0` to `v2` with attributes.
        assert_eq!(read, 10);
        let shared = ranges.shared();
        assert_eq!(shared.heap_parses, 1);
        assert_eq!(shared.table.as_ref().map(Vec::len), Some(1));
        assert!(shared.bytes > 0);
    }

    #[test]
    fn a_heap_record_names_its_heap_id() {
        let id = [1, 2, 3, 4, 5, 6, 7, 8];
        assert_eq!(
            decode_record(&record(3, 1, &id), 8, 8).unwrap(),
            Location::Heap(id)
        );
    }

    /// Versions 1 to 3 are defined: 0 is damage, and 4 and above may be a
    /// newer edition's.
    #[test]
    fn a_record_version_follows_the_specification() {
        let rest = [0u8; 14];
        for (version, damaged) in [(0u8, true), (4, false), (255, false)] {
            let err = decode_record(&record(version, 0, &rest), 8, 8).unwrap_err();
            assert_eq!(
                matches!(err, FieldglassError::Parse(_)),
                damaged,
                "{version}: {err:?}"
            );
            assert!(
                matches!(
                    err,
                    FieldglassError::Parse(_) | FieldglassError::UnsupportedSection(_)
                ),
                "{version}: {err:?}"
            );
        }
        assert!(version_error(&[0]).is_some());
        assert!(version_error(&[2]).is_none());
        assert!(version_error(&[3]).is_none());
        assert!(version_error(&[4]).is_some());
        assert!(version_error(&[]).is_none());
    }

    /// A type the record's version does not define, and a version-3 type that
    /// says "not shared" under the shared flag, are damage.
    #[test]
    fn a_record_type_outside_its_version_is_damage() {
        let rest = [1u8; 8];
        for (version, kind) in [(2u8, 1u8), (2, 3), (3, 0), (3, 3), (3, 4), (3, 255)] {
            let err = decode_record(&record(version, kind, &rest), 8, 8).unwrap_err();
            assert!(
                matches!(err, FieldglassError::Parse(_)),
                "{version}/{kind}: {err:?}"
            );
        }
    }

    /// A version-1 object header holding one message of `msg_type` with
    /// `flags` and `body` (padded to eight bytes), as a file of its own.
    fn header_with(msg_type: u16, flags: u8, body: &[u8]) -> Vec<u8> {
        let mut data = body.to_vec();
        data.resize(body.len().div_ceil(8) * 8, 0);
        let mut buf = vec![1, 0];
        buf.extend_from_slice(&1u16.to_le_bytes()); // messages
        buf.extend_from_slice(&1u32.to_le_bytes()); // reference count
        buf.extend_from_slice(&((data.len() + 8) as u32).to_le_bytes());
        buf.extend_from_slice(&[0; 4]); // alignment padding
        buf.extend_from_slice(&msg_type.to_le_bytes());
        buf.extend_from_slice(&(data.len() as u16).to_le_bytes());
        buf.extend_from_slice(&[flags, 0, 0, 0]);
        buf.extend_from_slice(&data);
        buf
    }

    fn committed_at(address: u64) -> Vec<u8> {
        record(2, 2, &address.to_le_bytes())
    }

    /// A committed message is the first message of its type in the object
    /// it names.
    #[test]
    fn a_committed_message_reads_the_named_objects_message() {
        let file = header_with(MSG_DATATYPE, 0x01, &[0x11, 0, 0, 0, 4, 0, 0, 0]);
        let probe = Hdf5Probe::new(0, 8, 8);
        let got = resolve(
            file.as_slice(),
            &probe,
            MSG_DATATYPE,
            &committed_at(0),
            &mut SharedReads::default(),
        )
        .unwrap();
        assert_eq!(got[..8], [0x11, 0, 0, 0, 4, 0, 0, 0]);
    }

    /// An object without a message of the type shared is damage.
    #[test]
    fn a_committed_object_without_the_message_is_damage() {
        let file = header_with(MSG_DATASPACE, 0, &[1, 0, 0, 0, 0, 0, 0, 0]);
        let probe = Hdf5Probe::new(0, 8, 8);
        let err = resolve(
            file.as_slice(),
            &probe,
            MSG_DATATYPE,
            &committed_at(0),
            &mut SharedReads::default(),
        )
        .unwrap_err();
        assert!(
            matches!(&err, FieldglassError::Parse(m) if m.contains("has no datatype message")),
            "{err:?}"
        );
    }

    /// A committed message may name another object's shared message; the
    /// chain is followed to the message itself.
    #[test]
    fn a_chain_of_committed_messages_is_followed() {
        let first = header_with(MSG_DATATYPE, MSG_SHARED_FLAG, &committed_at(64));
        let mut file = first.clone();
        file.resize(64, 0);
        file.extend_from_slice(&header_with(
            MSG_DATATYPE,
            MSG_SHARED_FLAG,
            &committed_at(128),
        ));
        file.resize(128, 0);
        file.extend_from_slice(&header_with(MSG_DATATYPE, 0, &[0x11, 0, 0, 0, 4, 0, 0, 0]));
        let probe = Hdf5Probe::new(0, 8, 8);
        let got = resolve(
            file.as_slice(),
            &probe,
            MSG_DATATYPE,
            &committed_at(0),
            &mut SharedReads::default(),
        )
        .unwrap();
        assert_eq!(got[..8], [0x11, 0, 0, 0, 4, 0, 0, 0]);
    }

    /// A committed message that names itself is a loop, and is refused once
    /// it has been followed [`MAX_HOPS`] times rather than followed forever.
    #[test]
    fn a_loop_of_committed_messages_is_refused() {
        let file = header_with(MSG_DATATYPE, MSG_SHARED_FLAG, &committed_at(0));
        let probe = Hdf5Probe::new(0, 8, 8);
        let err = resolve(
            file.as_slice(),
            &probe,
            MSG_DATATYPE,
            &committed_at(0),
            &mut SharedReads::default(),
        )
        .unwrap_err();
        assert!(
            matches!(&err, FieldglassError::Parse(m) if m.contains("more than 8 committed")),
            "{err:?}"
        );
    }

    /// A message in the shared heap of a file with no shared message table
    /// (here, a version-0 superblock) is damage.
    #[test]
    fn a_heap_message_without_a_table_is_damage() {
        let mut file = b"\x89HDF\r\n\x1a\n".to_vec();
        file.extend_from_slice(&[0; 88]);
        let probe = Hdf5Probe::new(0, 8, 8);
        let err = resolve(
            file.as_slice(),
            &probe,
            MSG_DATASPACE,
            &record(3, 1, &[0; 8]),
            &mut SharedReads::default(),
        )
        .unwrap_err();
        assert!(
            matches!(&err, FieldglassError::Parse(m) if m.contains("no shared message table")),
            "{err:?}"
        );
    }

    #[test]
    fn a_truncated_or_undefined_record_is_damage() {
        for bad in [
            vec![],
            vec![2],
            record(2, 0, &[1, 2, 3]),
            record(3, 1, &[1, 2, 3]),
            record(2, 0, &[0xff; 8]),
            record(3, 2, &[0xff; 8]),
        ] {
            let err = decode_record(&bad, 8, 8).unwrap_err();
            assert!(matches!(err, FieldglassError::Parse(_)), "{bad:?}: {err:?}");
        }
    }

    /// Indexes of the shared message table that name one heap share one
    /// parse of it, and the heaps of one traversal hold at most the heap
    /// limit between them (#2584): the table may list five indexes, and
    /// each heap alone may hold up to the limit. Heap X, of 144 MiB, is
    /// named by the dataspace and the datatype index and parsed once; heap
    /// Y, of 128 MiB, would carry the total past 256 MiB and is refused;
    /// heap Z, of 112 MiB, reaches it exactly and is read, since a heap
    /// refused holds nothing. The refusal names the heaps together, since
    /// Y alone holds less than the limit, and a second message in Y is
    /// given it again without a second parse.
    #[test]
    fn the_shared_heaps_of_a_traversal_hold_one_limit_between_them() {
        use crate::hdf5::heap::held_heaps::{self, BLOCK, Deflated};
        use crate::hdf5::source::limit_of;
        let (x, y, z) = (0x0000u64, 0x1000u64, 0x2000u64);
        let deflated = Deflated::new();
        let mut file = vec![0u8; 0x3000];
        held_heaps::filtered(&mut file, x, 9, &deflated);
        held_heaps::filtered(&mut file, y, 8, &deflated);
        held_heaps::filtered(&mut file, z, 7, &deflated);
        let index = |msg_type: u16, heap_address: u64| SohmIndex {
            types: type_flag(msg_type).unwrap(),
            heap_address,
        };
        let mut reads = SharedReads {
            table: Some(vec![
                index(MSG_DATASPACE, x),
                index(MSG_DATATYPE, x),
                index(MSG_ATTRIBUTE, y),
                index(0x0005, z),
            ]),
            ..SharedReads::default()
        };
        let probe = Hdf5Probe::new(0, 8, 8);
        let id = held_heaps::object_id(BLOCK + 17, 4);
        let mut read = |msg_type| sohm_message(file.as_slice(), &probe, msg_type, &id, &mut reads);
        assert_eq!(read(MSG_DATASPACE).unwrap(), [0; 4]);
        assert_eq!(read(MSG_DATATYPE).unwrap(), [0; 4]);
        for _ in 0..2 {
            let err = read(MSG_ATTRIBUTE).unwrap_err();
            assert_eq!(
                limit_of(&err),
                Some((crate::hdf5::heap::SHARED_HEAPS_HELD_BYTES, 1 << 28)),
                "{err:?}"
            );
        }
        assert_eq!(read(0x0005).unwrap(), [0; 4]);
        assert_eq!(reads.heap_parses, 3, "X once, Y refused once, Z");
        assert_eq!(reads.heaps.len(), 3);
    }

    /// A source whose every read fails, as keys never given do.
    struct NeverFetched;

    impl ByteSource for NeverFetched {
        fn size(&self) -> u64 {
            1 << 20
        }

        fn read(
            &self,
            _: fieldglass_core::bytes::ByteRange,
        ) -> Result<Cow<'_, [u8]>, FieldglassError> {
            Err(FieldglassError::not_fetched(vec!["heap".into()]))
        }
    }

    /// Two objects sharing through a heap its own bytes refuse parse it
    /// once: the second is given the same refusal, rather than read the
    /// heap again, up to the heap limit, once an object (#2584). A read
    /// the source fails is not a refusal of the heap, and the next message
    /// tries again.
    #[test]
    fn a_shared_heap_refused_is_parsed_once() {
        let reads_of = || SharedReads {
            table: Some(vec![SohmIndex {
                types: type_flag(MSG_ATTRIBUTE).unwrap(),
                heap_address: 0,
            }]),
            ..SharedReads::default()
        };
        let probe = Hdf5Probe::new(0, 8, 8);
        let id = [0u8; SOHM_HEAP_ID_BYTES];
        let file = vec![0u8; 0x400];
        let mut reads = reads_of();
        let mut errors = Vec::new();
        for _ in 0..2 {
            match sohm_message(file.as_slice(), &probe, MSG_ATTRIBUTE, &id, &mut reads) {
                Err(FieldglassError::Parse(m)) => errors.push(m),
                other => panic!("{:?}", other.map(|_| ())),
            }
        }
        assert_eq!(reads.heap_parses, 1);
        assert_eq!(errors[0], errors[1]);
        assert!(errors[0].starts_with("expected signature"), "{}", errors[0]);

        let mut reads = reads_of();
        for _ in 0..2 {
            let err =
                sohm_message(&NeverFetched, &probe, MSG_ATTRIBUTE, &id, &mut reads).unwrap_err();
            assert!(matches!(err, FieldglassError::NotFetched { .. }), "{err:?}");
        }
        assert_eq!(reads.heap_parses, 2);
    }
}

//! HDF5 object-header walker — the lowest layer of the NetCDF-4 / HDF5 deep
//! parser (issue #37, under #33).
//!
//! Given the file offset of an object header, this decodes the chained header
//! *messages* into `(type_code, flags, raw_bytes)` tuples, following
//! continuation messages and verifying version-2 chunk checksums. It decodes
//! the message *envelope* only — interpreting each message body (dataspace,
//! datatype, attribute, link, …) is the job of the higher-layer sub-issues
//! (#38–#40). B-tree / heap / group traversal is likewise out of scope here.
//!
//! Two on-disk layouts are handled:
//!
//! * **Version 1** — a 12-byte prefix, 4 bytes of alignment padding, then
//!   8-byte message headers (`type:u16, size:u16, flags:u8, reserved:3`) whose
//!   data is padded to a multiple of 8. Continuation chunks are bare runs of
//!   messages with no signature or checksum.
//! * **Version 2** — an `OHDR` signature, flag-driven field widths, 4-byte
//!   message headers (plus an optional 2-byte creation-order field), and a
//!   trailing Jenkins lookup3 checksum over each chunk. Continuation chunks
//!   carry an `OCHK` signature and their own checksum.
//!
//! Reference: HDF5 file format specification version 3, "Disk Format: Level 2A
//! — Data Object Headers" <https://docs.hdfgroup.org/hdf5/develop/_f_m_t3.html>.

use super::source::{ClaimedRanges, charge_metadata, past_limit, read_at, within_file};
use fieldglass_core::FieldglassError;
use fieldglass_core::bytes::{ByteSource, checked_usize, read_head};
use fieldglass_core::error::counted;
use std::collections::VecDeque;

/// Object-header continuation message (points at the next chunk of messages).
pub(crate) const MSG_CONTINUATION: u16 = 0x0010;

/// Header message flag bit 1: the message data is a Shared Message record
/// naming where the message is, not the message (#2290).
pub(crate) const MSG_FLAG_SHARED: u8 = 0x02;

/// The message types a header may flag as shared: dataspace, the old and new
/// fill value, datatype, filter pipeline and attribute.
const SHAREABLE_TYPES: [u16; 6] = [0x0001, 0x0003, 0x0004, 0x0005, 0x000B, 0x000C];

/// The highest message type the format specification defines (Metadata
/// Cache Image, specification 4.0, IV.A.3.y).
const LAST_DEFINED_TYPE: u16 = 0x0018;

/// Version-2 object-header chunk-0 signature.
const OHDR_SIGNATURE: &[u8; 4] = b"OHDR";
/// Version-2 object-header continuation-chunk signature.
const OCHK_SIGNATURE: &[u8; 4] = b"OCHK";

/// The most chunks this reader follows in one object header, chunk 0
/// included. Real headers have a handful, and the cap keeps a hostile chain
/// from being followed for ever. A limit of this reader, not of the format:
/// libhdf5 adds a chunk each time a message no longer fits, so a header
/// whose attributes were added over many sessions can have thousands, and
/// libhdf5 reads 5,000 (#2489). Passing it is a [`past_limit`] refusal,
/// [`CHUNKS`], and the object is left out as one this reader does not hold.
/// A version-1 chunk carries no signature or checksum, so damage can make a
/// chain this long too, and the refusal does not call the file fine.
const MAX_CHUNKS: usize = 4096;
/// What [`MAX_CHUNKS`] counts, as [`past_limit`] names it.
pub(crate) const CHUNKS: &str = "chunks in one HDF5 object header";

/// The most messages this reader holds of one object header. A limit of
/// this reader, not of the format, so passing it is a [`past_limit`]
/// refusal, [`MESSAGES`], as for [`MAX_CHUNKS`] (#2489). A version-2 header
/// states no message count. A version-1 header's count is two bytes (HDF5
/// file format specification 4.0, IV.A.1.a), but libhdf5 writes more
/// messages than that can state, letting the count wrap, and reads them all
/// back, since it checks the count only when built with
/// `H5_STRICT_FORMAT_CHECKS`: h5py with `libver="earliest"` writes a dataset
/// of 66,000 attributes with a count of 472. This reader does not read the
/// count either, so one limit holds for both versions.
const MAX_MESSAGES: usize = 65_536;
/// What [`MAX_MESSAGES`] counts, as [`past_limit`] names it.
pub(crate) const MESSAGES: &str = "messages in one HDF5 object header";

/// Whether `e` is a refusal for an object header past one of this reader's
/// limits on one header: its bytes, chunks or messages. The listing leaves
/// such an object out as one it does not hold (#2403, #2489).
pub(crate) fn is_header_limit(e: &FieldglassError) -> bool {
    super::source::limit_of(e)
        .is_some_and(|(what, _)| [HEADER_BYTES, CHUNKS, MESSAGES].contains(&what))
}

/// What [`charge_metadata`] counts for one header: every chunk, prefix
/// included, against `MAX_METADATA_BYTES` (#997). A header is read a chunk at
/// a time at the length the file states, so the count is checked before each
/// read, and the cap bounds the header as a whole rather than each chunk.
/// Each chunk is checked to lie in the file first ([`within_file`]), so a
/// length past the end of a buffer is corrupt rather than too large (#1017).
pub(crate) const HEADER_BYTES: &str = "bytes in one HDF5 object header";

/// A decoded object header: its on-disk version and the flat sequence of header
/// messages, with continuation chunks spliced in at the point they're followed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ObjectHeader {
    /// Object-header version (1 or 2).
    pub version: u8,
    /// Header messages in walk order.
    pub messages: Vec<HeaderMessage>,
}

/// A single header message, surfaced as a `(type, flags, body)` tuple. The body
/// is the raw message-data bytes; decoding them is the next layer's job.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HeaderMessage {
    /// Message type code (e.g. `0x0011` Symbol Table, `0x0010` Continuation).
    pub msg_type: u16,
    /// Message flags byte.
    pub flags: u8,
    /// Raw message-data bytes: for a shared message, the Shared Message
    /// record ([`super::shared`] reads the message it names).
    pub body: Vec<u8>,
}

impl HeaderMessage {
    /// Whether the body is a Shared Message record rather than the message
    /// (flag bit 1).
    pub(crate) fn is_shared(&self) -> bool {
        self.flags & MSG_FLAG_SHARED != 0
    }
}

/// How much of a header is read before its version is known.
///
/// A version-1 prefix is 16 bytes and a version-2 one at most 34 (signature,
/// version, flags, the optional time and phase-change fields, and an 8-byte
/// chunk-0 size), so this covers either with room to spare — and it is one read
/// rather than one per field, which is what a transport charges for.
const HEADER_PROBE_BYTES: usize = 64;

#[cfg(test)]
/// Walk the object header at `offset`, returning its messages.
///
/// `offset_size` / `length_size` are the superblock's "size of offsets" and
/// "size of lengths" — needed to read continuation-message addresses/lengths.
///
/// Reads through [`ByteSource`] (#682): the header prefix, then one read per
/// header chunk. A header is a chain of dependent reads by construction — the
/// address of chunk *N+1* lives inside chunk *N* — so there is no plan to
/// prefetch here, which is what [ADR-0005] records about HDF5 and why the
/// per-file traversal memo exists (#414).
///
/// [ADR-0005]: https://github.com/openfieldglass/fieldglass/blob/master/docs/decisions/0005-byte-access-and-the-remote-seam.md
pub(crate) fn walk<S: ByteSource + ?Sized>(
    source: &S,
    offset: u64,
    offset_size: u8,
    length_size: u8,
) -> Result<ObjectHeader, FieldglassError> {
    walk_chunks(source, offset, offset_size, length_size).map(|(header, _)| header)
}

/// The file ranges an object header was read from: chunk 0, prefix included,
/// then each continuation chunk, as `(start, length)`.
///
/// A whole-file listing claims them, so that two headers naming one chunk are
/// refused rather than read once per header (#921).
pub(crate) type HeaderChunks = Vec<(u64, u64)>;

/// [`walk`], also returning the [`HeaderChunks`] the header occupies.
pub(crate) fn walk_chunks<S: ByteSource + ?Sized>(
    source: &S,
    offset: u64,
    offset_size: u8,
    length_size: u8,
) -> Result<(ObjectHeader, HeaderChunks), FieldglassError> {
    walk_chunks_checked(source, offset, offset_size, length_size, &mut |_, _| Ok(()))
}

/// What a walk asks before it reads a chunk: the chunk's start and length,
/// refused by an error.
pub(crate) type BeforeRead<'a> = dyn FnMut(u64, u64) -> Result<(), FieldglassError> + 'a;

/// [`walk_chunks`], asking `before_read` about each chunk, prefix included,
/// before it is read. A listing refuses there a chunk that lies in a block it
/// has read already, so a header it leaves out for damage cannot have it
/// read that block again (#2403). The 64-byte probe of the prefix is read
/// first, unasked: it is what says how long chunk 0 is.
pub(crate) fn walk_chunks_checked<S: ByteSource + ?Sized>(
    source: &S,
    offset: u64,
    offset_size: u8,
    length_size: u8,
    before_read: &mut BeforeRead<'_>,
) -> Result<(ObjectHeader, HeaderChunks), FieldglassError> {
    let prefix = read_head(source, offset, HEADER_PROBE_BYTES)?;
    let mut chunks = Vec::new();
    let header = if prefix.starts_with(OHDR_SIGNATURE) {
        parse_v2(
            source,
            offset,
            &prefix,
            (offset_size, length_size),
            &mut chunks,
            before_read,
        )
    } else if prefix.first() == Some(&1) {
        parse_v1(
            source,
            offset,
            &prefix,
            (offset_size, length_size),
            &mut chunks,
            before_read,
        )
    } else {
        Err(FieldglassError::Parse(format!(
            "no recognizable object header at offset {offset} (expected v1 prefix or OHDR)"
        )))
    }?;
    Ok((header, chunks))
}

/// Version-1 object header: 12-byte prefix, 4 bytes of padding, then the
/// chunk-0 messages, with continuation messages pointing at bare message runs.
fn parse_v1<S: ByteSource + ?Sized>(
    source: &S,
    start: u64,
    prefix: &[u8],
    (offset_size, length_size): (u8, u8),
    chunks_read: &mut HeaderChunks,
    before_read: &mut BeforeRead<'_>,
) -> Result<ObjectHeader, FieldglassError> {
    // Prefix: version(1) reserved(1) num_messages(2) ref_count(4) size(4) = 12,
    // then 4 bytes of padding so messages begin on an 8-byte boundary.
    let header_size = read_usize_le(prefix, 8, 4)?;
    let messages_start = start
        .checked_add(16)
        .ok_or_else(|| FieldglassError::Parse("v1 object header offset overflow".into()))?;

    let mut messages = Vec::new();
    let mut queue: VecDeque<(u64, u64)> = VecDeque::new();
    queue.push_back((messages_start, header_size as u64));
    // The prefix and every message run, so a continuation that names one
    // already followed, or overlaps one, is refused rather than read again.
    let mut claimed = ClaimedRanges::default();
    let header_len = (header_size as u64).saturating_add(16);
    within_file(source, start, header_len, "object header")?;
    claimed.claim(start, header_len, "object header")?;
    chunks_read.push((start, header_len));
    // Chunk 0 is charged here with its prefix; each continuation as it is
    // reached below.
    let mut header_bytes = 0u64;
    charge_metadata(&mut header_bytes, header_len, HEADER_BYTES)?;
    // Chunk 0's messages are read as the first run below.
    before_read(start, header_len)?;

    let mut chunks = 0usize;
    while let Some((run_start, run_len)) = queue.pop_front() {
        chunks += 1;
        if chunks > MAX_CHUNKS {
            return Err(past_limit(CHUNKS, MAX_CHUNKS as u64));
        }
        // The first run is chunk 0's messages, claimed with the prefix above.
        if chunks > 1 {
            within_file(
                source,
                run_start,
                run_len,
                "object-header continuation chunk",
            )?;
            claimed.claim(run_start, run_len, "object-header continuation chunk")?;
            chunks_read.push((run_start, run_len));
            charge_metadata(&mut header_bytes, run_len, HEADER_BYTES)?;
            before_read(run_start, run_len)?;
        }
        // Narrowed only once charged, so a length past the cap is refused as
        // too large on every target, not as one a 32-bit `usize` cannot hold.
        let run_len = checked_usize(run_len, "HDF5 length or offset")?;
        // One read for the whole run, then a purely local parse of it.
        let run = read_at(source, run_start, run_len)?;
        let mut pos = 0usize;
        // Each message header is 8 bytes; stop when a header no longer fits.
        while pos + 8 <= run_len {
            let msg_type = read_uint_le(&run, pos, 2)? as u16;
            let data_size = read_usize_le(&run, pos + 2, 2)?;
            let flags = run[pos + 4];
            let body_start = pos + 8;
            let body_end = body_start
                .checked_add(data_size)
                .filter(|&e| e <= run_len)
                .ok_or_else(|| {
                    FieldglassError::Parse(format!(
                        "v1 header message data ({counted_a}) overruns its chunk",
                        counted_a = counted(data_size, "byte")
                    ))
                })?;
            refuse_unshareable(msg_type, flags)?;
            if msg_type == MSG_CONTINUATION {
                enqueue_continuation(
                    &run[body_start..body_end],
                    offset_size,
                    length_size,
                    &mut queue,
                )?;
            }
            push_message(&mut messages, msg_type, flags, &run[body_start..body_end])?;
            pos = body_end;
        }
    }

    Ok(ObjectHeader {
        version: 1,
        messages,
    })
}

/// Version-2 object header: `OHDR` signature, flag-driven field widths, then
/// chunk-0 messages followed by a lookup3 checksum. Continuation messages point
/// at `OCHK` chunks that carry their own signature and checksum.
fn parse_v2<S: ByteSource + ?Sized>(
    source: &S,
    start: u64,
    prefix: &[u8],
    (offset_size, length_size): (u8, u8),
    chunks_read: &mut HeaderChunks,
    before_read: &mut BeforeRead<'_>,
) -> Result<ObjectHeader, FieldglassError> {
    // OHDR(4) version(1) flags(1), then optional time/phase-change fields.
    // The signature was matched by the caller; only version 2 is defined.
    let version = *prefix
        .get(4)
        .ok_or_else(|| FieldglassError::Parse("truncated v2 object header".into()))?;
    // HDF5 file format specification 4.0, IV.A.1.b "Version 2 Data Object
    // Header Prefix": the `OHDR` signature goes with version 2. A lower
    // number cannot follow the signature, and a higher one may be a newer
    // edition.
    if version != 2 {
        return Err(super::version_out_of_range(
            "version 2 object header",
            version,
            2,
            2,
        ));
    }
    let flags = *prefix
        .get(5)
        .ok_or_else(|| FieldglassError::Parse("truncated v2 object header".into()))?;
    // Every position here is relative to the start of the header, so the whole
    // of chunk 0 can be taken in one read below and indexed locally.
    let mut pos = 6usize;
    if flags & 0x20 != 0 {
        pos += 16; // access/modification/change/birth times
    }
    if flags & 0x10 != 0 {
        pos += 4; // max-compact / min-dense attribute phase-change values
    }
    // Bits 0-1 select the width of the "size of chunk 0" field: 1, 2, 4, or 8.
    let size_width = 1usize << (flags & 0x03);
    let chunk0_size = read_uint_le(prefix, pos, size_width)?;
    pos += size_width;

    let track_creation_order = flags & 0x04 != 0;

    let mut messages = Vec::new();
    let mut queue: VecDeque<(u64, u64)> = VecDeque::new();

    // Chunk 0 is the prefix, the messages, and a 4-byte checksum over
    // everything before it. One read covers all three.
    let image_len = (pos as u64)
        .checked_add(chunk0_size)
        .and_then(|n| n.checked_add(4))
        .ok_or_else(|| FieldglassError::Parse("v2 chunk-0 size overflow".into()))?;
    // In the file, then charged before it is narrowed, as for a continuation
    // below.
    within_file(source, start, image_len, "object header")?;
    let mut header_bytes = 0u64;
    charge_metadata(&mut header_bytes, image_len, HEADER_BYTES)?;
    before_read(start, image_len)?;
    let image_len = checked_usize(image_len, "HDF5 length or offset")?;
    let checksum_at = image_len - 4;
    let image = read_at(source, start, image_len)?;
    verify_checksum(&image, checksum_at)?;
    // The flags and the size of chunk 0 were read from the prefix, an earlier
    // request than the image the checksum covers. A source whose bytes
    // changed between the two would have them frame messages the checksum
    // never vouched for, so they must be the image's own (#2494).
    if image.get(..pos) != prefix.get(..pos) {
        return Err(FieldglassError::Parse(format!(
            "the object header at {start} changed between two reads of it: its prefix \
             differs from the start of the chunk its checksum covers"
        )));
    }
    // Chunk 0 and every continuation, so one named twice, or overlapping
    // another, is refused rather than read again. A v2 `OCHK` checksum covers
    // only its own bytes, so a chunk that continues to itself still verifies.
    let mut claimed = ClaimedRanges::default();
    claimed.claim(start, image_len as u64, "object header")?;
    chunks_read.push((start, image_len as u64));
    parse_v2_run(
        &image[pos..checksum_at],
        track_creation_order,
        offset_size,
        length_size,
        &mut messages,
        &mut queue,
    )?;

    // Chunk 0 is counted, as in a version-1 header, so both versions follow
    // the same [`MAX_CHUNKS`] chunks in all.
    let mut chunks = 1usize;
    while let Some((chunk_start, chunk_len)) = queue.pop_front() {
        chunks += 1;
        if chunks > MAX_CHUNKS {
            return Err(past_limit(CHUNKS, MAX_CHUNKS as u64));
        }
        within_file(
            source,
            chunk_start,
            chunk_len,
            "object-header continuation chunk",
        )?;
        claimed.claim(chunk_start, chunk_len, "object-header continuation chunk")?;
        chunks_read.push((chunk_start, chunk_len));
        charge_metadata(&mut header_bytes, chunk_len, HEADER_BYTES)?;
        before_read(chunk_start, chunk_len)?;
        let chunk_len = checked_usize(chunk_len, "HDF5 length or offset")?;
        // OCHK(4) + messages + checksum(4): at least 8 bytes of framing.
        if chunk_len < 8 {
            return Err(FieldglassError::Parse(
                "v2 continuation chunk too small for OCHK framing".into(),
            ));
        }
        // One read for the whole chunk, which is also what bounds the address
        // arithmetic below: a malformed continuation pointer fails here.
        let chunk = read_at(source, chunk_start, chunk_len)?;
        if !chunk.starts_with(OCHK_SIGNATURE) {
            return Err(FieldglassError::Parse(
                "v2 continuation chunk missing OCHK signature".into(),
            ));
        }
        verify_checksum(&chunk, chunk_len - 4)?;
        parse_v2_run(
            &chunk[4..chunk_len - 4],
            track_creation_order,
            offset_size,
            length_size,
            &mut messages,
            &mut queue,
        )?;
    }

    Ok(ObjectHeader {
        version: 2,
        messages,
    })
}

/// Parse a run of version-2 messages out of a chunk image already read.
fn parse_v2_run(
    run: &[u8],
    track_creation_order: bool,
    offset_size: u8,
    length_size: u8,
    messages: &mut Vec<HeaderMessage>,
    queue: &mut VecDeque<(u64, u64)>,
) -> Result<(), FieldglassError> {
    let run_len = run.len();
    // Header is type(1) size(2) flags(1), plus a 2-byte creation order when the
    // header tracks it.
    let header_len = if track_creation_order { 6 } else { 4 };
    let mut pos = 0usize;
    // Trailing bytes too small to hold a message header are a permitted gap.
    while pos + header_len <= run_len {
        let msg_type = run[pos] as u16;
        let data_size = read_usize_le(run, pos + 1, 2)?;
        let flags = run[pos + 3];
        let body_start = pos + header_len;
        let body_end = body_start
            .checked_add(data_size)
            .filter(|&e| e <= run_len)
            .ok_or_else(|| {
                FieldglassError::Parse(format!(
                    "v2 header message data ({counted_a}) overruns its chunk",
                    counted_a = counted(data_size, "byte")
                ))
            })?;
        refuse_unshareable(msg_type, flags)?;
        if msg_type == MSG_CONTINUATION {
            enqueue_continuation(&run[body_start..body_end], offset_size, length_size, queue)?;
        }
        push_message(messages, msg_type, flags, &run[body_start..body_end])?;
        pos = body_end;
    }
    Ok(())
}

/// Read a continuation message body — `address` then `length`, sized by the
/// superblock — and enqueue the chunk it points at.
fn enqueue_continuation(
    body: &[u8],
    offset_size: u8,
    length_size: u8,
    queue: &mut VecDeque<(u64, u64)>,
) -> Result<(), FieldglassError> {
    let osize = offset_size as usize;
    let lsize = length_size as usize;
    if body.len() < osize + lsize {
        return Err(FieldglassError::Parse(
            "continuation message too small for address + length".into(),
        ));
    }
    let address = read_uint_le(body, 0, osize)?;
    let length = read_uint_le(body, osize, lsize)?;
    // All ones at Size of Offsets, not only the 8-byte form (#922).
    if is_undefined_address(address, offset_size) {
        return Err(FieldglassError::Parse("undefined HDF5 address".into()));
    }
    queue.push_back((address, length));
    Ok(())
}

/// Refuse a message the header flags as shared (flag bit 1) when its type is
/// one the format defines as never shared (#2290). HDF5 file format
/// specification 3.0, III.I: "The types of messages that can be shared are:
/// Dataspace, Datatype, Fill Value, Filter Pipeline and Attribute". libhdf5
/// shares the old fill value message (`0x0004`) too, and refuses the header
/// over any other ("message of unshareable class flagged as shareable").
/// A type the format does not define is left alone, as the reader ignores
/// such a message.
fn refuse_unshareable(msg_type: u16, flags: u8) -> Result<(), FieldglassError> {
    if flags & MSG_FLAG_SHARED == 0
        || SHAREABLE_TYPES.contains(&msg_type)
        || msg_type > LAST_DEFINED_TYPE
    {
        return Ok(());
    }
    Err(FieldglassError::Parse(format!(
        "HDF5 header message of type {msg_type:#06x} is flagged as shared, which the \
         format allows only for dataspace, datatype, fill value, filter pipeline and \
         attribute messages"
    )))
}

/// Append a message to a header, enforcing [`MAX_MESSAGES`].
fn push_message(
    messages: &mut Vec<HeaderMessage>,
    msg_type: u16,
    flags: u8,
    body: &[u8],
) -> Result<(), FieldglassError> {
    if messages.len() >= MAX_MESSAGES {
        return Err(past_limit(MESSAGES, MAX_MESSAGES as u64));
    }
    messages.push(HeaderMessage {
        msg_type,
        flags,
        body: body.to_vec(),
    });
    Ok(())
}

/// Verify the 4-byte little-endian lookup3 checksum a chunk stores at
/// `checksum_at`, against everything in the chunk before it.
///
/// Takes the chunk image rather than the file: the read that fetched the chunk
/// covered the checksum too, so re-reading it would be a second round trip for
/// bytes already in hand.
fn verify_checksum(image: &[u8], checksum_at: usize) -> Result<(), FieldglassError> {
    verify_lookup3(image, checksum_at, "object-header chunk")
}

/// Verify the 4-byte little-endian lookup3 checksum the structure `what`
/// stores at `checksum_at` of `image`, against everything before it: a
/// mismatch, or an image too short to hold the checksum, is damage.
pub(crate) fn verify_lookup3(
    image: &[u8],
    checksum_at: usize,
    what: &str,
) -> Result<(), FieldglassError> {
    let region = slice(image, 0, checksum_at)?;
    let stored = read_uint_le(image, checksum_at, 4)? as u32;
    let computed = checksum_lookup3(region);
    if stored != computed {
        return Err(FieldglassError::Parse(format!(
            "{what} checksum mismatch (stored {stored:#010x}, computed {computed:#010x})"
        )));
    }
    Ok(())
}

/// Bob Jenkins' `lookup3` `hashlittle` with `initval = 0` — the function HDF5
/// uses for metadata checksums (`H5_checksum_lookup3`). Shared with the group
/// reader, which checksums B-tree v2 and fractal-heap blocks.
pub(crate) fn checksum_lookup3(data: &[u8]) -> u32 {
    fn rot(x: u32, k: u32) -> u32 {
        x.rotate_left(k)
    }
    fn mix(a: &mut u32, b: &mut u32, c: &mut u32) {
        *a = a.wrapping_sub(*c);
        *a ^= rot(*c, 4);
        *c = c.wrapping_add(*b);
        *b = b.wrapping_sub(*a);
        *b ^= rot(*a, 6);
        *a = a.wrapping_add(*c);
        *c = c.wrapping_sub(*b);
        *c ^= rot(*b, 8);
        *b = b.wrapping_add(*a);
        *a = a.wrapping_sub(*c);
        *a ^= rot(*c, 16);
        *c = c.wrapping_add(*b);
        *b = b.wrapping_sub(*a);
        *b ^= rot(*a, 19);
        *a = a.wrapping_add(*c);
        *c = c.wrapping_sub(*b);
        *c ^= rot(*b, 4);
        *b = b.wrapping_add(*a);
    }
    fn final_mix(a: &mut u32, b: &mut u32, c: &mut u32) {
        *c ^= *b;
        *c = c.wrapping_sub(rot(*b, 14));
        *a ^= *c;
        *a = a.wrapping_sub(rot(*c, 11));
        *b ^= *a;
        *b = b.wrapping_sub(rot(*a, 25));
        *c ^= *b;
        *c = c.wrapping_sub(rot(*b, 16));
        *a ^= *c;
        *a = a.wrapping_sub(rot(*c, 4));
        *b ^= *a;
        *b = b.wrapping_sub(rot(*a, 14));
        *c ^= *b;
        *c = c.wrapping_sub(rot(*b, 24));
    }

    // libhdf5 seeds the hash with a 32-bit length, so the truncation here is
    // the reference behavior rather than a lapse: a longer input has to fold
    // its length the same way or the checksums stop matching.
    let mut a = 0xdead_beefu32.wrapping_add(data.len() as u32);
    let (mut b, mut c) = (a, a);

    // Mirror the reference `while (length > 12)`: every full block *except* the
    // final 1..=12 bytes is mixed here; the rest go through the tail. This is
    // why an exact multiple of 12 still routes its last block to the tail.
    let mut i = 0;
    while data.len() - i > 12 {
        let blk = &data[i..i + 12];
        a = a.wrapping_add(u32::from_le_bytes([blk[0], blk[1], blk[2], blk[3]]));
        b = b.wrapping_add(u32::from_le_bytes([blk[4], blk[5], blk[6], blk[7]]));
        c = c.wrapping_add(u32::from_le_bytes([blk[8], blk[9], blk[10], blk[11]]));
        mix(&mut a, &mut b, &mut c);
        i += 12;
    }

    let tail = &data[i..];
    if tail.is_empty() {
        return c;
    }
    let g = |i: usize| tail[i] as u32;
    if tail.len() >= 12 {
        c = c.wrapping_add(g(11) << 24);
    }
    if tail.len() >= 11 {
        c = c.wrapping_add(g(10) << 16);
    }
    if tail.len() >= 10 {
        c = c.wrapping_add(g(9) << 8);
    }
    if tail.len() >= 9 {
        c = c.wrapping_add(g(8));
    }
    if tail.len() >= 8 {
        b = b.wrapping_add(g(7) << 24);
    }
    if tail.len() >= 7 {
        b = b.wrapping_add(g(6) << 16);
    }
    if tail.len() >= 6 {
        b = b.wrapping_add(g(5) << 8);
    }
    if tail.len() >= 5 {
        b = b.wrapping_add(g(4));
    }
    if tail.len() >= 4 {
        a = a.wrapping_add(g(3) << 24);
    }
    if tail.len() >= 3 {
        a = a.wrapping_add(g(2) << 16);
    }
    if tail.len() >= 2 {
        a = a.wrapping_add(g(1) << 8);
    }
    a = a.wrapping_add(g(0));
    final_mix(&mut a, &mut b, &mut c);
    c
}

/// Read a little-endian unsigned integer of `width` bytes (1..=8) at `at`.
pub(crate) fn read_uint_le(bytes: &[u8], at: usize, width: usize) -> Result<u64, FieldglassError> {
    if width == 0 || width > 8 {
        return Err(FieldglassError::Parse(format!(
            "unsupported integer width {width}"
        )));
    }
    let region = slice(bytes, at, width)?;
    let mut value = 0u64;
    for (i, &byte) in region.iter().enumerate() {
        value |= (byte as u64) << (8 * i);
    }
    Ok(value)
}

/// Read a little-endian unsigned integer of `width` bytes (1..=8) at `at` and
/// narrow it to `usize`. The narrowing is checked rather than a cast, so a
/// length or offset a 32-bit target cannot address fails the parse instead of
/// wrapping into one it can — see [`fieldglass_core::bytes::checked_usize`].
pub(crate) fn read_usize_le(
    bytes: &[u8],
    at: usize,
    width: usize,
) -> Result<usize, FieldglassError> {
    checked_usize(read_uint_le(bytes, at, width)?, "HDF5 length or offset")
}

/// Whether an address field is the HDF5 "undefined address" sentinel (all ones)
/// in a field `osize` bytes wide. Marks an object (heap, B-tree, contiguous data,
/// chunk) whose storage has not been allocated.
pub(crate) fn is_undefined_address(address: u64, osize: u8) -> bool {
    address == all_ones(osize)
}

/// The value with every bit set in a field `width` bytes wide: HDF5's encoding
/// of an undefined address (at Size of Offsets) and of `H5S_UNLIMITED` (at Size
/// of Lengths). A width of 8 or more saturates at `u64::MAX`; a width of 0 is 0.
pub(crate) fn all_ones(width: u8) -> u64 {
    if width >= 8 {
        u64::MAX
    } else {
        (1u64 << (8 * u32::from(width))) - 1
    }
}

/// Bounds-checked slice of `len` bytes at `at`.
fn slice(bytes: &[u8], at: usize, len: usize) -> Result<&[u8], FieldglassError> {
    let end = at
        .checked_add(len)
        .ok_or_else(|| FieldglassError::Parse("offset + length overflow".into()))?;
    bytes.get(at..end).ok_or_else(|| {
        FieldglassError::Parse(format!(
            "read of {counted_a} at {at} runs past end of the {counted_b} in hand",
            counted_a = counted(len, "byte"),
            counted_b = counted(bytes.len(), "byte")
        ))
    })
}

#[cfg(test)]
mod tests {
    /// An `OHDR` header is version 2 (IV.A.1.b). A lower number cannot follow
    /// the signature, so it is damage; a higher one may be a newer edition
    /// (#1061).
    #[test]
    fn a_v2_object_header_version_follows_the_specification() {
        let header = |v: u8| {
            let mut b = b"OHDR".to_vec();
            b.push(v);
            b.extend_from_slice(&[0u8; 59]);
            super::walk(&b, 0, 8, 8).unwrap_err()
        };
        for v in [0u8, 1] {
            assert!(matches!(header(v), super::FieldglassError::Parse(_)), "{v}");
        }
        for v in [3u8, 255] {
            assert!(
                matches!(header(v), super::FieldglassError::UnsupportedSection(_)),
                "{v}"
            );
        }
    }

    #[test]
    fn all_ones_at_each_width() {
        use super::all_ones;
        assert_eq!(all_ones(0), 0);
        assert_eq!(all_ones(1), 0xFF);
        assert_eq!(all_ones(2), 0xFFFF);
        assert_eq!(all_ones(4), 0xFFFF_FFFF);
        assert_eq!(all_ones(7), 0x00FF_FFFF_FFFF_FFFF);
        assert_eq!(all_ones(8), u64::MAX);
        assert_eq!(all_ones(9), u64::MAX);
        assert_eq!(all_ones(255), u64::MAX);
    }

    use super::*;

    #[test]
    fn continuation_to_an_undefined_address_is_refused_at_any_offset_size() {
        // An undefined address is all ones at Size of Offsets, so with 4-byte
        // offsets it is 0xFFFF_FFFF, not u64::MAX (#922).
        for (o, l) in [(4u8, 8u8), (8, 4), (8, 8)] {
            let mut body = vec![0xFF; usize::from(o)];
            body.extend_from_slice(&64u64.to_le_bytes()[..usize::from(l)]);
            let mut queue = VecDeque::new();
            let err = enqueue_continuation(&body, o, l, &mut queue).unwrap_err();
            assert!(
                err.to_string().contains("undefined HDF5 address"),
                "sizes ({o}, {l}): {err}"
            );
            assert!(queue.is_empty());
        }
    }

    /// Append a v1 message (8-byte header + padded data) to `buf`.
    fn push_v1(buf: &mut Vec<u8>, msg_type: u16, data: &[u8]) {
        buf.extend_from_slice(&msg_type.to_le_bytes());
        buf.extend_from_slice(&(data.len() as u16).to_le_bytes());
        buf.push(0); // flags
        buf.extend_from_slice(&[0, 0, 0]); // reserved
        buf.extend_from_slice(data);
    }

    /// Build a v1 object header whose chunk-0 holds `messages`.
    fn v1_header(messages: &[(u16, Vec<u8>)]) -> Vec<u8> {
        let mut body = Vec::new();
        for (t, d) in messages {
            push_v1(&mut body, *t, d);
        }
        let mut buf = Vec::new();
        buf.push(1); // version
        buf.push(0); // reserved
        buf.extend_from_slice(&(messages.len() as u16).to_le_bytes());
        buf.extend_from_slice(&1u32.to_le_bytes()); // ref count
        buf.extend_from_slice(&(body.len() as u32).to_le_bytes()); // header size
        buf.extend_from_slice(&[0, 0, 0, 0]); // alignment padding
        buf.extend_from_slice(&body);
        buf
    }

    /// Build a v2 object header (flags 0) whose chunk-0 holds `messages`, with a
    /// valid trailing checksum.
    fn v2_header(messages: &[(u16, Vec<u8>)]) -> Vec<u8> {
        let mut body = Vec::new();
        for (t, d) in messages {
            body.push(*t as u8);
            body.extend_from_slice(&(d.len() as u16).to_le_bytes());
            body.push(0); // flags
            body.extend_from_slice(d);
        }
        let mut buf = Vec::new();
        buf.extend_from_slice(OHDR_SIGNATURE);
        buf.push(2); // version
        buf.push(0); // flags: 1-byte chunk size, no times/creation-order
        buf.push(body.len() as u8); // size of chunk 0
        buf.extend_from_slice(&body);
        let checksum = checksum_lookup3(&buf);
        buf.extend_from_slice(&checksum.to_le_bytes());
        buf
    }

    /// A version-2 header with times and phase-change values (flags 0x30) and
    /// a 1-byte chunk-0 size, read twice: the 64-byte prefix, then chunk 0.
    /// Each version a source could serve on the second read, with any byte of
    /// the prefix changed under a checksum at the first version's length, is
    /// refused as a change between the reads, whichever field the byte is in
    /// (#2494). Unchanged, the header parses.
    #[test]
    fn a_v2_prefix_that_changes_before_chunk_0_is_read_is_refused() {
        use std::borrow::Cow;
        use std::sync::atomic::{AtomicUsize, Ordering};

        /// `first` for the first read, `then` for every read after it.
        struct Changes {
            first: Vec<u8>,
            then: Vec<u8>,
            reads: AtomicUsize,
        }
        impl ByteSource for Changes {
            fn size(&self) -> u64 {
                self.first.len() as u64
            }
            fn read(
                &self,
                range: fieldglass_core::bytes::ByteRange,
            ) -> Result<Cow<'_, [u8]>, FieldglassError> {
                let bytes = if self.reads.fetch_add(1, Ordering::Relaxed) == 0 {
                    &self.first
                } else {
                    &self.then
                };
                bytes.as_slice().read(range)
            }
        }

        // Signature, version, flags; four times (16); max compact and min
        // dense (4); chunk-0 size (1); one NIL message of 4 bytes; checksum;
        // padding so the prefix read is 64 bytes.
        const TIME: usize = 10;
        const PHASE: usize = 23;
        const SIZE: usize = 26;
        let mut header = OHDR_SIGNATURE.to_vec();
        header.extend_from_slice(&[2, 0x30]);
        header.extend((0..16u8).map(|i| i + 1));
        header.extend_from_slice(&[8, 0, 6, 0]);
        let body = [0u8, 4, 0, 0, 0, 0, 0, 0];
        header.push(body.len() as u8);
        assert_eq!(header.len(), SIZE + 1);
        header.extend_from_slice(&body);
        let checksum_at = header.len();
        let sum = checksum_lookup3(&header);
        header.extend_from_slice(&sum.to_le_bytes());
        header.resize(64, 0);

        let walked = |then: Vec<u8>| {
            let source = Changes {
                first: header.clone(),
                then,
                reads: AtomicUsize::new(0),
            };
            walk(&source, 0, 8, 8)
        };
        assert!(walked(header.clone()).is_ok(), "the header as written");
        for (what, at) in [
            ("time", TIME),
            ("phase change", PHASE),
            ("chunk-0 size", SIZE),
        ] {
            let mut then = header.clone();
            then[at] = then[at].wrapping_sub(1);
            let sum = checksum_lookup3(&then[..checksum_at]);
            then[checksum_at..checksum_at + 4].copy_from_slice(&sum.to_le_bytes());
            let err = walked(then).unwrap_err();
            assert!(
                matches!(&err, FieldglassError::Parse(m) if m.contains("changed between two reads")),
                "{what}: {err:?}"
            );
        }
    }

    /// Build a v2 `OCHK` continuation chunk: signature + messages + checksum.
    fn ochk_chunk(messages: &[(u16, Vec<u8>)]) -> Vec<u8> {
        let mut buf = Vec::new();
        buf.extend_from_slice(OCHK_SIGNATURE);
        for (t, d) in messages {
            buf.push(*t as u8);
            buf.extend_from_slice(&(d.len() as u16).to_le_bytes());
            buf.push(0); // flags
            buf.extend_from_slice(d);
        }
        let checksum = checksum_lookup3(&buf);
        buf.extend_from_slice(&checksum.to_le_bytes());
        buf
    }

    fn walks_v1_chunk0_messages_flagged(
        messages: &[(u16, u8)],
    ) -> Result<ObjectHeader, FieldglassError> {
        let mut bytes = v1_header(
            &messages
                .iter()
                .map(|&(t, _)| (t, vec![0u8; 16]))
                .collect::<Vec<_>>(),
        );
        // Each message header's flags byte, 16 + 4 + 24 * i in.
        for (i, &(_, flags)) in messages.iter().enumerate() {
            bytes[16 + 4 + 24 * i] = flags;
        }
        walk(&bytes[..], 0, 8, 8)
    }

    /// The shared flag on a type the format never shares is damage, and the
    /// header is refused; on a shareable type, or one the format does not
    /// define, it is not (#2290).
    #[test]
    fn the_shared_flag_is_refused_on_a_type_never_shared() {
        for msg_type in [
            0x0001u16, 0x0003, 0x0004, 0x0005, 0x000B, 0x000C, 0x0019, 0x00ff,
        ] {
            assert!(
                walks_v1_chunk0_messages_flagged(&[(msg_type, MSG_FLAG_SHARED)]).is_ok(),
                "{msg_type:#x}"
            );
        }
        for msg_type in [
            0x0000u16, 0x0002, 0x0006, 0x0008, 0x0011, 0x0015, 0x0017, 0x0018,
        ] {
            let err = walks_v1_chunk0_messages_flagged(&[(msg_type, MSG_FLAG_SHARED | 0x01)])
                .unwrap_err();
            assert!(
                matches!(&err, FieldglassError::Parse(m) if m.contains("flagged as shared")),
                "{msg_type:#x}: {err:?}"
            );
            // Without the flag, the same message is fine.
            assert!(walks_v1_chunk0_messages_flagged(&[(msg_type, 0x01)]).is_ok());
        }
        // A continuation flagged as shared is refused before it is followed.
        let err =
            walks_v1_chunk0_messages_flagged(&[(MSG_CONTINUATION, MSG_FLAG_SHARED)]).unwrap_err();
        assert!(matches!(&err, FieldglassError::Parse(m) if m.contains("flagged as shared")));
    }

    #[test]
    fn walks_v1_chunk0_messages() {
        let bytes = v1_header(&[(0x0011, vec![1, 2, 3, 4, 5, 6, 7, 8]), (0x000c, vec![9; 8])]);
        let oh = walk(&bytes, 0, 8, 8).unwrap();
        assert_eq!(oh.version, 1);
        let types: Vec<u16> = oh.messages.iter().map(|m| m.msg_type).collect();
        assert_eq!(types, vec![0x0011, 0x000c]);
        assert_eq!(oh.messages[0].body, vec![1, 2, 3, 4, 5, 6, 7, 8]);
    }

    #[test]
    fn follows_v1_continuation() {
        // Chunk 0 is a single continuation pointing past the header bytes.
        let tail = v1_header(&[(0x0011, vec![0xAA; 8])]);
        // Continuation body: address (8) + length (8) of the message run.
        let cont_addr = 64u64; // where we'll place the run below
        let cont_len = 16u64; // one 8-byte header + 8-byte body
        let mut cont_body = Vec::new();
        cont_body.extend_from_slice(&cont_addr.to_le_bytes());
        cont_body.extend_from_slice(&cont_len.to_le_bytes());
        let header = v1_header(&[(MSG_CONTINUATION, cont_body)]);

        let mut bytes = header.clone();
        bytes.resize(cont_addr as usize, 0);
        // The run: one Symbol Table message with an 8-byte body.
        push_v1(&mut bytes, 0x0011, &[0xAA; 8]);
        let _ = tail;

        let oh = walk(&bytes, 0, 8, 8).unwrap();
        let types: Vec<u16> = oh.messages.iter().map(|m| m.msg_type).collect();
        assert_eq!(types, vec![MSG_CONTINUATION, 0x0011]);
    }

    /// A continuation message body: `address` then `length`, 8 bytes each.
    fn cont(address: u64, length: u64) -> Vec<u8> {
        let mut body = address.to_le_bytes().to_vec();
        body.extend_from_slice(&length.to_le_bytes());
        body
    }

    /// Reads that start at `at`, through a recording source.
    fn reads_at(source: &fieldglass_core::testing::Recording<&[u8]>, at: u64) -> usize {
        source.reads().iter().filter(|r| r.start == at).count()
    }

    /// A v1 continuation chunk that continues to itself is read once and then
    /// refused (#895): it used to be read 4,096 times, each copy of its
    /// messages kept, and a 983 KB file peaked at 3.9 GB.
    #[test]
    fn a_v1_continuation_back_to_itself_is_read_once() {
        // Chunk 0 continues to a 24-byte run at 64 (one 8-byte message header
        // and a 16-byte continuation body), which continues to itself.
        let mut bytes = v1_header(&[(MSG_CONTINUATION, cont(64, 24))]);
        bytes.resize(64, 0);
        push_v1(&mut bytes, MSG_CONTINUATION, &cont(64, 24));
        let source = fieldglass_core::testing::Recording::new(bytes.as_slice());
        let err = walk(&source, 0, 8, 8).expect_err("a loop");
        assert!(
            err.to_string().contains("overlaps one already read"),
            "{err}"
        );
        assert_eq!(reads_at(&source, 64), 1, "the chunk is read once");

        // A continuation into the middle of one already read is refused too:
        // distinct addresses, the same bytes.
        let mut bytes = v1_header(&[(MSG_CONTINUATION, cont(64, 24))]);
        bytes.resize(64, 0);
        push_v1(&mut bytes, MSG_CONTINUATION, &cont(72, 24));
        bytes.resize(96, 0);
        let err = walk(bytes.as_slice(), 0, 8, 8).expect_err("an overlap");
        assert!(
            err.to_string().contains("overlaps one already read"),
            "{err}"
        );
    }

    /// A v2 `OCHK` chunk that continues to itself still verifies, since its
    /// checksum covers only its own bytes, and is read once and then refused.
    #[test]
    fn a_v2_ochk_back_to_itself_is_read_once() {
        let header_len = v2_header(&[(MSG_CONTINUATION, vec![0u8; 16])]).len() as u64;
        // OCHK(4) + one message (4-byte header + 16-byte body) + checksum(4).
        let ochk_len = 28u64;
        let ochk = ochk_chunk(&[(MSG_CONTINUATION, cont(header_len, ochk_len))]);
        assert_eq!(ochk.len() as u64, ochk_len);
        let mut bytes = v2_header(&[(MSG_CONTINUATION, cont(header_len, ochk_len))]);
        bytes.extend_from_slice(&ochk);
        let source = fieldglass_core::testing::Recording::new(bytes.as_slice());
        let err = walk(&source, 0, 8, 8).expect_err("a loop");
        assert!(
            err.to_string().contains("overlaps one already read"),
            "{err}"
        );
        assert_eq!(reads_at(&source, header_len), 1, "the chunk is read once");
    }

    /// Whether `got` is the [`past_limit`] refusal for `what` at `limit`.
    fn is_limit<T>(got: &Result<T, FieldglassError>, what: &str, limit: usize) -> bool {
        matches!(
            got,
            Err(FieldglassError::Array(
                fieldglass_core::array::ArrayError::ListingMayBeTooLarge { what: w, limit: l, .. }
            )) if *w == what && *l == limit as u64
        )
    }

    /// A version-1 header of chunk 0 and `n` continuation chunks of 24
    /// bytes, each holding one continuation to the next, the last a NIL.
    fn v1_chain(n: usize) -> Vec<u8> {
        let first = v1_header(&[(MSG_CONTINUATION, cont(64, 24))]).len();
        assert!(first <= 64);
        let mut bytes = v1_header(&[(MSG_CONTINUATION, cont(64, 24))]);
        bytes.resize(64, 0);
        for i in 0..n {
            if i + 1 == n {
                push_v1(&mut bytes, 0x0000, &[0; 16]);
            } else {
                push_v1(
                    &mut bytes,
                    MSG_CONTINUATION,
                    &cont(64 + 24 * (i as u64 + 1), 24),
                );
            }
        }
        bytes
    }

    /// A header of more chunks than the 4,096 this reader follows is past
    /// its limit, not damaged: libhdf5 adds a chunk each time a message no
    /// longer fits, and reads 5,000 (#2489). 4,096 chunks, chunk 0
    /// included, are read, in both versions.
    #[test]
    fn chunks_past_this_readers_limit_are_a_limit() {
        assert_eq!(walk(&v1_chain(4095), 0, 8, 8).unwrap().messages.len(), 4096);
        assert!(is_limit(
            &walk(&v1_chain(4096), 0, 8, 8),
            CHUNKS,
            MAX_CHUNKS
        ));

        // Version 2: chunk 0, then `n` OCHK chunks of one continuation each.
        let v2_chain = |n: usize| {
            let ochk_len = 28u64;
            let start = v2_header(&[(MSG_CONTINUATION, vec![0u8; 16])]).len() as u64;
            let mut bytes = v2_header(&[(MSG_CONTINUATION, cont(start, ochk_len))]);
            for i in 0..n {
                let next = start + ochk_len * (i as u64 + 1);
                let message = if i + 1 == n {
                    (0x0000, vec![0u8; 16])
                } else {
                    (MSG_CONTINUATION, cont(next, ochk_len))
                };
                bytes.extend_from_slice(&ochk_chunk(&[message]));
            }
            bytes
        };
        assert_eq!(walk(&v2_chain(4095), 0, 8, 8).unwrap().messages.len(), 4096);
        assert!(is_limit(
            &walk(&v2_chain(4096), 0, 8, 8),
            CHUNKS,
            MAX_CHUNKS
        ));
    }

    /// A header of more messages than the 65,536 this reader holds is past
    /// its limit, in either version (#2489). A version-1 header's two-byte
    /// count cannot state that many, but libhdf5 writes such a header with
    /// the count wrapped and reads it back, so it is no more damaged than a
    /// version-2 one.
    #[test]
    fn messages_past_this_readers_limit_are_a_limit_in_either_version() {
        // Version 2: chunk 0 continues to one OCHK chunk of `n` NILs.
        let v2 = |n: usize| {
            let start = v2_header(&[(MSG_CONTINUATION, vec![0u8; 16])]).len() as u64;
            let len = (8 + 4 * n) as u64;
            let mut bytes = v2_header(&[(MSG_CONTINUATION, cont(start, len))]);
            bytes.extend_from_slice(&ochk_chunk(&vec![(0x0000, Vec::new()); n]));
            bytes
        };
        assert_eq!(
            walk(&v2(MAX_MESSAGES - 1), 0, 8, 8).unwrap().messages.len(),
            MAX_MESSAGES
        );
        assert!(is_limit(
            &walk(&v2(MAX_MESSAGES), 0, 8, 8),
            MESSAGES,
            MAX_MESSAGES
        ));

        // Version 1, whose two-byte count wraps past 65,535 as libhdf5
        // writes it: the same limit.
        let v1 = |n: usize| v1_header(&vec![(0x0000, Vec::new()); n]);
        assert_eq!(
            walk(&v1(MAX_MESSAGES), 0, 8, 8).unwrap().messages.len(),
            MAX_MESSAGES
        );
        assert!(is_limit(
            &walk(&v1(MAX_MESSAGES + 1), 0, 8, 8),
            MESSAGES,
            MAX_MESSAGES
        ));
    }

    #[test]
    fn walks_v2_with_valid_checksum() {
        let bytes = v2_header(&[(0x0001, vec![1, 2, 3, 4]), (0x0003, vec![5, 6])]);
        let oh = walk(&bytes, 0, 8, 8).unwrap();
        assert_eq!(oh.version, 2);
        let types: Vec<u16> = oh.messages.iter().map(|m| m.msg_type).collect();
        assert_eq!(types, vec![0x0001, 0x0003]);
    }

    #[test]
    fn follows_v2_ochk_continuation() {
        // The continuation body is a fixed 16 bytes (address + length), so a
        // dummy build reveals the header length without hardcoding it.
        let header_len = v2_header(&[(MSG_CONTINUATION, vec![0u8; 16])]).len();
        let ochk = ochk_chunk(&[(0x000c, vec![1, 2, 3, 4])]);

        let mut cont_body = Vec::new();
        cont_body.extend_from_slice(&(header_len as u64).to_le_bytes());
        cont_body.extend_from_slice(&(ochk.len() as u64).to_le_bytes());
        let mut bytes = v2_header(&[(MSG_CONTINUATION, cont_body)]);
        assert_eq!(bytes.len(), header_len);
        bytes.extend_from_slice(&ochk);

        let oh = walk(&bytes, 0, 8, 8).unwrap();
        let types: Vec<u16> = oh.messages.iter().map(|m| m.msg_type).collect();
        assert_eq!(types, vec![MSG_CONTINUATION, 0x000c]);
        assert_eq!(oh.messages[1].body, vec![1, 2, 3, 4]);
    }

    #[test]
    fn rejects_v2_corrupt_checksum() {
        let mut bytes = v2_header(&[(0x0001, vec![1, 2, 3, 4])]);
        let last = bytes.len() - 1;
        bytes[last] ^= 0xFF; // corrupt the checksum
        let err = walk(&bytes, 0, 8, 8).unwrap_err();
        assert!(matches!(err, FieldglassError::Parse(_)));
    }

    #[test]
    fn continuation_past_eof_errors_without_panic() {
        let mut cont_body = Vec::new();
        cont_body.extend_from_slice(&4096u64.to_le_bytes()); // address past EOF
        cont_body.extend_from_slice(&16u64.to_le_bytes());
        let bytes = v1_header(&[(MSG_CONTINUATION, cont_body)]);
        let err = walk(&bytes, 0, 8, 8).unwrap_err();
        assert!(matches!(err, FieldglassError::Parse(_)));
    }

    #[test]
    fn unrecognized_header_errors() {
        let err = walk(&[0xFFu8; 32][..], 0, 8, 8).unwrap_err();
        assert!(matches!(err, FieldglassError::Parse(_)));
    }

    #[test]
    fn lookup3_matches_known_vectors() {
        // Reference values from Bob Jenkins' lookup3.c `hashlittle(key, len, 0)`.
        assert_eq!(checksum_lookup3(b""), 0xdead_beef);
        assert_eq!(
            checksum_lookup3(b"Four score and seven years ago"),
            0x17770551
        );
        // Exact multiples of 12 must route their final block through the tail,
        // not the block loop. Bytes are 0, 1, 2, … .
        let seq: Vec<u8> = (0..24).collect();
        assert_eq!(checksum_lookup3(&seq[..12]), 0x5e4a_a593);
        assert_eq!(checksum_lookup3(&seq[..24]), 0x9c0a_dd53);
    }

    // Moved from `tests/hdf5_object_header.rs` (#1076): the object-header walk
    // is crate-private. It walks the root-group object header of both bundled
    // HDF5 fixtures (issue #37) and pins the message-type sequence the walker
    // produces.
    //
    // The v1 fixture (`libver='earliest'`) exercises **continuation-following**:
    // its chunk 0 holds a single continuation message that points at a second
    // chunk carrying the symbol-table + global-attribute messages. The v2
    // fixture (`libver='v110'`) exercises **`OHDR` checksum verification**: the
    // walk only succeeds if every chunk's Jenkins lookup3 checksum matches the
    // bytes libhdf5 wrote.
    //
    // Message type codes (HDF5 format spec §IV.A.2): `0x0002` Link Info,
    // `0x000A` Group Info, `0x000C` Attribute, `0x0010` Object Header
    // Continuation, `0x0011` Symbol Table, `0x0015` Attribute Info.
    mod root_group {
        use super::super::{ObjectHeader, walk};

        const V1_SYMBOLTABLE: &[u8] = include_bytes!("../../tests/fixtures/hdf5_v1_symboltable.h5");
        const V2_LINKINFO: &[u8] = include_bytes!("../../tests/fixtures/hdf5_v2_linkinfo.h5");

        const MSG_LINK_INFO: u16 = 0x0002;
        const MSG_GROUP_INFO: u16 = 0x000A;
        const MSG_ATTRIBUTE: u16 = 0x000C;
        const MSG_CONTINUATION: u16 = 0x0010;
        const MSG_SYMBOL_TABLE: u16 = 0x0011;
        const MSG_ATTRIBUTE_INFO: u16 = 0x0015;

        fn walk_root(bytes: &[u8]) -> ObjectHeader {
            let reader = crate::NetcdfReader::from_bytes(bytes.to_vec()).expect("recognized HDF5");
            let probe = match reader.backing() {
                crate::NetcdfBacking::Hdf5(p) => p,
                other => panic!("expected HDF5 backing, got {}", other.label()),
            };
            let addr = crate::hdf5::root_group_address(bytes, probe).expect("root group address");
            walk(bytes, addr, probe.offset_size, probe.length_size)
                .expect("walk root object header")
        }

        fn types(oh: &ObjectHeader) -> Vec<u16> {
            oh.messages.iter().map(|m| m.msg_type).collect()
        }

        /// v1 root group: chunk 0 is just a continuation; following it yields the
        /// symbol-table message plus the three global attributes
        /// (scale/title/version).
        #[test]
        fn v1_root_group_messages() {
            let oh = walk_root(V1_SYMBOLTABLE);
            assert_eq!(oh.version, 1);
            assert_eq!(
                types(&oh),
                vec![
                    MSG_CONTINUATION,
                    MSG_SYMBOL_TABLE,
                    MSG_ATTRIBUTE,
                    MSG_ATTRIBUTE,
                    MSG_ATTRIBUTE,
                ],
            );
        }

        /// The v1 continuation message body decodes to the second chunk's address
        /// and length — i.e. continuation-following used real on-disk pointers.
        #[test]
        fn v1_continuation_points_into_the_file() {
            let oh = walk_root(V1_SYMBOLTABLE);
            let cont = &oh.messages[0];
            assert_eq!(cont.msg_type, MSG_CONTINUATION);
            // address (8) + length (8), little-endian, per the 8-byte superblock
            // sizes.
            assert_eq!(cont.body.len(), 16);
            let addr = u64::from_le_bytes(cont.body[0..8].try_into().unwrap());
            let len = u64::from_le_bytes(cont.body[8..16].try_into().unwrap());
            assert!(
                addr as usize + len as usize <= V1_SYMBOLTABLE.len(),
                "continuation chunk lies within the file"
            );
            assert!(len > 0, "continuation chunk is non-empty");
        }

        /// v2 root group: the modern link-info layout. Reaching these messages
        /// means every chunk's lookup3 checksum verified against the
        /// libhdf5-written bytes.
        #[test]
        fn v2_root_group_messages() {
            let oh = walk_root(V2_LINKINFO);
            assert_eq!(oh.version, 2);
            assert_eq!(
                types(&oh),
                vec![
                    MSG_ATTRIBUTE_INFO,
                    MSG_GROUP_INFO,
                    MSG_ATTRIBUTE,
                    MSG_ATTRIBUTE,
                    MSG_ATTRIBUTE,
                    MSG_LINK_INFO,
                ],
            );
        }

        /// Both fixtures carry exactly the three global attributes the oracle
        /// records.
        #[test]
        fn both_fixtures_expose_three_global_attributes() {
            for bytes in [V1_SYMBOLTABLE, V2_LINKINFO] {
                let oh = walk_root(bytes);
                let attrs = types(&oh).iter().filter(|&&t| t == MSG_ATTRIBUTE).count();
                assert_eq!(attrs, 3, "scale + title + version");
            }
        }
    }
}

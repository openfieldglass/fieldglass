//! Where the HDF5 reader's bytes come from (#682, [ADR-0005]).
//!
//! Every other module here addresses the file by absolute offset — an object
//! header at `0x2f8`, a B-tree node at `0x1a40`, a chunk at `0x9c00`. Before
//! this module they did it by indexing a `&[u8]` that had to be the whole file.
//! Now they do it through [`ByteSource`], so the same walk runs over a buffer,
//! over a host's prefetched ranges, and over whatever transport #247 and #252
//! add, with no traversal code learning which it got.
//!
//! # Two cursors, and the difference matters
//!
//! [`Cursor`] reads a buffer the caller already holds — a header message body,
//! a decompressed heap block. It borrows, costs nothing, and is what nearly
//! every *decoder* in this tree wants.
//!
//! [`FileCursor`] reads the *file*, at an absolute address, through the seam.
//! It is what the *traversal* wants, and it is deliberately the only thing in
//! this crate that turns a file offset into bytes. It lives in
//! [`fieldglass_core::bytes`] since the GRIB scan came to need the same growing
//! window (#697); what that window is for, and why it grows, is documented
//! there. This module adds the little-endian field reads HDF5 structures are
//! made of.
//!
//! # Addresses are relative to the superblock
//!
//! An HDF5 address is not a file offset. It is relative to the superblock's
//! base address, which is where the signature sits: byte 0 for most files, and
//! 512, 1024, … for a file that begins with a userblock (#936). [`Addressed`]
//! is the one place that adds the base. Every walker reads through it, so each
//! address it follows is used exactly as the file states it.
//!
//! # What this module deliberately does not do
//!
//! **It does not prefetch.** ADR-0005 records that HDF5 fails the strong form
//! of the "state your ranges up front" constraint: a traversal is a chain of
//! dependent reads, and the address of the next structure is inside the current
//! one. The one place a real plan exists is the chunk-fetch loop, once the
//! chunk index has been walked, and that is where
//! [`ByteSource::prefetch`] is called — in
//! [`values`](super::values), not here.
//!
//! [ADR-0005]: https://github.com/openfieldglass/fieldglass/blob/master/docs/decisions/0005-byte-access-and-the-remote-seam.md

use std::borrow::Cow;

use fieldglass_core::FieldglassError;
use fieldglass_core::array::ArrayError;
use fieldglass_core::bytes::{ByteRange, ByteSource, SourceIdentity, checked_usize};

pub(crate) use fieldglass_core::bytes::{FileCursor, read_at, read_up_to, scan_windows};

/// How much of the superblock [`Addressed::identity`] samples.
const SAMPLE_BYTES: usize = 256;

use super::object_header::read_uint_le;

/// A file seen from its superblock's base address: HDF5 address `a` is file
/// offset `base + a` (#936).
///
/// The HDF5 reader walks the file through this, so the base is added here and
/// nowhere else. Its [`size`](ByteSource::size) is the file's from the base on,
/// which is the end-of-file every address is checked against. Prefer
/// [`Hdf5Probe::addressed`](super::Hdf5Probe::addressed), which takes the base
/// from the probe of the same file.
///
/// The base must be the signature's offset, as libhdf5 reads it
/// (`H5F__super_read` overrides a stored base address that differs). A view
/// of a view adds the base twice, so wrap the file once.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Addressed<S> {
    file: S,
    base: u64,
}

impl<S: ByteSource> Addressed<S> {
    /// `file` read from `base` on.
    pub(crate) fn new(file: S, base: u64) -> Self {
        Self { file, base }
    }

    /// The file offset `range` covers. An address past the end of the address
    /// space is refused, as a range past the file's end would be.
    pub(crate) fn absolute(&self, range: ByteRange) -> Result<ByteRange, FieldglassError> {
        let start = range.start.checked_add(self.base).ok_or_else(|| {
            FieldglassError::Parse(format!(
                "HDF5 address {} runs past the address space",
                range.start
            ))
        })?;
        Ok(ByteRange::new(start, range.len))
    }
}

impl<S: ByteSource> ByteSource for Addressed<S> {
    fn size(&self) -> u64 {
        self.file.size().saturating_sub(self.base)
    }

    /// The file's identity, shifted and with the superblock sampled. A file
    /// whose bytes at the base cannot be read declines, which only costs the
    /// memo.
    fn identity(&self) -> Option<SourceIdentity> {
        let id = self.file.identity()?;
        if self.base == 0 {
            return Some(id);
        }
        let head = read_up_to(&self.file, self.base, SAMPLE_BYTES).ok()?;
        Some(id.offset(self.base, &head))
    }

    fn prefetch(&self, ranges: &[ByteRange]) -> Result<(), FieldglassError> {
        if self.base == 0 {
            return self.file.prefetch(ranges);
        }
        let absolute = ranges
            .iter()
            .map(|&r| self.absolute(r))
            .collect::<Result<Vec<_>, _>>()?;
        self.file.prefetch(&absolute)
    }

    fn read(&self, range: ByteRange) -> Result<Cow<'_, [u8]>, FieldglassError> {
        self.file.read(self.absolute(range)?)
    }
}

/// The little-endian field reads both cursors offer.
///
/// A great many HDF5 structures are runs of fixed-width fields, and the same
/// run turns up both inside a buffer already in hand (a B-tree v2 record) and
/// at a file address (a Fixed Array data block). A decoder for one is a decoder
/// for the other, so the chunk-index readers are written against this rather
/// than against either cursor — which is what lets one of them serve the three
/// chunk indexes that reach it from both directions.
pub(crate) trait Fields {
    /// Read a little-endian unsigned integer of `width` bytes (1..=8).
    fn uint(&mut self, width: usize) -> Result<u64, FieldglassError>;

    /// Advance `n` bytes without decoding them.
    fn skip(&mut self, n: usize) -> Result<(), FieldglassError>;

    /// Read a little-endian unsigned integer of `width` bytes and narrow it to
    /// `usize`, so a length or offset that a 32-bit target cannot address fails
    /// the parse instead of wrapping into one it can. See
    /// [`fieldglass_core::bytes::checked_usize`]; only the 8-byte-wide HDF5
    /// length and offset fields can actually exceed a 32-bit `usize`.
    fn usize(&mut self, width: usize) -> Result<usize, FieldglassError> {
        checked_usize(self.uint(width)?, "HDF5 length or offset")
    }

    /// Read a little-endian `u16`.
    fn u16(&mut self) -> Result<u16, FieldglassError> {
        Ok(self.uint(2)? as u16)
    }

    /// Read one byte.
    fn byte(&mut self) -> Result<u8, FieldglassError> {
        Ok(self.uint(1)? as u8)
    }

    /// Read a structure's one-byte version and hold it to `lowest` to
    /// `highest`, the versions the format specification defines for the
    /// structure `what` ([`super::check_version`]).
    fn version(&mut self, what: &str, lowest: u8, highest: u8) -> Result<u8, FieldglassError> {
        super::check_version(what, self.byte()?, lowest, highest)
    }
}

/// A tiny forward cursor over a byte slice, reading little-endian fields with
/// bounds checks.
///
/// For bytes the caller already holds — a header message body, a decompressed
/// heap block, one B-tree record. [`FileCursor`] is the one that reaches the
/// file.
pub(crate) struct Cursor<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    pub(crate) fn over(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }

    /// The bytes from the current position to the end of the buffer.
    pub(crate) fn remaining(&self) -> &'a [u8] {
        &self.bytes[self.pos.min(self.bytes.len())..]
    }

    pub(crate) fn take(&mut self, n: usize) -> Result<&'a [u8], FieldglassError> {
        let end = self
            .pos
            .checked_add(n)
            .filter(|&e| e <= self.bytes.len())
            .ok_or_else(|| FieldglassError::Parse("read past end of buffer".into()))?;
        let out = &self.bytes[self.pos..end];
        self.pos = end;
        Ok(out)
    }
}

impl Fields for Cursor<'_> {
    fn uint(&mut self, width: usize) -> Result<u64, FieldglassError> {
        let value = read_uint_le(self.bytes, self.pos, width)?;
        self.pos += width;
        Ok(value)
    }

    fn skip(&mut self, n: usize) -> Result<(), FieldglassError> {
        let end = self
            .pos
            .checked_add(n)
            .filter(|&e| e <= self.bytes.len())
            .ok_or_else(|| FieldglassError::Parse("skip past end of buffer".into()))?;
        self.pos = end;
        Ok(())
    }
}

impl<S: ByteSource + ?Sized> Fields for FileCursor<'_, S> {
    fn uint(&mut self, width: usize) -> Result<u64, FieldglassError> {
        let bytes = self.take(width)?;
        read_uint_le(bytes, 0, width)
    }

    /// Skipping does not fetch — see [`FileCursor::skip`].
    fn skip(&mut self, n: usize) -> Result<(), FieldglassError> {
        FileCursor::skip(self, n)
    }
}

/// Ceiling on the bytes one HDF5 metadata structure is read in: one object
/// header (all its chunks), one fractal-heap object, one global-heap object
/// (#997, ADR-0016 decision 5).
///
/// Each of these is read whole at a length the file states. Over a buffer
/// that length is bounded by the bytes in hand; over a source read by range,
/// only by the size the host declares, so a header claiming a gigabyte chunk
/// would be fetched in one read. The real ones are kilobytes: libhdf5 keeps a
/// header message under 64 KiB and sizes a new header chunk to the message it
/// adds, and netCDF-C's `DIMENSION_LIST` objects are a few references. 16 MiB
/// is thousands of times any of them in the committed corpus, and the same
/// figure as the classic header's ceiling (`classic::MAX_HEADER_BYTES`).
///
/// A policy cap, not a format limit: a valid file could pass it, so passing it
/// is a [`past_limit`] refusal rather than a parse error. The length is one
/// the file states, and a damaged length reads the same as a valid large
/// one, so the refusal says the file may be fine, not that it is (#2472).
pub(crate) const MAX_METADATA_BYTES: u64 = 16 << 20;

/// Refuse `len` more bytes of one metadata structure past
/// [`MAX_METADATA_BYTES`], counted into `total`, before they are read. `what`
/// names the bytes counted, as [`past_limit`] prints it
/// (`"bytes in one HDF5 object header"`).
pub(crate) fn charge_metadata(
    total: &mut u64,
    len: u64,
    what: &'static str,
) -> Result<(), FieldglassError> {
    *total = total.saturating_add(len);
    if *total > MAX_METADATA_BYTES {
        return Err(past_limit(what, MAX_METADATA_BYTES));
    }
    Ok(())
}

/// The refusal for a structure past one of this reader's limits on a size
/// or count the file's own fields set (#2489, #2472):
/// [`ArrayError::ListingMayBeTooLarge`], code `unsupported`. A valid file
/// can pass such a limit, so it is not called damaged, and a damaged field
/// reads the same as a large valid one, so it is not called fine either.
/// `what` names what was counted.
pub(crate) fn past_limit(what: &'static str, limit: u64) -> FieldglassError {
    FieldglassError::Array(ArrayError::ListingMayBeTooLarge { what, limit })
}

/// The `what` and `limit` of a [`past_limit`] refusal, or `None` for any
/// other error.
pub(crate) fn limit_of(e: &FieldglassError) -> Option<(&'static str, u64)> {
    match e {
        FieldglassError::Array(ArrayError::ListingMayBeTooLarge { what, limit }) => {
            Some((what, *limit))
        }
        _ => None,
    }
}

/// Whether `e` is the source failing a read (#2482): an I/O error, a short
/// read, a keyed source that was not fetched, or a canceled read. Not
/// anything the file's bytes say, so a walk that goes on past an object it
/// cannot read stops at one of these rather than leave the object out.
pub(crate) fn failed(e: &FieldglassError) -> bool {
    matches!(
        e.kind(),
        FieldglassError::Io(_)
            | FieldglassError::ShortRead { .. }
            | FieldglassError::NotFetched { .. }
            | FieldglassError::Canceled
    )
}

/// Refuse `len` bytes at `start` that run past the end of the file, as a
/// parse error naming `what` (`"<what> runs past end of file"`).
///
/// Run before a length is held to a size cap, so only a structure that lies
/// in the file can reach the cap (#1017). Over a buffer the end of the file is
/// the buffer's, and a length past it is corrupt, not too large; over a source
/// read by range it is the size the host declares, and a well-formed oversize
/// length still meets the cap.
pub(crate) fn within_file<S: ByteSource + ?Sized>(
    source: &S,
    start: u64,
    len: u64,
    what: &str,
) -> Result<(), FieldglassError> {
    if start.checked_add(len).is_none_or(|end| end > source.size()) {
        return Err(FieldglassError::Parse(format!(
            "{what} runs past end of file"
        )));
    }
    Ok(())
}

/// [`read_at`] of `len` bytes at `addr`, a range the caller has checked lies
/// in the file, with `past` in place of an error that says the range does
/// not (#2482).
///
/// Inside the size the source declares, a read fails because the source did:
/// an I/O error, a short read, keys it was never given, a cancel. Those keep
/// their kind, so a host can tell them from a damaged file and read again. A
/// [`Parse`](FieldglassError::Parse) or
/// [`OutOfRange`](FieldglassError::OutOfRange) error is a source refusing a
/// range as outside it, and becomes `past`.
pub(crate) fn read_in_file<'s, S: ByteSource + ?Sized>(
    source: &'s S,
    addr: u64,
    len: usize,
    past: impl FnOnce() -> FieldglassError,
) -> Result<Cow<'s, [u8]>, FieldglassError> {
    read_at(source, addr, len).map_err(|e| match e.kind() {
        FieldglassError::Parse(_) | FieldglassError::OutOfRange { .. } => past(),
        _ => e,
    })
}

/// Refuse a version-1 B-tree node at `level` where its parent expects another
/// level, as a parse error naming `what` (`"<what> node at level 2 where its
/// parent expects 1"`). `expected` is `None` for the root, which may sit at any
/// level.
///
/// A node's level is where it sits in the tree, leaves at 0, and it says
/// whether the node's children are nodes or data (specification, "Version 1
/// B-trees", Node Level), so each child sits one level below its parent.
/// libhdf5 2.0.0 refuses a chunk B-tree node at any other level too ("level
/// is not as expected"). Levels only fall along a path, so this also ends
/// every cycle (#2126).
pub(crate) fn check_btree_v1_level(
    what: &str,
    level: u8,
    expected: Option<u8>,
) -> Result<(), FieldglassError> {
    match expected {
        Some(e) if e != level => Err(FieldglassError::Parse(format!(
            "{what} node at level {level} where its parent expects {e}"
        ))),
        _ => Ok(()),
    }
}

/// File ranges one traversal has already read, held so no two overlap (#895).
///
/// An object header's continuation chunks and a B-tree v2's nodes each belong
/// to one place in their structure: a chunk is followed once, a node has one
/// parent. A structure that names one block from several places, or blocks
/// that overlap, would have the walk read and copy the same bytes once per
/// name: a 983 KB header looped back on itself 4,096 times peaked at 3.9 GB.
/// Refusing any overlap bounds what one walk reads by the file's size.
#[derive(Debug, Default)]
pub(crate) struct ClaimedRanges {
    /// The first few ranges, held inline: a header has its chunk 0 and a
    /// continuation or two, a small B-tree a node or two, and a map that is
    /// never inserted into never allocates. Start, end (exclusive) and whether
    /// the range is a store, and which kind (see [`ClaimedRanges::claim_store`]).
    inline: [(u64, u64, Option<&'static str>); CLAIMS_INLINE],
    /// How many of `inline` are in use.
    held: usize,
    /// Start → end (exclusive) and store kind of every range past the inline
    /// ones.
    ranges: std::collections::BTreeMap<u64, (u64, Option<&'static str>)>,
    /// What the traversal has read through shared header messages (#2290).
    /// Not file ranges to claim, as sharing is many records naming one
    /// message, but what the traversal read: held to one budget across it as
    /// its ranges are, with the shared message table it read them from.
    shared: super::shared::SharedReads,
}

/// Ranges [`ClaimedRanges`] holds before it allocates.
const CLAIMS_INLINE: usize = 4;

impl ClaimedRanges {
    /// What this traversal has read through shared messages (#2290).
    pub(crate) fn shared(&mut self) -> &mut super::shared::SharedReads {
        &mut self.shared
    }

    /// Claim `len` bytes at `start` for `what`, refusing them if they overlap
    /// any range already claimed. An empty range claims its one address, so a
    /// zero-length block named twice is still caught.
    ///
    /// An overlap is [`FieldglassError::Parse`]: a structure that names one
    /// block twice breaks a rule the specification states or one libhdf5
    /// enforces, so the file is corrupt.
    pub(crate) fn claim(
        &mut self,
        start: u64,
        len: u64,
        what: &str,
    ) -> Result<(), FieldglassError> {
        self.claim_as(start, len, what, None)
    }

    /// [`claim`](Self::claim) for a store one object owns and a valid file
    /// could still share between objects: a dense attribute or link store, a
    /// local heap (ADR-0016 decision 2).
    ///
    /// libhdf5 reads these shared, so a second claim of the very same block
    /// by a store claim is [`ArrayError::SharedStorage`], which says the file
    /// is fine and reaches a host as `unsupported`. `store` names what is
    /// shared. An overlap that is not an exact repeat of an earlier store
    /// claim of the same kind, `what` (a store overlapping an object header, a
    /// heap header laid on another heap's data segment, a heap cutting across
    /// another) is still [`FieldglassError::Parse`].
    pub(crate) fn claim_store(
        &mut self,
        start: u64,
        len: u64,
        what: &'static str,
        store: &'static str,
    ) -> Result<(), FieldglassError> {
        self.claim_as(start, len, what, Some((what, store)))
    }

    /// Refuse `len` bytes at `start` for `what`, as [`claim`](Self::claim)
    /// would, without claiming them: for a block about to be read whose
    /// claim waits until the structure it belongs to has been read whole
    /// (#2403).
    pub(crate) fn check(&self, start: u64, len: u64, what: &str) -> Result<(), FieldglassError> {
        let end = Self::end_of(start, len, what)?;
        if self.overlaps(start, end) {
            return Err(Self::overlap(start, what));
        }
        Ok(())
    }

    /// The exclusive end of `len` bytes at `start`; an empty range is its one
    /// address.
    fn end_of(start: u64, len: u64, what: &str) -> Result<u64, FieldglassError> {
        start.checked_add(len.max(1)).ok_or_else(|| {
            FieldglassError::Parse(format!("{what} at {start} runs past the address space"))
        })
    }

    /// Whether `start..end` overlaps a range already claimed.
    fn overlaps(&self, start: u64, end: u64) -> bool {
        let before = self.ranges.range(..=start).next_back();
        let after = self.ranges.range(start..).next();
        self.inline[..self.held]
            .iter()
            .any(|&(s, e, _)| s < end && start < e)
            || before.is_some_and(|(_, &(e, _))| e > start)
            || after.is_some_and(|(&s, _)| s < end)
    }

    /// The refusal of a block at `start` that overlaps one already read.
    fn overlap(start: u64, what: &str) -> FieldglassError {
        FieldglassError::Parse(format!(
            "{what} at {start} overlaps one already read; each is read once"
        ))
    }

    fn claim_as(
        &mut self,
        start: u64,
        len: u64,
        what: &str,
        store: Option<(&'static str, &'static str)>,
    ) -> Result<(), FieldglassError> {
        let end = Self::end_of(start, len, what)?;
        if self.overlaps(start, end) {
            // The same block, claimed again as a store.
            if let Some((kind, store)) = store
                && self.is_store(start, end, kind)
            {
                return Err(FieldglassError::Array(ArrayError::SharedStorage {
                    what: store,
                }));
            }
            return Err(Self::overlap(start, what));
        }
        let kind = store.map(|(kind, _)| kind);
        if self.held < CLAIMS_INLINE {
            self.inline[self.held] = (start, end, kind);
            self.held += 1;
        } else {
            self.ranges.insert(start, (end, kind));
        }
        Ok(())
    }

    /// Whether exactly `start..end` was claimed as a store of this `kind`.
    fn is_store(&self, start: u64, end: u64, kind: &str) -> bool {
        self.inline[..self.held]
            .iter()
            .any(|&(s, e, k)| k == Some(kind) && s == start && e == end)
            || self
                .ranges
                .get(&start)
                .is_some_and(|&(e, k)| k == Some(kind) && e == end)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_length_a_32_bit_target_cannot_address_is_an_error_not_a_wrap() {
        // An 8-byte HDF5 length field holding 0x1_0000_0001. Narrowed with a
        // bare `as usize` this reads as 1 where `usize` is 32 bits wide — in
        // range, past every bounds check that follows, and the reader goes on
        // to take one byte where the file said four gigabytes. The assertion
        // has to hold on both widths: a 64-bit target must pass the value
        // through unchanged, a 32-bit one must refuse it. Neither may wrap.
        let bytes = [0x01, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00];
        let mut cur = Cursor::over(&bytes);
        match cur.usize(8) {
            Ok(n) => {
                assert_eq!(usize::BITS, 64, "only a 64-bit target can hold this");
                assert_eq!(n as u64, 0x1_0000_0001);
            }
            Err(err) => {
                assert_eq!(usize::BITS, 32);
                assert!(
                    err.to_string().contains("does not fit"),
                    "unexpected message: {err}"
                );
            }
        }
        // Four bytes or fewer always fit, on either width.
        let mut cur = Cursor::over(&bytes);
        assert_eq!(cur.usize(4).unwrap(), 1);
    }

    /// The same narrowing check, on the cursor that reads the file. The two
    /// share no code, so one holding the line says nothing about the other.
    #[test]
    fn the_file_cursor_narrows_with_the_same_check() {
        let bytes: Vec<u8> = vec![0x01, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00];
        let mut cur = FileCursor::at(&bytes, 0).expect("in range");
        match cur.usize(8) {
            Ok(n) => {
                assert_eq!(usize::BITS, 64);
                assert_eq!(n as u64, 0x1_0000_0001);
            }
            Err(err) => {
                assert_eq!(usize::BITS, 32);
                assert!(err.to_string().contains("does not fit"));
            }
        }
    }

    /// Field reads that cross the window boundary have to see the same bytes a
    /// single window would. The window itself is `core`'s and tested there;
    /// this is the little-endian read on top of it.
    #[test]
    fn field_reads_across_windows_land_on_the_right_words() {
        let mut bytes = Vec::new();
        for i in 0..4096u32 {
            bytes.extend_from_slice(&i.to_le_bytes());
        }
        let mut cur = FileCursor::at(&bytes, 0).expect("in range");
        for i in 0..4096u32 {
            assert_eq!(cur.uint(4).expect("word in range"), u64::from(i));
        }
        assert!(cur.byte().is_err(), "the file ends here");

        let mut cur = FileCursor::at(&bytes, 0).expect("in range");
        Fields::skip(&mut cur, 4 * 3000).expect("in range");
        assert_eq!(cur.uint(4).expect("word in range"), 3000);
    }
}

#[cfg(test)]
mod addressed_tests {
    use super::*;
    use fieldglass_core::testing::Recording;

    fn file() -> Vec<u8> {
        (0..=255u8).cycle().take(2048).collect()
    }

    #[test]
    fn reads_and_prefetches_are_shifted_by_the_base() {
        let file = Recording::new(file());
        let view = Addressed::new(&file, 512);
        assert_eq!(view.size(), 2048 - 512);
        assert_eq!(&*view.read(ByteRange::new(4, 3)).unwrap(), &[4, 5, 6]);
        view.prefetch(&[ByteRange::new(0, 8), ByteRange::new(100, 4)])
            .unwrap();
        assert_eq!(
            file.prefetches(),
            [vec![ByteRange::new(512, 8), ByteRange::new(612, 4)]]
        );
        assert_eq!(file.reads(), [ByteRange::new(516, 3)]);
        // Past the end of the view is past the end of the file.
        assert!(view.read(ByteRange::new(1536, 1)).is_err());
    }

    #[test]
    fn an_address_past_the_address_space_is_refused() {
        let file = file();
        let view = Addressed::new(&file, 512);
        assert!(view.read(ByteRange::new(u64::MAX, 1)).is_err());
        assert!(view.prefetch(&[ByteRange::new(u64::MAX, 1)]).is_err());
        // A base past the file leaves nothing to read.
        let past = Addressed::new(&file, 4096);
        assert_eq!(past.size(), 0);
        assert!(past.read(ByteRange::new(0, 1)).is_err());
    }

    #[test]
    fn a_shifted_view_is_a_different_source_from_the_file() {
        let file = file();
        let id = file.identity().unwrap();
        assert_eq!(Addressed::new(&file, 0).identity(), Some(id.clone()));
        let shifted = Addressed::new(&file, 512).identity().unwrap();
        assert_ne!(shifted, id);
        assert_ne!(Addressed::new(&file, 1024).identity().unwrap(), shifted);
        // The same userblock and the same tail but a different superblock:
        // the sample at the base tells the two apart.
        let mut other = file.clone();
        other[600] ^= 0xFF;
        let mut buffer = file.clone();
        let before = Addressed::new(&buffer, 512).identity();
        buffer.copy_from_slice(&other);
        assert_ne!(Addressed::new(&buffer, 512).identity(), before);
    }
}

#[cfg(test)]
mod claimed_ranges_tests {
    use super::{ArrayError, ClaimedRanges, FieldglassError};

    #[test]
    fn a_range_may_be_claimed_once_and_never_overlapped() {
        let mut c = ClaimedRanges::default();
        c.claim(100, 50, "chunk").unwrap();
        c.claim(150, 10, "chunk").unwrap(); // adjacent after
        c.claim(90, 10, "chunk").unwrap(); // adjacent before
        for (start, len) in [
            (100, 50),
            (100, 1),
            (149, 1),
            (120, 100),
            (80, 30),
            (0, 1000),
        ] {
            assert!(c.claim(start, len, "chunk").is_err(), "{start}+{len}");
        }
        // Past the inline ones, into the map: the same rule holds.
        c.claim(300, 10, "chunk").unwrap();
        c.claim(400, 10, "chunk").unwrap();
        assert!(
            c.claim(405, 1, "chunk").is_err(),
            "overlap with a mapped range"
        );
        assert!(
            c.claim(140, 1, "chunk").is_err(),
            "overlap with an inline range"
        );
        c.claim(500, 0, "node").unwrap();
        assert!(
            c.claim(500, 0, "node").is_err(),
            "an empty range claims its address"
        );
        assert!(c.claim(u64::MAX, 2, "node").is_err(), "overflow is refused");
    }

    #[test]
    fn a_store_claimed_twice_is_shared_storage_and_any_other_overlap_is_corrupt() {
        let shared = |e: FieldglassError| {
            matches!(
                e,
                FieldglassError::Array(ArrayError::SharedStorage { what: "heap" })
            )
        };
        let mut c = ClaimedRanges::default();
        c.claim_store(100, 50, "heap header", "heap").unwrap();
        c.claim(200, 10, "chunk").unwrap();
        // The same block again, as a store: valid but shared.
        assert!(shared(
            c.claim_store(100, 50, "heap header", "heap").unwrap_err()
        ));
        // A different range cutting across a store, or a store cutting across
        // a plain claim, or a plain claim repeating a store, or a store of
        // another kind repeating this one (a header laid on a data segment), is
        // corrupt.
        for err in [
            c.claim_store(100, 50, "heap data segment", "heap")
                .unwrap_err(),
            c.claim_store(120, 50, "heap header", "heap").unwrap_err(),
            c.claim_store(200, 10, "heap header", "heap").unwrap_err(),
            c.claim(100, 50, "chunk").unwrap_err(),
        ] {
            assert!(matches!(err, FieldglassError::Parse(_)), "{err:?}");
        }
        // The same holds once the ranges spill out of the inline slots.
        for start in [300, 400, 500, 600] {
            c.claim(start, 10, "chunk").unwrap();
        }
        c.claim_store(700, 10, "heap header", "heap").unwrap();
        assert!(shared(
            c.claim_store(700, 10, "heap header", "heap").unwrap_err()
        ));
        assert!(matches!(
            c.claim_store(705, 10, "heap header", "heap").unwrap_err(),
            FieldglassError::Parse(_)
        ));
    }

    /// A B-tree v2 header claimed again in the role it was first read in is a
    /// shared store; claimed again in another role it is corrupt (#1005).
    #[test]
    fn a_btree_header_is_shared_only_in_the_same_role() {
        use super::super::heap::BTreeRole;
        let roles = [
            BTreeRole::HugeObjects,
            BTreeRole::Attributes,
            BTreeRole::Links,
            BTreeRole::Chunks,
        ];
        for first in roles {
            for again in roles {
                let mut c = ClaimedRanges::default();
                c.claim_store(100, 38, first.header_label(), "store")
                    .unwrap();
                let err = c
                    .claim_store(100, 38, again.header_label(), "store")
                    .unwrap_err();
                if first == again {
                    assert!(
                        matches!(
                            err,
                            FieldglassError::Array(ArrayError::SharedStorage { what: "store" })
                        ),
                        "{first:?}: {err:?}"
                    );
                } else {
                    assert!(
                        matches!(err, FieldglassError::Parse(_)),
                        "{first:?} then {again:?}: {err:?}"
                    );
                }
            }
        }
    }
}

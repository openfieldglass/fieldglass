//! HDF5 (NetCDF-4) backing. This module root probes the superblock — confirming
//! the file is HDF5 and reading its version into [`Hdf5Probe`] — and declares the
//! `hdf5/` submodule tree that does the deep, pure-Rust traversal on demand:
//! object headers, group and link tables, dataspace and datatype messages,
//! attribute messages, dimension scales, the fractal heap + B-tree v2 dense
//! metadata indexes, the filter pipeline, and dataset value decode.
//!
//! The probe is eager but cheap; the deep walk runs only as far as a metadata or
//! value request reaches (decision 0003), so scanning a file stays inexpensive.
//! Started as issue #29 ("parse enough to validate the file and tell the user
//! what's going on") and completed under the #33 umbrella (#37–#40, #121, #174).
//!
//! Every read here goes through [`ByteSource`] rather than by indexing a
//! whole-file slice (#682, [ADR-0005]). The `source` submodule holds the two
//! cursors that do it — one over bytes the caller already has, one over the
//! file — and records why the traversal prefetches nothing while the chunk
//! fetch does.
//!
//! An HDF5 address is relative to the superblock, which a userblock can put
//! past byte 0 (#936). The walkers read through [`Addressed`], which adds that
//! base in one place; [`Hdf5Probe::addressed`] makes one for a probed file.
//!
//! [`ByteSource`]: fieldglass_core::bytes::ByteSource
//!
//! [ADR-0005]: https://github.com/openfieldglass/fieldglass/blob/master/docs/decisions/0005-byte-access-and-the-remote-seam.md
//!
//! Reference: HDF5 file format specification version 3
//! <https://docs.hdfgroup.org/hdf5/develop/_f_m_t3.html>.

use fieldglass_core::FieldglassError;
use fieldglass_core::bytes::ByteSource;
use fieldglass_core::bytes::read_head;
use source::read_up_to;

pub(crate) use fieldglass_core::HDF5_SIGNATURE;
pub(crate) use source::Addressed;

/// The error for a structure version `version` that a build reads versions
/// `lowest` to `highest` of, where the HDF5 format specification defines no
/// version below `lowest` (#1061).
///
/// A version below `lowest` is not a version of any edition, so the data is
/// damaged ([`FieldglassError::Parse`]). One above `highest` may be defined by
/// a newer edition of the format: valid, and not readable here
/// ([`FieldglassError::UnsupportedSection`]). `what` names the structure. Where
/// the specification defines version 0, pass `lowest` 0 and nothing is damage.
pub(crate) fn version_out_of_range(
    what: &str,
    version: u8,
    lowest: u8,
    highest: u8,
) -> FieldglassError {
    if version < lowest {
        let defined = if lowest == highest {
            format!("only version {lowest}")
        } else {
            format!("{lowest} to {highest}")
        };
        FieldglassError::Parse(format!(
            "HDF5 {what} version {version} is not a version (the format specification \
             defines {defined})"
        ))
    } else {
        FieldglassError::UnsupportedSection(format!(
            "HDF5 {what} version {version} {NEWER_VERSION} ({highest}), so it may come \
             from a newer edition of the format"
        ))
    }
}

/// What [`version_out_of_range`] says of a version above the newest, and
/// what [`is_newer_version`] looks for.
const NEWER_VERSION: &str = "is above the highest this build knows";

/// Whether `err` is [`version_out_of_range`]'s refusal of a version above the
/// newest this build reads (#2260), rather than any other `unsupported`.
pub(crate) fn is_newer_version(err: &FieldglassError) -> bool {
    matches!(
        err,
        FieldglassError::UnsupportedSection(m) if m.starts_with("HDF5 ") && m.contains(NEWER_VERSION)
    )
}

/// Hold a structure's version to the ones a build reads, `lowest` to
/// `highest`, by [`version_out_of_range`]'s rule (#1061, #2260): `Ok` inside
/// the range, that error outside it.
pub(crate) fn check_version(
    what: &str,
    version: u8,
    lowest: u8,
    highest: u8,
) -> Result<u8, FieldglassError> {
    if (lowest..=highest).contains(&version) {
        Ok(version)
    } else {
        Err(version_out_of_range(what, version, lowest, highest))
    }
}

pub(crate) mod attribute;
pub(crate) mod cache;
pub(crate) mod dataset;
pub(crate) mod dataspace;
pub(crate) mod datatype;
pub(crate) mod dimensions;
pub(crate) mod filter;
pub(crate) mod global_heap;
pub(crate) mod group;
pub(crate) mod heap;
pub(crate) mod layout;
pub(crate) mod object_header;
pub(crate) mod shared;
pub(crate) mod source;
pub(crate) mod values;

/// Header message type of a B-tree 'K' Values message.
const MSG_BTREE_K: u16 = 0x0013;

/// The per-file HDF5 handle: what we surface from the superblock, plus the
/// traversal memo the deep walk fills as it goes (#414).
///
/// The superblock fields are deliberately tiny. The memo is private and carries
/// no meaning of its own — it only remembers work already done for *these*
/// bytes, so two probes with the same superblock fields are equal and a clone starts
/// cold.
///
/// A probe is only valid against the file it was read from — it
/// carries that file's offset sizes, a version-2 or -3 file's root and
/// extension addresses, a version-0 or -1 file's B-tree K values, and the
/// memo is keyed by that file's offsets.
/// Pairing one with a different file is a misuse: the probe's own sizes and
/// addresses are the first file's, so the walk of the second is usually an
/// error. What is guarded is the memo: it binds to its source's
/// [identity](fieldglass_core::bytes::ByteSource::identity) on first use and
/// steps aside for any other, so a mismatch is never answered from the first
/// file's memo. That guard used to be the slice's *length*, which two files of
/// equal size pass — they aliased, and the second was answered with the first's
/// structure (#681).
///
/// Every traversal function takes the file as the probe addresses it, so
/// that the addresses the file states are offsets into what it reads. The superblock readers refuse a file whose superblock is not at 0 in
/// what they are given, so passing the raw bytes of a file with a userblock is
/// an error rather than a walk of the wrong bytes.
///
/// A caller reads the superblock fields through their getters and can't build
/// a probe: only a superblock read makes one (#2085).
#[non_exhaustive]
pub struct Hdf5Probe {
    /// Superblock version byte. Versions 0 and 1 share a layout; versions 2
    /// and 3 introduce a different header. We don't go beyond reporting it.
    pub(crate) superblock_version: u8,
    /// Size of file offsets in bytes (typically 8).
    pub(crate) offset_size: u8,
    /// Size of file lengths in bytes (typically 8).
    pub(crate) length_size: u8,
    /// File offset of the superblock, which every address in the file is
    /// relative to: the size of the userblock before it, 0 when there is none
    /// (#936).
    pub(crate) base_address: u64,
    /// The root group's object header address as the superblock states it,
    /// taken from the block the probe read: for a version-2 or -3 superblock
    /// the block whose checksum the probe verified (#2494), for a version-0
    /// or -1 superblock the root symbol-table entry in the same block as the
    /// K values the probe checked (#2552). Read again from the source, it
    /// could come from another version of the file: a source rewritten
    /// between two requests serves the second.
    ///
    /// `None` for a probe built by hand, and for a version-0 or -1 superblock
    /// whose file ends before its root entry, which [`root_group_address`]
    /// then reads from the source and refuses as truncated.
    root_address: Option<u64>,
    /// The superblock extension's address, from the same verified block:
    /// undefined when the superblock locates none, and for a version-0 or -1
    /// superblock, which never does (#2331, #2494). See
    /// [`Hdf5Probe::superblock_extension`].
    extension_address: u64,
    /// The B-tree K values a version-0 or -1 superblock states, taken from
    /// the block the probe read, so the group K values the walkers use are
    /// the ones [`check_group_k`] checked, and none costs a request of its own
    /// (#2540). `None` for a version-2 or -3 superblock, which states them in
    /// its extension, and for a probe built by hand, whose K values
    /// [`read_btree_k`] reads from the source.
    superblock_k: Option<BtreeK>,
    /// Per-file traversal memo. Not part of the probe's identity.
    cache: cache::Hdf5Cache,
}

impl Hdf5Probe {
    /// Superblock version byte. Versions 0 and 1 share a layout; versions 2
    /// and 3 introduce a different header. The reader goes no further than
    /// reporting it.
    #[must_use]
    pub fn superblock_version(&self) -> u8 {
        self.superblock_version
    }

    /// Size of file offsets in bytes, as the superblock states it (typically
    /// 8).
    #[must_use]
    pub fn offset_size(&self) -> u8 {
        self.offset_size
    }

    /// Size of file lengths in bytes, as the superblock states it (typically
    /// 8).
    #[must_use]
    pub fn length_size(&self) -> u8 {
        self.length_size
    }

    /// File offset of the superblock, which every address in the file is
    /// relative to: the size of the userblock before it, 0 when there is none
    /// (#936).
    #[must_use]
    pub fn base_address(&self) -> u64 {
        self.base_address
    }

    /// A probe with the given superblock fields and an empty memo. Prefer
    /// [`probe`], which reads them from a real superblock; this exists for
    /// tests and for callers driving the traversal against a hand-built file.
    pub(crate) fn new(superblock_version: u8, offset_size: u8, length_size: u8) -> Self {
        Self {
            superblock_version,
            offset_size,
            length_size,
            base_address: 0,
            root_address: None,
            extension_address: u64::MAX,
            superblock_k: None,
            cache: cache::Hdf5Cache::default(),
        }
    }

    /// The address of the superblock extension's object header, or `None`
    /// when the file has none: a version-0 or -1 superblock never does, and a
    /// version-2 or -3 one states an undefined address.
    ///
    /// Taken from the superblock block whose checksum the probe verified, so
    /// it costs no request (#2331) and is the address that was checked
    /// (#2494).
    pub(crate) fn superblock_extension(&self) -> Option<u64> {
        (matches!(self.superblock_version, 2 | 3)
            && !object_header::is_undefined_address(self.extension_address, self.offset_size))
        .then_some(self.extension_address)
    }

    /// `file` as the traversal reads it: from [`base_address`](Self::base_address)
    /// on, so an address the file states is an offset into it (#936).
    ///
    /// Pass the same file this probe was read from, unwrapped. For a file
    /// without a userblock this reads exactly the bytes `file` does.
    pub(crate) fn addressed<'a, S: ByteSource + ?Sized>(&self, file: &'a S) -> Addressed<&'a S> {
        Addressed::new(file, self.base_address)
    }

    /// The object header at `offset`, parsed once per file.
    ///
    /// The traversal calls this instead of [`object_header::walk`] directly, so
    /// every path that reaches a given header — group classification, dataset
    /// shape, attributes, value decode — shares one parse.
    pub(crate) fn header<S: ByteSource + ?Sized>(
        &self,
        source: &S,
        offset: u64,
    ) -> Result<std::sync::Arc<object_header::ObjectHeader>, FieldglassError> {
        self.cache
            .header(source, offset, self.offset_size, self.length_size)
            .map(|(header, _)| header)
    }

    #[cfg(test)]
    /// How many structure walks this probe has actually performed — object
    /// headers parsed plus chunk indexes collected — as opposed to served from
    /// its memo.
    ///
    /// Instrumentation for tests and measurement: it says what a call really
    /// cost in file traversal, which a wall-clock timing cannot separate from
    /// I/O noise, and which is the whole cost once the bytes arrive over a
    /// byte-range transport. It is not part of the probe's identity, so it
    /// survives neither [`Clone`] nor equality.
    pub(crate) fn traversals(&self) -> u64 {
        self.cache.traversals()
    }

    /// Access to the memo for the traversal modules.
    pub(crate) fn cache(&self) -> &cache::Hdf5Cache {
        &self.cache
    }
}

// The memo is not part of the probe's identity: equality compares the
// superblock fields, `Debug` prints them, and a clone starts with a cold cache
// rather than sharing (or copying) another probe's work.
impl Clone for Hdf5Probe {
    fn clone(&self) -> Self {
        Self {
            base_address: self.base_address,
            root_address: self.root_address,
            extension_address: self.extension_address,
            superblock_k: self.superblock_k,
            ..Self::new(self.superblock_version, self.offset_size, self.length_size)
        }
    }
}

impl PartialEq for Hdf5Probe {
    fn eq(&self, other: &Self) -> bool {
        self.superblock_version == other.superblock_version
            && self.offset_size == other.offset_size
            && self.length_size == other.length_size
            && self.base_address == other.base_address
            && self.root_address == other.root_address
            && self.extension_address == other.extension_address
            && self.superblock_k == other.superblock_k
    }
}

impl Eq for Hdf5Probe {}

impl std::fmt::Debug for Hdf5Probe {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Hdf5Probe")
            .field("superblock_version", &self.superblock_version)
            .field("offset_size", &self.offset_size)
            .field("length_size", &self.length_size)
            .field("base_address", &self.base_address)
            .field("root_address", &self.root_address)
            .field("extension_address", &self.extension_address)
            .field("superblock_k", &self.superblock_k)
            .finish()
    }
}

/// What one whole-file listing has read, so that no block is read for two
/// objects (#921).
///
/// The bounds from #895, #899 and #901 hold within one structure: one object
/// header, one B-tree, one group's names, one heap's objects. They did not
/// span the objects of a listing, so a block that many objects named was read
/// and copied once per object: many headers continuing into one chunk, many
/// datasets pointing at one dense attribute store, many groups sharing one
/// local heap. In a valid file each of those belongs to one object (each group
/// has its own local heap, each object its own dense storage), so a listing
/// claims the file range of every block it reads and refuses a second claim,
/// as [`ClaimedRanges`](source::ClaimedRanges) does inside one structure.
///
/// An object reached twice, by two hard links, is still one object. Its header
/// chunks are claimed on its first visit only, and the walks that read an
/// object's other blocks visit each object once.
///
/// What is legitimately shared is not claimed: one global-heap collection
/// holds the `DIMENSION_LIST` references of many variables.
///
/// libhdf5 reads objects sharing a dense store and groups sharing a local
/// heap, so refusing them is a known divergence; ADR-0016 records why.
#[derive(Debug, Default)]
pub(crate) struct Listing {
    /// Every block this listing has read, as file ranges.
    pub(crate) file: source::ClaimedRanges,
    /// The object headers whose chunks are claimed in `file`.
    headers: std::collections::HashSet<u64>,
    /// What the headers that failed have read, which no claim bounds
    /// (#2403).
    unread_header_bytes: u64,
    /// Whether one of the headers that failed was past what this reader
    /// holds of one header, which a valid file can have.
    unread_too_large: bool,
    /// Whether one of the headers that failed was damaged.
    unread_damaged: bool,
}

impl Listing {
    /// The object header at `offset`, its chunks claimed on its first visit.
    ///
    /// On that visit the walk asks, before it reads each chunk, whether the
    /// chunk lies in a block already read, and is refused if so (#2403). The
    /// listing leaves out an object whose header does not read and goes on,
    /// so the chunks a header that fails has read are not claimed: claimed,
    /// a continuation that wrongly names a sound object's header would leave
    /// that object out too. What such headers read is counted instead, and
    /// once it passes [`MAX_UNREAD_HEADER_BYTES`] the walk is refused
    /// ([`Self::past_unread_header_cap`]), so a block many damaged headers
    /// name is read a bounded number of times: the cap, and at most the one
    /// header that passes it.
    pub(crate) fn header<S: ByteSource + ?Sized>(
        &mut self,
        source: &S,
        probe: &Hdf5Probe,
        offset: u64,
    ) -> Result<std::sync::Arc<object_header::ObjectHeader>, FieldglassError> {
        let sizes = (probe.offset_size, probe.length_size);
        if self.headers.contains(&offset) {
            // A second link to an object already listed: its chunks are
            // claimed by its own first visit.
            return probe
                .cache
                .header(source, offset, sizes.0, sizes.1)
                .map(|(header, _)| header);
        }
        let file = &self.file;
        let mut read = 0u64;
        let walked = probe
            .cache
            .header_checked(source, offset, sizes, &mut |start, len| {
                file.check(start, len, "object-header chunk")?;
                read = read.saturating_add(len);
                Ok(())
            });
        let (header, chunks) = match walked {
            Ok(walked) => walked,
            Err(e) => {
                self.unread_header_bytes = self.unread_header_bytes.saturating_add(read);
                if object_header::is_header_limit(&e) {
                    self.unread_too_large = true;
                } else if matches!(e, FieldglassError::Parse(_)) {
                    self.unread_damaged = true;
                }
                return Err(e);
            }
        };
        self.headers.insert(offset);
        for &(start, len) in chunks.iter() {
            self.file.claim(start, len, "object-header chunk")?;
        }
        Ok(header)
    }

    /// Whether the headers that failed have read past
    /// [`MAX_UNREAD_HEADER_BYTES`], so the walk is refused rather than going
    /// on without them.
    pub(crate) fn past_unread_header_cap(&self) -> bool {
        self.unread_header_bytes > MAX_UNREAD_HEADER_BYTES
    }

    /// The refusal of a listing whose failed object headers have read past
    /// [`MAX_UNREAD_HEADER_BYTES`], worded by what the headers read so far
    /// were (#2489, #2472).
    ///
    /// When one of them was damaged, so is the file, and the refusal is a
    /// parse error; if others were past what this reader holds of one
    /// header, it names both. Only the headers read before the bound is met
    /// count, and which those are depends on their order in the file: the
    /// refusal is damage when a damaged header is read before the bound is
    /// met, whether headers past the limit come before or after it. Headers
    /// past the limit that meet the bound on their own, before any damaged
    /// one is read, give the refusal below, which is still true of a file
    /// that is damaged further on.
    ///
    /// When none was damaged, some were past what this reader holds of one
    /// header, which a valid file can have (libhdf5 writes a version-1
    /// header across many chunks when attributes are added over many
    /// sessions), and so can damage to a size field, so the refusal is a
    /// [`past_limit`](source::past_limit) one, which says the file may be
    /// fine.
    pub(crate) fn unread_headers_past_cap(&self) -> FieldglassError {
        let mib = MAX_UNREAD_HEADER_BYTES >> 20;
        match (self.unread_damaged, self.unread_too_large) {
            (true, true) => FieldglassError::Parse(format!(
                "the object headers that could not be read came to more than {mib} MiB, so \
                 the file is not listed: some of them are damaged, and some are larger than \
                 this reader holds of one header"
            )),
            (true, false) => FieldglassError::Parse(format!(
                "the object headers that could not be read came to more than {mib} MiB; the \
                 file is too damaged to list"
            )),
            (false, _) => source::past_limit(UNREAD_HEADER_BYTES, MAX_UNREAD_HEADER_BYTES),
        }
    }
}

/// What [`Listing::unread_headers_past_cap`] counts, as
/// [`past_limit`](source::past_limit) names it.
const UNREAD_HEADER_BYTES: &str = "bytes in object headers it could not read";

/// How many bytes the object headers a listing leaves out may read between
/// them (#2403): four times the most one header may hold
/// ([`MAX_METADATA_BYTES`](source::MAX_METADATA_BYTES)). A sound file reads
/// none, as all its headers read.
const MAX_UNREAD_HEADER_BYTES: u64 = 4 * source::MAX_METADATA_BYTES;

/// The "this is not an HDF5 file" error, quoting the bytes that are there.
///
/// A source that cannot even be read for the quote still has to report the
/// magic failure rather than the read one — the caller asked whether this is
/// HDF5, and the answer is no either way.
fn not_hdf5<S: ByteSource + ?Sized>(source: &S) -> FieldglassError {
    let found = read_up_to(source, 0, HDF5_SIGNATURE.len()).unwrap_or_default();
    FieldglassError::invalid_magic("\\x89HDF\\r\\n\\x1a\\n", &found)
}

/// Find the file offset at which the HDF5 signature appears, if any.
///
/// HDF5 stores the signature at byte 0 or after a userblock, at 512, 1024,
/// 2048, … each doubled. A handful of fixed offsets rather than a scan
/// ([`fieldglass_core::HDF5_SIGNATURE_OFFSETS`]), so this is a bounded number
/// of small reads over any source rather than a walk of the whole file. The
/// search is `core`'s, so format detection finds exactly the files this does.
///
/// A failure of the source is an error, not "no signature" (#998).
pub(crate) fn find_signature<S: ByteSource + ?Sized>(
    source: &S,
) -> Result<Option<u64>, FieldglassError> {
    fieldglass_core::find_hdf5_signature(source)
}

/// Check that `source` is a file as [`Hdf5Probe::addressed`] returns it, with
/// its superblock at 0, before a superblock field is read from it.
///
/// A file with a userblock passed unwrapped has its superblock further in;
/// reading on would follow the addresses it states into the userblock's bytes.
fn superblock_at_base<S: ByteSource + ?Sized>(source: &S) -> Result<(), FieldglassError> {
    match find_signature(source)? {
        Some(0) => Ok(()),
        Some(at) => Err(FieldglassError::Parse(format!(
            "HDF5 superblock is at byte {at}, after a userblock: read the file \
             through Hdf5Probe::addressed, which makes its addresses offsets"
        ))),
        None => Err(not_hdf5(source)),
    }
}

#[cfg(test)]
/// Probe the HDF5 superblock: the signature, the version byte and the sizes,
/// checked as [`probe_at`] checks them.
pub(crate) fn probe<S: ByteSource + ?Sized>(source: &S) -> Result<Hdf5Probe, FieldglassError> {
    let off = find_signature(source)?.ok_or_else(|| not_hdf5(source))?;
    probe_at(source, off, &[])
}

/// How many bytes [`probe_at`] reads from the signature on: a version-1
/// superblock at 8-byte offsets and lengths up to the end of its root
/// group's object header address ([`v01_root_at`] plus 8), which is the most
/// a version-0 or -1 superblock needs, and more than a whole version-2 or -3
/// one at 8-byte offsets (twelve fixed bytes, four addresses and the
/// checksum, 48 bytes).
///
/// A fixed size, because the version and sizes are not known until the block
/// is read, and one request that reads 28 bytes past a version-2 or -3
/// superblock costs less than a second request for a version-0 or -1 root
/// entry (#2552). A file shorter than this is read to its end.
const SUPERBLOCK_HEAD: usize = 28 + 4 * 8 + 8 + 8;

/// How many bytes from the signature [`probe_at`] needs of the superblock
/// whose first bytes are `head`: through the checksum for a version 2 or 3,
/// through the root group's address for a version 0 or 1, at the sizes
/// `head` states. [`SUPERBLOCK_HEAD`] when `head` is too short to say, or
/// states a size this reader does not take, so the probe reads its usual
/// block and refuses what it finds there as it always has.
fn superblock_len(head: &[u8]) -> usize {
    let size = |at: usize| {
        head.get(at)
            .copied()
            .filter(|&s| is_read_size(s))
            .map(usize::from)
    };
    let need = match head.get(8) {
        Some(0 | 1) => size(13)
            .zip(size(14))
            .map(|(o, l)| v01_root_at(head[8], o, l) + o),
        Some(2 | 3) => size(9).map(|o| 12 + 4 * o + 4),
        _ => None,
    };
    need.unwrap_or(SUPERBLOCK_HEAD).min(SUPERBLOCK_HEAD)
}

/// Where a version-0 or -1 superblock states its root group's object header
/// address, from the signature, for offsets of `o` bytes and lengths of `l`
/// (II.A): 24 fixed bytes through the consistency flags, four bytes more in
/// version 1 (Indexed Storage Internal Node K and a reserved field), then the
/// base, free-space, end-of-file and driver-information addresses, and the
/// root symbol-table entry, whose link-name offset comes before the address.
///
/// The link-name offset is Size of Lengths wide, as libhdf5 reads and writes
/// it (`H5G_ent_decode`); the specification's table marks it Size of
/// Offsets, which differs only when the two sizes do (#922). `o` and `l` are
/// at most 8, so the sum is small.
fn v01_root_at(version: u8, o: usize, l: usize) -> usize {
    let fixed = if version == 1 { 28 } else { 24 };
    fixed + 4 * o + l
}

/// [`probe`] for a caller that has already found the signature, at `off`
/// ([`find_signature`]'s answer), so it is not searched for twice (#999).
///
/// `held` is what the caller has already read of the file from `off` on,
/// possibly nothing. When it holds as much of the superblock as the probe
/// reads ([`superblock_len`]), or the whole rest of the file, the probe reads
/// its superblock from it and makes no request (#2552).
///
/// A superblock that is damaged fails here, so the file fails at its
/// superblock rather than every object below it looking damaged (#2462): a
/// version-2 or -3 superblock whose checksum does not match, a size of
/// offsets or lengths that HDF5 does not use, and a zero group B-tree K in a
/// version-0 or -1 superblock ([`check_group_k`]).
pub(crate) fn probe_at<S: ByteSource + ?Sized>(
    source: &S,
    off: u64,
    held: &[u8],
) -> Result<Hdf5Probe, FieldglassError> {
    // Superblock fields after the 8-byte signature, common to all versions:
    //   off + 8  : superblock version (1 byte)
    //
    // For versions 0 and 1 the next two bytes are free-space + root group
    // symbol table version. For version 2 / 3 the layout is:
    //   off + 9  : size of offsets
    //   off + 10 : size of lengths
    //
    // For versions 0 / 1:
    //   off + 13 : size of offsets
    //   off + 14 : size of lengths
    //
    // We report sizes by branching on version.
    // The one bounded, plan-ahead read in the whole HDF5 path: the fields below
    // are all within 16 bytes of the signature, whatever the version. It asks
    // for a whole version-2 or -3 superblock at 8-byte offsets, so the
    // checksum is verified (#2462) and learning that a file has no extension
    // (#2331) costs no request of its own, and for a version-0 or -1
    // superblock through its root group's address (#2552).
    let need = off + 16;
    let whole_rest = held.len() as u64 == source.size().saturating_sub(off);
    let block = if whole_rest || held.len() >= superblock_len(held) {
        std::borrow::Cow::Borrowed(held)
    } else {
        read_head(source, off, SUPERBLOCK_HEAD)?
    };
    if block.len() < 16 {
        return Err(FieldglassError::Parse(format!(
            "HDF5 superblock truncated: need at least {need} bytes, have {}",
            source.size()
        )));
    }
    let version = block[8];
    let (offset_size, length_size) = match version {
        0 | 1 => {
            // HDF5 file format specification 3.0, II.A "Format Signature and
            // Superblock": in versions 0 and 1 the free-space information,
            // the root group symbol table entry and the shared header
            // messages each have a version of their own, and "the only value
            // currently valid" in each is 0.
            for (what, at) in [
                ("superblock free-space information", 9),
                ("superblock root group symbol table entry", 10),
                ("superblock shared header message format", 12),
            ] {
                check_version(what, block[at], 0, 0)?;
            }
            (block[13], block[14])
        }
        2 | 3 => (block[9], block[10]),
        // HDF5 file format specification 4.0, II.A "Format Signature and
        // Superblock": versions 0 to 3 are defined, so any other is a newer
        // edition.
        v => return Err(version_out_of_range("superblock", v, 0, 3)),
    };
    // The checksum is found by the size of offsets, so it is verified first
    // when that size is one this reader takes: a damaged byte anywhere in the
    // superblock, a size included, is then reported as the checksum failure
    // it is. Versions 0 and 1 have no checksum.
    if matches!(version, 2 | 3) && is_read_size(offset_size) {
        verify_superblock_checksum(&block, off, offset_size)?;
    }
    check_sizes(offset_size, length_size)?;
    if version < 2 {
        check_group_k(&block, off)?;
    }

    // The superblock's own Base Address field is not read: libhdf5 overrides
    // it with the signature's offset when they differ (`H5F__super_read`), and
    // the specification constrains the two to be equal.
    let mut probe = Hdf5Probe {
        base_address: off,
        ..Hdf5Probe::new(version, offset_size, length_size)
    };
    if matches!(version, 2 | 3) {
        // The addresses the checksum covered, from the block it was computed
        // over, so that the root and extension the traversal follows are the
        // ones checked (#2494). Twelve fixed bytes, then the base,
        // extension, end-of-file and root addresses, Size of Offsets each.
        let o = usize::from(offset_size);
        probe.extension_address = object_header::read_uint_le(&block, 12 + o, o)?;
        probe.root_address = Some(object_header::read_uint_le(&block, 12 + 3 * o, o)?);
    } else {
        probe.superblock_k = superblock_k(&block, version);
        // The root entry's address, from the same block as the K values the
        // walkers use, so it costs no request and both come from one version
        // of the file (#2552). A block that ends first leaves it to
        // `read_root_group_address`, which refuses the file as truncated.
        let o = usize::from(offset_size);
        let at = v01_root_at(version, o, usize::from(length_size));
        if block.len() >= at + o {
            probe.root_address = Some(object_header::read_uint_le(&block, at, o)?);
        }
    }
    Ok(probe)
}

/// Refuse a zero Group Leaf Node K or Group Internal Node K in the version-0
/// or -1 superblock in `block`, read from its signature at file offset `off`
/// (#2462).
///
/// HDF5 file format specification 3.0, II.A: each "must be greater than
/// zero", and libhdf5 refuses a zero ("bad symbol table leaf node 1/2 rank",
/// "bad 1/2 rank for btree internal nodes", `H5F__cache_superblock_deserialize`).
/// The Indexed Storage Internal Node K of version 1, and the K values a
/// version-2 or -3 file keeps in its extension, are not checked here: the
/// specification states no such rule for them and libhdf5 takes a zero, so a
/// zero there fails only the walker that meets a node ([`read_btree_k`]).
///
/// A block too short to hold the two fields is passed over: the root read,
/// which comes after them, refuses that superblock as truncated.
fn check_group_k(block: &[u8], off: u64) -> Result<(), FieldglassError> {
    for (what, at) in [("Group Leaf Node K", 16), ("Group Internal Node K", 18)] {
        if block.get(at..at + 2) == Some(&[0, 0]) {
            return Err(FieldglassError::Parse(format!(
                "HDF5 superblock at byte {off} is damaged: its {what} is 0, and the format \
                 specification requires it to be greater than zero"
            )));
        }
    }
    Ok(())
}

/// The B-tree K values of the version-0 or -1 superblock in `block`, read from
/// its signature: after the signature (8), four version bytes and a reserved
/// byte (8 to 12), the two sizes and a reserved byte (13 to 15), Group Leaf
/// Node K at 16 and Group Internal Node K at 18, then the consistency flags
/// (20 to 23) and, in version 1, Indexed Storage Internal Node K at 24
/// (II.A). Version 0 states no chunk K, so it takes the default.
///
/// `None` when `block` is too short to hold them, which only a file that
/// ends inside its superblock is: [`read_btree_k`] then reads the source and
/// refuses it as truncated.
fn superblock_k(block: &[u8], version: u8) -> Option<BtreeK> {
    let fields = block.get(16..if version == 1 { 26 } else { 20 })?;
    Some(BtreeK {
        group_leaf: u16_at(fields, 0),
        group_internal: u16_at(fields, 2),
        chunk_internal: if version == 1 {
            u16_at(fields, 8)
        } else {
            BtreeK::default().chunk_internal
        },
    })
}

/// Whether `size` is a size of offsets or lengths this reader reads: 2, 4 or
/// 8 bytes.
fn is_read_size(size: u8) -> bool {
    matches!(size, 2 | 4 | 8)
}

/// Hold the superblock's Size of Offsets and Size of Lengths to the widths
/// HDF5 uses (#1061, #2462).
///
/// The specification gives each as "the number of bytes used to store" an
/// address or a length and lists no widths. libhdf5 takes 2, 4, 8, 16 and 32
/// and refuses any other ("bad byte number in an address", "bad byte number
/// for object size", `H5F__superblock_prefix_decode`), so another width is a
/// damaged superblock. 16 and 32 are valid and not read here: no address or
/// length this reader holds is wider than 8 bytes.
fn check_sizes(offset_size: u8, length_size: u8) -> Result<(), FieldglassError> {
    for (what, size) in [("offset", offset_size), ("length", length_size)] {
        match size {
            2 | 4 | 8 => {}
            16 | 32 => {
                return Err(FieldglassError::UnsupportedSection(format!(
                    "HDF5 {what} size {size} is not read (only {what}s of up to 8 bytes are)"
                )));
            }
            _ => {
                return Err(FieldglassError::Parse(format!(
                    "HDF5 {what} size {size} is not one the format uses (2, 4, 8, 16 or 32)"
                )));
            }
        }
    }
    Ok(())
}

/// Verify a version-2 or -3 superblock's checksum, the Jenkins lookup3 hash
/// of every byte before it (II.A, and I.A "All checksums used in the format
/// are computed with the Jenkins' lookup3 algorithm"), as libhdf5 writes it
/// (`H5F__cache_superblock_serialize`) and checks it
/// (`H5F__cache_superblock_verify_chksum`). `block` is read from the signature,
/// at file offset `off`, and `offset_size` is one [`is_read_size`] takes.
fn verify_superblock_checksum(
    block: &[u8],
    off: u64,
    offset_size: u8,
) -> Result<(), FieldglassError> {
    // Twelve fixed bytes and four addresses, then the checksum.
    let checksum_at = 12 + 4 * usize::from(offset_size);
    let Some(stored) = block.get(checksum_at..checksum_at + 4) else {
        return Err(FieldglassError::Parse(format!(
            "HDF5 superblock at byte {off} truncated: version {} with {offset_size}-byte \
             offsets needs {} bytes and only {} remain",
            block[8],
            checksum_at + 4,
            block.len()
        )));
    };
    let stored = u32::from_le_bytes([stored[0], stored[1], stored[2], stored[3]]);
    let computed = object_header::checksum_lookup3(&block[..checksum_at]);
    if stored != computed {
        return Err(FieldglassError::Parse(format!(
            "HDF5 superblock at byte {off} is damaged: its checksum does not match \
             (stored {stored:#010x}, computed {computed:#010x})"
        )));
    }
    Ok(())
}

/// The little-endian `u16` at `at` of `bytes`, which the caller has sized.
fn u16_at(bytes: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([bytes[at], bytes[at + 1]])
}

/// Decode a B-tree 'K' values message body: the version, then the Indexed
/// Storage Internal Node K, Group Internal Node K and Group Leaf Node K.
fn btree_k_message(body: &[u8]) -> Result<BtreeK, FieldglassError> {
    if body.len() < 7 {
        return Err(FieldglassError::Parse(
            "B-tree 'K' values message too small".into(),
        ));
    }
    // HDF5 file format specification 4.0, IV.A.3.t "The B-tree 'K' Values
    // Message": only version 0 is defined.
    if body[0] != 0 {
        return Err(version_out_of_range(
            "B-tree 'K' values message",
            body[0],
            0,
            0,
        ));
    }
    Ok(BtreeK {
        chunk_internal: u16_at(body, 1),
        group_internal: u16_at(body, 3),
        group_leaf: u16_at(body, 5),
    })
}

/// File offset of the root group's object header, read from the superblock.
///
/// This is the bootstrap address the [`object_header`] walker and the
/// higher-layer group traversal (#38) start from. For superblock versions 0/1
/// it lives in the root-group symbol-table entry; for versions 2/3 it's a
/// dedicated superblock field. Either way the probe read it in the block it
/// checked, the one a version-2 or -3 checksum covered (#2494) or the one
/// holding the version-0 or -1 K values (#2552), so a probe read from a
/// superblock reads nothing here but the check that `source` is addressed.
/// Reading it is superblock-level work, not deep parsing, so it lives here
/// alongside [`probe`].
pub(crate) fn root_group_address<S: ByteSource + ?Sized>(
    source: &S,
    probe: &Hdf5Probe,
) -> Result<u64, FieldglassError> {
    // Memoized: the whole-file walk bootstraps from here, and it is on the hot
    // path of every metadata and decode call (#414). The check that `source`
    // is addressed runs before the memo binds and is skipped on a hit, so it
    // costs a request once per probe rather than once per call (#2552).
    probe.cache().root(
        source,
        || superblock_at_base(source),
        || read_root_group_address(source, probe),
    )
}

fn read_root_group_address<S: ByteSource + ?Sized>(
    source: &S,
    probe: &Hdf5Probe,
) -> Result<u64, FieldglassError> {
    // A probe read from a superblock has its sizes checked already; one
    // built by hand is checked here, before a field fails to read later as an
    // integer width.
    check_sizes(probe.offset_size, probe.length_size)?;
    let o = usize::from(probe.offset_size);
    let version = probe.superblock_version;
    let addr_off = match (version, probe.root_address) {
        // Read by the probe, from the block its checksum covered (#2494) or,
        // in version 0 or 1, the block it checked the K values in (#2552).
        (0..=3, Some(address)) => return defined_root(address, probe.offset_size),
        // A hand-built probe, or a file that ends before its root entry.
        (0 | 1, None) => v01_root_at(version, o, usize::from(probe.length_size)),
        // A hand-built probe of a version-2 or -3 superblock states no root.
        (2 | 3, None) => return defined_root(u64::MAX, probe.offset_size),
        (v, _) => return Err(version_out_of_range("superblock", v, 0, 3)),
    };
    let field = source::read_at(source, addr_off as u64, o)?;
    defined_root(
        object_header::read_uint_le(&field, 0, o)?,
        probe.offset_size,
    )
}

/// `address`, the root group's as the superblock states it, unless it is
/// undefined.
fn defined_root(address: u64, offset_size: u8) -> Result<u64, FieldglassError> {
    // All-ones is HDF5's "undefined address" sentinel; a valid file always has
    // a root group.
    if object_header::is_undefined_address(address, offset_size) {
        return Err(FieldglassError::Parse(
            "HDF5 superblock has no root-group address".into(),
        ));
    }
    Ok(address)
}

/// The superblock's version-1 B-tree "K" values, which bound how full a node
/// may be: a node holds at most 2K entries.
///
/// Group Leaf Node K bounds a symbol-table node, Group Internal Node K a group
/// B-tree node and Indexed Storage Internal Node K a chunk B-tree node, at
/// every level of the tree. That is how libhdf5 reads and writes them: it
/// refuses a B-tree node past 2K ("number of children is greater than
/// maximum", `H5B__cache_deserialize`), and a symbol-table node past 2K
/// overruns the buffer it sizes from Group Leaf Node K
/// (`H5G__cache_node_deserialize`). The reader does the same (#920).
///
/// The specification's superblock table words Group Leaf Node K as bounding
/// "each leaf node of a group B-tree", and only internal nodes by the other
/// two. Its own "Symbol Table Nodes" section splits a symbol-table node at 2K,
/// and libhdf5's default files hold level-0 group nodes of up to 32 entries,
/// past twice the default leaf K of 4, so the table's wording is not a bound
/// any writer keeps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub(crate) struct BtreeK {
    /// Group Leaf Node K: bounds a symbol-table node.
    pub group_leaf: u16,
    /// Group Internal Node K: bounds a group B-tree node.
    pub group_internal: u16,
    /// Indexed Storage Internal Node K: bounds a chunk B-tree node.
    pub chunk_internal: u16,
}

impl Default for BtreeK {
    /// The specification's defaults, which apply when a file states no other:
    /// a version-0 superblock has no chunk K, and a version-2 or -3 superblock
    /// states K only in an optional superblock-extension message.
    fn default() -> Self {
        Self {
            group_leaf: 4,
            group_internal: 16,
            chunk_internal: 32,
        }
    }
}

impl BtreeK {
    /// Entries a symbol-table node may hold.
    pub(crate) fn symbol_node_max(self) -> usize {
        2 * usize::from(self.group_leaf)
    }

    /// Entries a group B-tree node may hold.
    pub(crate) fn group_node_max(self) -> usize {
        2 * usize::from(self.group_internal)
    }

    /// Entries a chunk B-tree node may hold.
    pub(crate) fn chunk_node_max(self) -> usize {
        2 * usize::from(self.chunk_internal)
    }
}

/// The B-tree "K" values for this file, read once.
///
/// A version-0 or -1 superblock states the group values, and version 1 the
/// chunk value as well. A version-2 or -3 superblock states them in a B-tree
/// 'K' Values message in its superblock extension, when it has one; libhdf5
/// writes that message for any file created with values other than the
/// defaults (`H5F__super_init`).
pub(crate) fn btree_k<S: ByteSource + ?Sized>(
    source: &S,
    probe: &Hdf5Probe,
) -> Result<BtreeK, FieldglassError> {
    probe.cache().btree_k(
        source,
        || superblock_at_base(source),
        || read_btree_k(source, probe),
    )
}

fn read_btree_k<S: ByteSource + ?Sized>(
    source: &S,
    probe: &Hdf5Probe,
) -> Result<BtreeK, FieldglassError> {
    let k = match probe.superblock_version {
        // Taken from the block the probe read and checked, so a source
        // rewritten since serves the walkers no other K (#2540). A probe built
        // by hand, or one whose block ended first, reads them from the source.
        0 | 1 => match probe.superblock_k {
            Some(k) => k,
            None => {
                let version = probe.superblock_version;
                let block = source::read_at(source, 0, if version == 1 { 26 } else { 20 })?;
                superblock_k(&block, version).ok_or_else(|| {
                    FieldglassError::Parse("HDF5 superblock truncated before its B-tree K".into())
                })?
            }
        },
        2 | 3 => {
            let Some(extension) = probe.superblock_extension() else {
                return Ok(BtreeK::default());
            };
            let header = probe.header(source, extension)?;
            let Some(message) = header.messages.iter().find(|m| m.msg_type == MSG_BTREE_K) else {
                return Ok(BtreeK::default());
            };
            btree_k_message(&message.body)?
        }
        v => return Err(version_out_of_range("superblock", v, 0, 3)),
    };
    // A zero K is not refused here. A zero group K in a version-0 or -1
    // superblock was refused by the probe ([`check_group_k`]), as libhdf5
    // refuses it, in the block these K values come from. A zero chunk K or a
    // zero in the K message caps its nodes at no entries, so the walker that
    // uses it refuses any node it finds, and a file that never needs it still
    // opens, as libhdf5 opens it.
    Ok(k)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A structure version the format does not define below its first is
    /// damage; one above its newest may be a newer edition and is
    /// `unsupported` (#1061). The superblock and the B-tree 'K' message both
    /// define version 0, so nothing below it exists.
    #[test]
    fn a_superblock_or_k_message_version_above_the_newest_is_unsupported() {
        for v in [4u8, 9, 255] {
            let mut sb = HDF5_SIGNATURE.to_vec();
            sb.push(v);
            sb.extend_from_slice(&[0u8; 16]);
            let err = probe(&sb).unwrap_err();
            assert!(
                matches!(&err, FieldglassError::UnsupportedSection(m) if m.contains("newer edition")),
                "superblock {v}: {err:?}"
            );
            let mut k = vec![v];
            k.extend_from_slice(&[0u8; 6]);
            let err = btree_k_message(&k).unwrap_err();
            assert!(
                matches!(err, FieldglassError::UnsupportedSection(_)),
                "K message {v}"
            );
        }
        for v in 0u8..=3 {
            let mut sb = HDF5_SIGNATURE.to_vec();
            sb.push(v);
            sb.extend_from_slice(&[0u8; 16]);
            assert!(
                !matches!(probe(&sb), Err(FieldglassError::UnsupportedSection(_))),
                "superblock {v} is defined"
            );
        }
        assert!(btree_k_message(&[0u8; 7]).is_ok());
    }

    /// Store a fresh checksum in the version-2 or -3 superblock at the start
    /// of `bytes`, at 8-byte offsets, over the 44 bytes before it.
    fn rechecksum_superblock(bytes: &mut [u8]) {
        let sum = object_header::checksum_lookup3(&bytes[..44]);
        bytes[44..48].copy_from_slice(&sum.to_le_bytes());
    }

    /// A whole version-2 or -3 superblock at 8-byte offsets, with its
    /// checksum: the base address, `extension`, the end of the file and the
    /// root group's header address.
    fn synth_v23(version: u8, extension: u64) -> Vec<u8> {
        let mut v = HDF5_SIGNATURE.to_vec();
        v.extend_from_slice(&[version, 8, 8, 0]);
        for address in [0, extension, 48, 48u64] {
            v.extend_from_slice(&address.to_le_bytes());
        }
        v.extend_from_slice(&[0; 4]);
        rechecksum_superblock(&mut v);
        v
    }

    fn synth(version: u8, size_offsets_v01: bool) -> Vec<u8> {
        // Build a fake superblock: signature, version, then a block of zeros
        // long enough to cover offset/length size fields at either layout.
        let mut v = Vec::new();
        v.extend_from_slice(&HDF5_SIGNATURE);
        v.push(version);
        v.extend_from_slice(&[0u8; 8]); // padding to land at off+9..=off+16
        // Place offset_size = 8 / length_size = 8 at the version-appropriate
        // slot. signature is 8 bytes, so off=0; field offsets are absolute.
        if size_offsets_v01 {
            v[13] = 8;
            v[14] = 8;
        } else {
            v[9] = 8;
            v[10] = 8;
        }
        v
    }

    #[test]
    fn probe_v0() {
        let bytes = synth(0, true);
        let p = probe(&bytes).unwrap();
        assert_eq!(p.superblock_version, 0);
        assert_eq!(p.offset_size, 8);
        assert_eq!(p.length_size, 8);
    }

    /// The probe learns from its own read whether a version-2 or -3
    /// superblock locates an extension, so a listing need not ask (#2331).
    #[test]
    fn the_probe_knows_whether_the_superblock_locates_an_extension() {
        assert_eq!(
            probe(&synth_v23(2, u64::MAX))
                .unwrap()
                .superblock_extension(),
            None
        );
        assert_eq!(
            probe(&synth_v23(2, 0x30)).unwrap().superblock_extension(),
            Some(0x30)
        );
        assert_eq!(
            probe(&synth_v23(3, u64::MAX))
                .unwrap()
                .superblock_extension(),
            None
        );
        assert_eq!(probe(&synth(0, true)).unwrap().superblock_extension(), None);
        // At 4-byte offsets the field lies within the block too.
        let mut short = HDF5_SIGNATURE.to_vec();
        short.extend_from_slice(&[2, 4, 8, 0]);
        for address in [0u32, u32::MAX, 32, 32] {
            short.extend_from_slice(&address.to_le_bytes());
        }
        let sum = object_header::checksum_lookup3(&short);
        short.extend_from_slice(&sum.to_le_bytes());
        assert_eq!(probe(&short).unwrap().superblock_extension(), None);
    }

    #[test]
    fn probe_v2() {
        let bytes = synth_v23(2, u64::MAX);
        let p = probe(&bytes).unwrap();
        assert_eq!(p.superblock_version, 2);
        assert_eq!(p.offset_size, 8);
        assert_eq!(p.length_size, 8);
    }

    /// A version-0 or -1 superblock with the given sizes, through the root
    /// group's symbol-table entry: its link-name offset at Size of Lengths,
    /// then the header address at Size of Offsets (#922).
    fn synth_v01_root(version: u8, o: u8, l: u8, root: u64) -> Vec<u8> {
        let mut v = HDF5_SIGNATURE.to_vec();
        v.push(version);
        v.extend_from_slice(&[0u8; 15]); // through the consistency flags
        v[13] = o;
        v[14] = l;
        v[16] = 4; // Group Leaf Node K
        v[18] = 16; // Group Internal Node K
        if version == 1 {
            v.extend_from_slice(&[0u8; 4]); // indexed-storage K + reserved
        }
        v.resize(v.len() + 4 * usize::from(o), 0xFF); // four addresses
        v.extend_from_slice(&0u64.to_le_bytes()[..usize::from(l)]); // name offset
        v.extend_from_slice(&root.to_le_bytes()[..usize::from(o)]);
        v
    }

    #[test]
    fn root_entry_name_offset_is_length_sized() {
        for version in [0, 1] {
            for (o, l) in [(8, 4), (4, 8), (8, 8), (4, 4)] {
                let bytes = synth_v01_root(version, o, l, 0x1234);
                let p = probe(&bytes).unwrap();
                assert_eq!(
                    read_root_group_address(&bytes, &p).unwrap(),
                    0x1234,
                    "version {version}, sizes ({o}, {l})"
                );
            }
        }
    }

    /// 16- and 32-byte offsets and lengths are valid and not read (#1061).
    /// Any width but those and 2, 4 and 8 is one libhdf5 refuses, so the
    /// superblock is damaged (#2462): the probe refuses it, and so does the
    /// root read for a probe built by hand.
    #[test]
    fn a_wide_size_is_unsupported_and_an_undefined_one_is_corrupt() {
        let bytes = vec![0u8; 256];
        for (what, sized) in [
            ("offset", (|n| (n, 8)) as fn(u8) -> (u8, u8)),
            ("length", |n| (8, n)),
        ] {
            for n in [16, 32] {
                let (o, l) = sized(n);
                let err = read_root_group_address(&bytes, &Hdf5Probe::new(2, o, l)).unwrap_err();
                assert!(
                    matches!(&err, FieldglassError::UnsupportedSection(m)
                        if m.contains(&format!("{what} size {n}"))),
                    "{what} size {n}: {err:?}"
                );
                let err = probe(&synth_v01_sizes(o, l)).unwrap_err();
                assert!(
                    matches!(err, FieldglassError::UnsupportedSection(_)),
                    "{what} size {n}: {err:?}"
                );
            }
            for n in [0, 1, 3, 5, 6, 7, 9, 12, 255] {
                let (o, l) = sized(n);
                let refused =
                    format!("HDF5 {what} size {n} is not one the format uses (2, 4, 8, 16 or 32)");
                let err = read_root_group_address(&bytes, &Hdf5Probe::new(2, o, l)).unwrap_err();
                assert!(
                    matches!(&err, FieldglassError::Parse(m) if *m == refused),
                    "{what} size {n}: {err:?}"
                );
                for version in [0, 1] {
                    let mut file = synth_v01_sizes(o, l);
                    file[8] = version;
                    let err = probe(&file).unwrap_err();
                    assert!(
                        matches!(&err, FieldglassError::Parse(m) if *m == refused),
                        "version {version}, {what} size {n}: {err:?}"
                    );
                }
            }
            for n in [2, 4, 8] {
                let (o, l) = sized(n);
                assert!(probe(&synth_v01_sizes(o, l)).is_ok(), "{what} size {n}");
            }
        }
    }

    /// A version-0 superblock's first sixteen bytes with the given sizes.
    fn synth_v01_sizes(o: u8, l: u8) -> Vec<u8> {
        let mut v = synth(0, true);
        v[13] = o;
        v[14] = l;
        v
    }

    /// A version-2 or -3 superblock is checked against its checksum, so a
    /// damaged byte anywhere in it, its sizes included, fails the probe and
    /// names where the superblock is (#2462).
    #[test]
    fn a_version_2_or_3_superblock_that_fails_its_checksum_is_refused() {
        for version in [2, 3] {
            let good = synth_v23(version, u64::MAX);
            assert!(probe(&good).is_ok(), "version {version}");
            for at in 9..48 {
                let mut bad = good.clone();
                bad[at] ^= 0x01;
                let err = probe(&bad).unwrap_err();
                assert!(
                    matches!(&err, FieldglassError::Parse(m)
                        if m.starts_with("HDF5 superblock at byte 0 is damaged: its checksum \
                            does not match")
                        || (at == 9 && m.contains("offset size 9"))),
                    "version {version}, byte {at}: {err:?}"
                );
            }
            // Cut short of its checksum.
            let err = probe(&good[..47]).unwrap_err();
            assert!(
                matches!(&err, FieldglassError::Parse(m) if m.contains("needs 48 bytes and only 47 remain")),
                "version {version}: {err:?}"
            );
        }
    }

    #[test]
    fn missing_signature_errors() {
        let bytes = vec![0u8; 32];
        let err = probe(&bytes).unwrap_err();
        assert!(matches!(err, FieldglassError::InvalidMagic { .. }));
    }

    #[test]
    fn truncated_superblock_errors() {
        let mut bytes = HDF5_SIGNATURE.to_vec();
        bytes.push(0); // version
        // Only 9 bytes total — well short of off+16.
        let err = probe(&bytes).unwrap_err();
        assert!(matches!(err, FieldglassError::Parse(_)));
    }

    // Moved from `tests/hdf5_btree_k.rs` (#1076): `btree_k`, `BtreeK` and the
    // group listing are crate-private.
    //
    // A version-1 B-tree node holds at most 2K entries, with K taken from the
    // file (#920).
    //
    // The superblock states Group Leaf Node K (symbol-table nodes), Group
    // Internal Node K (group B-tree nodes) and, from version 1, Indexed Storage
    // Internal Node K (chunk B-tree nodes). A version-2 superblock states them in
    // a B-tree 'K' Values message in its superblock extension. libhdf5 refuses a
    // node past 2K; so does the reader, and before #920 it took any count up to
    // 65,535.
    //
    // Fixtures from `tools/build_hdf5_btree_k_fixtures.py`: written with
    // `H5Pset_sym_k(32, 8)` and `H5Pset_istore_k(64)`, so every kind of node is
    // fuller than the default K allows. A reader that capped at the defaults, or
    // read K from the wrong bytes, refuses them. The version-1 file is then
    // patched to a K just large enough for its fullest node, and one less, to
    // show each walker's cap sits at exactly 2K.
    mod btree_k_fixtures {
        use crate::hdf5::group::{list_group_children, list_root_children};
        use crate::hdf5::{BtreeK, btree_k, root_group_address};
        use crate::{NetcdfBacking, NetcdfReader};
        use fieldglass_core::bytes::ByteRange;
        use fieldglass_core::testing::Recording;
        use serde_json::Value;

        const SB1: &[u8] = include_bytes!("../tests/fixtures/hdf5_btree_k_sb1.h5");
        const SB1_ORACLE: &str = include_str!("../tests/fixtures/hdf5_btree_k_sb1.h5.oracle.json");
        const SB2: &[u8] = include_bytes!("../tests/fixtures/hdf5_btree_k_sb2.h5");
        const SB2_ORACLE: &str = include_str!("../tests/fixtures/hdf5_btree_k_sb2.h5.oracle.json");

        /// The fixtures' stated K (group leaf, group internal, chunk), pinned as
        /// well as read from the oracle.
        const STATED: (u16, u16, u16) = (8, 32, 64);

        fn triple(k: BtreeK) -> (u16, u16, u16) {
            (k.group_leaf, k.group_internal, k.chunk_internal)
        }

        /// Where a version-1 superblock states each K: Group Leaf Node K, Group
        /// Internal Node K, Indexed Storage Internal Node K.
        const LEAF_K_AT: usize = 16;
        const INTERNAL_K_AT: usize = 18;
        const CHUNK_K_AT: usize = 24;

        /// Open `bytes`, walk every group and decode `v`, as far as it gets.
        fn read(bytes: &[u8]) -> Result<(Vec<String>, Vec<Option<f64>>), String> {
            let reader = NetcdfReader::from_bytes(bytes.to_vec()).map_err(|e| e.to_string())?;
            let meta = reader.hdf5_metadata().map_err(|e| e.to_string())?;
            // An object left out is refused, with its reason (#2403).
            if let Some(left_out) = meta.unsupported.first() {
                return Err(format!("{}: {}", left_out.name, left_out.reason));
            }
            let v = meta
                .variables
                .iter()
                .find(|v| v.name == "v")
                .ok_or("no variable v")?;
            let values = reader
                .decode_variable_raw(v.decode_index)
                .map_err(|e| e.to_string())?;
            let NetcdfBacking::Hdf5(probe) = reader.backing() else {
                return Err("not HDF5".into());
            };
            let mut members: Vec<String> = list_root_children(bytes, probe)
                .map_err(|e| e.to_string())?
                .into_iter()
                .map(|c| c.name)
                .collect();
            members.sort_unstable();
            Ok((members, values))
        }

        fn oracle_values(oracle: &Value) -> Vec<Option<f64>> {
            oracle["v"]
                .as_array()
                .unwrap()
                .iter()
                .map(Value::as_f64)
                .collect()
        }

        fn fullest(oracle: &Value, kind: &str) -> u16 {
            u16::try_from(oracle["fullest_nodes"][kind].as_u64().unwrap()).unwrap()
        }

        #[test]
        fn nodes_past_the_default_k_read_under_the_stated_k() {
            for (bytes, oracle, version) in [(SB1, SB1_ORACLE, 1u8), (SB2, SB2_ORACLE, 2)] {
                let oracle: Value = serde_json::from_str(oracle).unwrap();
                let source = oracle["source"].as_str().unwrap();
                let reader = NetcdfReader::from_bytes(bytes.to_vec()).expect("opens");
                let NetcdfBacking::Hdf5(probe) = reader.backing() else {
                    panic!("{source}: expected HDF5");
                };
                assert_eq!(probe.superblock_version, version, "{source}");
                assert_eq!(triple(btree_k(bytes, probe).unwrap()), STATED, "{source}");

                // Every chunk sits in one node of 100, past the default 2 x 32.
                assert_eq!(fullest(&oracle, "chunk_node"), 100, "{source}");
                let (members, values) = read(bytes).unwrap_or_else(|e| panic!("{source}: {e}"));
                assert_eq!(values, oracle_values(&oracle), "{source}");
                let want: Vec<String> = oracle["root_members"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|m| m.as_str().unwrap().to_owned())
                    .collect();
                assert_eq!(members, want, "{source}");
            }

            // The version-1 file's groups are symbol-table groups, fuller than the
            // default 2 x 4 entries per symbol-table node and 2 x 16 per group
            // node.
            let oracle: Value = serde_json::from_str(SB1_ORACLE).unwrap();
            assert!(fullest(&oracle, "symbol_node") > 8);
            assert!(fullest(&oracle, "group_node") > 32);
            let reader = NetcdfReader::from_bytes(SB1.to_vec()).unwrap();
            let NetcdfBacking::Hdf5(probe) = reader.backing() else {
                unreachable!()
            };
            let wide = list_root_children(SB1, probe)
                .unwrap()
                .into_iter()
                .find(|c| c.name == "wide")
                .expect("group wide");
            // Its 296 members are soft links, which a listing skips; walking their
            // nodes is the point.
            assert_eq!(oracle["wide_links"], 296);
            assert!(
                list_group_children(SB1, wide.object_header_address, probe)
                    .unwrap()
                    .is_empty()
            );
        }

        /// The version-1 fixture with the K at `at` replaced by `k`.
        fn with_k(at: usize, k: u16) -> Vec<u8> {
            let mut bytes = SB1.to_vec();
            bytes[at..at + 2].copy_from_slice(&k.to_le_bytes());
            bytes
        }

        #[test]
        fn each_walker_holds_a_node_at_2k_and_refuses_one_past_it() {
            let oracle: Value = serde_json::from_str(SB1_ORACLE).unwrap();
            let cases = [
                (LEAF_K_AT, "symbol_node", "symbol-table node"),
                (INTERNAL_K_AT, "group_node", "group B-tree node"),
                (CHUNK_K_AT, "chunk_node", "chunk B-tree node"),
            ];
            for (at, kind, named) in cases {
                let entries = fullest(&oracle, kind);
                // The K whose 2K the fullest node fills exactly.
                assert_eq!(entries % 2, 0, "{kind}: {entries}");
                let k = entries / 2;
                read(&with_k(at, k)).unwrap_or_else(|e| panic!("{kind} at K = {k}: {e}"));
                let err = read(&with_k(at, k - 1)).expect_err(kind);
                assert!(
                    err.contains(&format!(
                        "{named} holds {entries} entries, more than 2K = {}",
                        2 * (k - 1)
                    )),
                    "{kind} at K = {}: {err}",
                    k - 1
                );
            }
        }

        #[test]
        fn a_zero_k_refuses_only_the_nodes_it_bounds() {
            // A zero group K is damage the superblock shows, and fails the
            // file when it opens, as libhdf5 refuses it (#2462).
            for (at, named) in [
                (LEAF_K_AT, "Group Leaf Node K"),
                (INTERNAL_K_AT, "Group Internal Node K"),
            ] {
                let err = NetcdfReader::from_bytes(with_k(at, 0)).expect_err(named);
                assert!(
                    matches!(&err, fieldglass_core::FieldglassError::Parse(m)
                        if *m == format!("HDF5 superblock at byte 0 is damaged: its {named} is \
                            0, and the format specification requires it to be greater than zero")),
                    "{named}: {err:?}"
                );
            }
            // A zero chunk K allows an empty node and nothing else. It is
            // refused where a walker uses it, not when the file opens:
            // libhdf5 does not check a zero chunk K, so a file whose chunk K is
            // zero lists, and fails only at a chunk B-tree decode.
            let err = read(&with_k(CHUNK_K_AT, 0)).expect_err("chunk K");
            assert!(
                err.contains("chunk B-tree node") && err.contains("more than 2K = 0"),
                "{err}"
            );
            let bytes = with_k(CHUNK_K_AT, 0);
            let reader = NetcdfReader::from_bytes(bytes.clone()).unwrap();
            let meta = reader.hdf5_metadata().expect("lists with a zero chunk K");
            assert!(meta.variables.iter().any(|v| v.name == "v"));
        }

        /// A version-0 or -1 superblock's K values come from the probe's read
        /// of the superblock, so the walkers cost no request for them (#2540).
        /// Before, they were read again, at bytes 16 to 26.
        #[test]
        fn the_k_values_cost_no_request_of_their_own() {
            let source = Recording::new(SB1);
            let reader = NetcdfReader::from_source(&source).expect("opens");
            let meta = reader.hdf5_metadata().expect("lists");
            let v = meta.variables.iter().find(|v| v.name == "v").expect("v");
            reader
                .decode_variable_raw(v.decode_index)
                .expect("v decodes");
            // Reads that take any of the K values without the signature
            // before them: a read of the K fields on their own.
            let k_reads = |reads: Vec<ByteRange>| {
                reads
                    .into_iter()
                    .filter(|r| r.start > 0 && r.start < 26 && r.start + r.len > 16)
                    .count()
            };
            assert!(
                source.reads().iter().any(|r| r.start == 0 && r.len >= 26),
                "the probe reads the superblock's head: {:?}",
                source.reads()
            );
            assert_eq!(k_reads(source.reads()), 0, "{:?}", source.reads());

            // A cold probe, whose memo has not seen them, reads nothing but
            // the check that the superblock is at 0.
            let NetcdfBacking::Hdf5(probe) = reader.backing() else {
                unreachable!()
            };
            let cold = probe.clone();
            source.clear();
            assert_eq!(triple(btree_k(&source, &cold).unwrap()), STATED);
            assert!(
                source.reads().iter().all(|r| r.start + r.len <= 8),
                "{:?}",
                source.reads()
            );
        }

        /// The K values are the probe's own, so two files that differ only in
        /// them have probes that differ, in equality and in `Debug`.
        #[test]
        fn the_k_values_are_part_of_the_probe() {
            let probe_of = |bytes: &[u8]| match NetcdfReader::from_bytes(bytes.to_vec())
                .expect("opens")
                .backing()
            {
                NetcdfBacking::Hdf5(probe) => probe.clone(),
                _ => unreachable!(),
            };
            let (stated, other) = (probe_of(SB1), probe_of(&with_k(CHUNK_K_AT, 63)));
            assert_eq!(probe_of(SB1), stated);
            assert_ne!(other, stated);
            assert_ne!(format!("{other:?}"), format!("{stated:?}"));
        }

        /// A version-0 file at 8-byte sizes: its root entry's address is at
        /// bytes 64 to 72, past the 48 bytes the probe used to read.
        const SB0: &[u8] = include_bytes!("../tests/fixtures/hdf5_no_userblock_earliest.h5");

        /// Where `bytes`, a version-0 or -1 superblock at 8-byte sizes, states
        /// its root group's address: 24 + 4·8 + 8 in version 0, four bytes
        /// later in version 1.
        fn root_field(bytes: &[u8]) -> std::ops::Range<u64> {
            assert_eq!((bytes[13], bytes[14]), (8, 8), "8-byte sizes");
            let at = match bytes[8] {
                0 => 64,
                1 => 68,
                v => panic!("version {v}"),
            };
            at..at + 8
        }

        /// A version-0 or -1 superblock's root entry comes from the probe's
        /// read of the superblock, with its K values, so it costs no request
        /// of its own (#2552). Before, it was read again, eight bytes at
        /// `root_field`. And the check that the source is the file the probe
        /// addresses runs once per probe for the root and once for the K
        /// values, not once per call.
        #[test]
        fn the_root_entry_costs_no_request_of_its_own() {
            for (name, bytes) in [("sb0", SB0), ("sb1", SB1)] {
                let field = root_field(bytes);
                let source = Recording::new(bytes);
                let reader = NetcdfReader::from_source(&source).expect("opens");
                let meta = reader.hdf5_metadata().expect("lists");
                let v = meta.variables.iter().find(|v| v.name == "v").expect("v");
                reader
                    .decode_variable_raw(v.decode_index)
                    .expect("v decodes");
                let reads = source.reads();
                let probe_read = ByteRange::new(0, super::SUPERBLOCK_HEAD as u64);
                assert_eq!(
                    reads.iter().filter(|r| **r == probe_read).count(),
                    1,
                    "{name}: the probe reads through the root entry: {reads:?}"
                );
                let root_reads = reads
                    .iter()
                    .filter(|r| r.start > 0 && r.start < field.end && r.start + r.len > field.start)
                    .count();
                assert_eq!(root_reads, 0, "{name}: {reads:?}");
                let signature_checks = reads.iter().filter(|r| **r == ByteRange::new(0, 8));
                assert_eq!(signature_checks.count(), 2, "{name}: {reads:?}");

                // A cold probe reads nothing but the check that the
                // superblock is at 0, and a warm one not even that.
                let NetcdfBacking::Hdf5(probe) = reader.backing() else {
                    unreachable!()
                };
                let cold = probe.clone();
                source.clear();
                let root = root_group_address(&source, &cold).unwrap();
                let stated = u64::from_le_bytes(
                    bytes[field.start as usize..field.end as usize]
                        .try_into()
                        .unwrap(),
                );
                assert_eq!(root, stated, "{name}");
                assert_eq!(source.reads(), [ByteRange::new(0, 8)], "{name}");
                source.clear();
                assert_eq!(root_group_address(&source, &cold).unwrap(), root);
                assert_eq!(
                    btree_k(&source, &cold).unwrap(),
                    btree_k(bytes, probe).unwrap()
                );
                assert_eq!(
                    btree_k(&source, &cold).unwrap(),
                    btree_k(bytes, probe).unwrap()
                );
                assert_eq!(source.reads(), [ByteRange::new(0, 8)], "{name}");
            }
        }

        /// Opening a file whose superblock is at 0 reads the classic header's
        /// first window, and the probe takes its superblock from it when the
        /// window holds what the probe needs (#2552): a whole version-2 or -3
        /// superblock at 8-byte offsets is 48 bytes, so its open is one
        /// request. A version-0 or -1 root entry at 8-byte sizes ends past
        /// the window, so the probe reads its 76 bytes. Before, the probe read
        /// `(0, 48)` again after the window for every version.
        #[test]
        fn an_open_reads_the_superblock_from_the_first_window() {
            let latest: &[u8] = include_bytes!("../tests/fixtures/hdf5_no_userblock_latest.h5");
            let window = ByteRange::new(0, 64);
            let probe_read = ByteRange::new(0, super::SUPERBLOCK_HEAD as u64);
            for (name, bytes, want) in [
                ("sb2", SB2, vec![window]),
                ("latest", latest, vec![window]),
                ("sb0", SB0, vec![window, probe_read]),
                ("sb1", SB1, vec![window, probe_read]),
            ] {
                let source = Recording::new(bytes);
                let reader = NetcdfReader::from_source(&source).expect("opens");
                assert_eq!(source.reads(), want, "{name}");
                // The probe is the one a read of its own makes.
                let NetcdfBacking::Hdf5(probe) = reader.backing() else {
                    unreachable!()
                };
                assert_eq!(*probe, crate::hdf5::probe(bytes).unwrap(), "{name}");
            }

            // A version-2 superblock cut short of its checksum, in a file
            // shorter than the window, is refused as the probe refuses it.
            let short = Recording::new(&SB2[..47]);
            let err = NetcdfReader::from_source(&short).expect_err("truncated");
            assert_eq!(short.reads(), [ByteRange::new(0, 47)]);
            assert!(
                err.to_string()
                    .contains("needs 48 bytes and only 47 remain"),
                "{err}"
            );
            // And one whose checksum fails in the window is refused too.
            let mut bad = SB2.to_vec();
            bad[30] ^= 1;
            let err = NetcdfReader::from_source(&bad[..]).expect_err("checksum");
            assert!(err.to_string().contains("checksum does not match"), "{err}");
        }

        /// The first window is the probe's only when it held the signature
        /// itself. Here the file's first read has byte 0 zeroed and every
        /// later read is clean, as if the file was rewritten between them:
        /// the window holds no signature, the search at 0 finds one, and the
        /// probe must read its superblock from the file the search saw, not
        /// parse the window it never checked. The file opens as the clean
        /// one does.
        #[test]
        fn a_signature_found_by_the_search_is_not_probed_in_the_window() {
            use fieldglass_core::FieldglassError;
            use fieldglass_core::bytes::ByteSource;
            use std::borrow::Cow;
            use std::sync::atomic::{AtomicUsize, Ordering};

            struct FirstReadZeroed(AtomicUsize);
            impl ByteSource for FirstReadZeroed {
                fn size(&self) -> u64 {
                    SB2.len() as u64
                }
                fn read(&self, range: ByteRange) -> Result<Cow<'_, [u8]>, FieldglassError> {
                    let got = SB2.read(range)?;
                    if self.0.fetch_add(1, Ordering::Relaxed) > 0 || range.start > 0 {
                        return Ok(got);
                    }
                    let mut out = got.into_owned();
                    if let Some(first) = out.first_mut() {
                        *first = 0;
                    }
                    Ok(Cow::Owned(out))
                }
            }

            let reader = NetcdfReader::from_source(FirstReadZeroed(AtomicUsize::new(0)))
                .expect("opens as the file the search saw");
            let NetcdfBacking::Hdf5(probe) = reader.backing() else {
                panic!("expected HDF5");
            };
            assert_eq!(*probe, crate::hdf5::probe(SB2).unwrap());
        }

        /// What the probe needs of a superblock, by its version and sizes.
        #[test]
        fn the_superblock_length_follows_the_version_and_sizes() {
            let head = |version: u8, at: &[(usize, u8)]| {
                let mut h = vec![0u8; 16];
                h[8] = version;
                for &(i, v) in at {
                    h[i] = v;
                }
                h
            };
            let len = super::superblock_len;
            assert_eq!(len(&head(0, &[(13, 8), (14, 8)])), 72);
            assert_eq!(len(&head(1, &[(13, 8), (14, 8)])), 76);
            assert_eq!(len(&head(0, &[(13, 4), (14, 2)])), 24 + 16 + 2 + 4);
            assert_eq!(len(&head(1, &[(13, 2), (14, 8)])), 28 + 8 + 8 + 2);
            assert_eq!(len(&head(2, &[(9, 8)])), 48);
            assert_eq!(len(&head(3, &[(9, 4)])), 32);
            // Sizes this reader does not take, an unknown version, or a head
            // too short to say: the usual block.
            assert_eq!(len(&head(2, &[(9, 16)])), super::SUPERBLOCK_HEAD);
            assert_eq!(len(&head(0, &[(13, 8), (14, 3)])), super::SUPERBLOCK_HEAD);
            assert_eq!(len(&head(4, &[])), super::SUPERBLOCK_HEAD);
            assert_eq!(len(&SB1[..8]), super::SUPERBLOCK_HEAD);
            assert_eq!(len(&SB1[..13]), super::SUPERBLOCK_HEAD);
        }

        /// A file that ends inside its root entry still probes, and its root
        /// is then read from the source and refused as truncated. One that
        /// ends at the entry's last byte has its root from the probe.
        #[test]
        fn a_file_that_ends_before_its_root_entry_is_refused_as_truncated() {
            for bytes in [SB0, SB1] {
                let field = root_field(bytes);
                let end = field.end as usize;
                let whole = crate::hdf5::probe(&bytes[..end]).expect("probes");
                let source = Recording::new(&bytes[..end]);
                assert_eq!(
                    root_group_address(&source, &whole).unwrap(),
                    root_group_address(bytes, &whole).unwrap()
                );
                assert_eq!(source.reads(), [ByteRange::new(0, 8)]);

                let short = &bytes[..end - 1];
                let probe = crate::hdf5::probe(short).expect("probes");
                let err = root_group_address(short, &probe).unwrap_err();
                assert!(err.to_string().contains("exceeds source size"), "{err}");
            }
        }

        /// A probe built by hand holds no root, so a version-0 or -1 root is
        /// read from the source at its own offset.
        #[test]
        fn a_hand_built_probe_reads_the_root_entry_from_the_source() {
            for (version, bytes) in [(0, SB0), (1, SB1)] {
                let field = root_field(bytes);
                let probe = crate::hdf5::Hdf5Probe::new(version, 8, 8);
                let source = Recording::new(bytes);
                let read = crate::hdf5::probe(bytes).unwrap();
                assert_eq!(
                    root_group_address(&source, &probe).unwrap(),
                    root_group_address(bytes, &read).unwrap()
                );
                assert_eq!(
                    source.reads(),
                    [
                        ByteRange::new(0, 8),
                        ByteRange::new(field.start, field.end - field.start)
                    ]
                );
            }
        }

        /// A raw userblock file passed by mistake is refused without binding
        /// the memo to it, so the file as the probe addresses it is still
        /// served from the memo, with no signature check after the first.
        #[test]
        fn a_raw_userblock_file_does_not_bind_the_memo() {
            let file: &[u8] = include_bytes!("../tests/fixtures/hdf5_userblock_earliest.h5");
            let probe = crate::hdf5::probe(file).unwrap();
            assert_eq!(probe.base_address, 512);
            let source = Recording::new(file);
            for _ in 0..2 {
                let err = root_group_address(&source, &probe).unwrap_err();
                assert!(err.to_string().contains("after a userblock"), "{err}");
            }
            let addressed = probe.addressed(&source);
            source.clear();
            let root = root_group_address(&addressed, &probe).unwrap();
            let checks = |reads: Vec<ByteRange>| {
                reads
                    .into_iter()
                    .filter(|r| *r == ByteRange::new(512, 8))
                    .count()
            };
            assert_eq!(checks(source.reads()), 1, "{:?}", source.reads());
            source.clear();
            assert_eq!(root_group_address(&addressed, &probe).unwrap(), root);
            assert_eq!(checks(source.reads()), 0, "{:?}", source.reads());
        }

        /// The memo serves a root or K values without the check only to the
        /// file it was filled from: another source, here one that is not
        /// HDF5, is checked and refused.
        #[test]
        fn a_memo_hit_is_served_only_to_its_own_file() {
            let probe = crate::hdf5::probe(SB1).unwrap();
            root_group_address(SB1, &probe).unwrap();
            btree_k(SB1, &probe).unwrap();
            let other = vec![0u8; SB1.len()];
            for err in [
                root_group_address(&other[..], &probe).unwrap_err(),
                btree_k(&other[..], &probe).unwrap_err(),
            ] {
                assert!(
                    matches!(err, fieldglass_core::FieldglassError::InvalidMagic { .. }),
                    "{err:?}"
                );
            }
        }

        /// A probe built by hand holds no K values, so they are read from the
        /// source it is given, and a source that ends before them is refused.
        #[test]
        fn a_hand_built_probe_reads_the_k_values_from_the_source() {
            let probe = crate::hdf5::Hdf5Probe::new(1, 8, 8);
            assert_eq!(triple(btree_k(SB1, &probe).unwrap()), STATED);
            let mut short = SB1[..24].to_vec();
            assert!(
                btree_k(&short[..], &probe).is_err(),
                "ends before the chunk K"
            );
            short.truncate(20);
            let v0 = crate::hdf5::Hdf5Probe::new(0, 8, 8);
            assert_eq!(
                triple(btree_k(&short[..], &v0).unwrap()),
                (
                    STATED.0,
                    STATED.1,
                    crate::hdf5::BtreeK::default().chunk_internal
                ),
                "version 0 states no chunk K"
            );
        }

        #[test]
        fn a_version_2_superblock_without_an_extension_takes_the_default_k() {
            // Clear the superblock extension address (after twelve fixed bytes and
            // the base address), and checksum the superblock again so it still
            // reads (#2462).
            let mut bytes = SB2.to_vec();
            bytes[20..28].fill(0xFF);
            super::rechecksum_superblock(&mut bytes);
            let reader = NetcdfReader::from_bytes(bytes.clone()).unwrap();
            let NetcdfBacking::Hdf5(probe) = reader.backing() else {
                unreachable!()
            };
            assert_eq!(btree_k(&bytes[..], probe).unwrap(), BtreeK::default());
            assert_eq!(triple(BtreeK::default()), (4, 16, 32));
            // So the 100-entry chunk node the stated K allowed is now refused.
            let err = read(&bytes).expect_err("default K");
            assert!(
                err.contains("chunk B-tree node holds 100 entries, more than 2K = 64"),
                "{err}"
            );
        }
    }

    // Moved from `tests/hdf5_huge_objects.rs` (#1076): a group's own links and
    // one object's attribute listing are crate-private. Dense attribute and
    // link storage holding a huge fractal-heap object (#899): an attribute or
    // link message larger than its heap's maximum managed size (4 KB) is
    // stored outside the heap's blocks and found through the heap's
    // huge-object B-tree. Fixtures from
    // `tools/build_netcdf4_huge_attribute_fixture.py`; provenance in
    // `tests/fixtures/NOTICE.md`.
    mod huge_objects {
        use crate::hdf5::attribute::list_attributes;
        use crate::hdf5::group::{list_group_children, list_root_children};
        use crate::hdf5::{Hdf5Probe, probe};
        use serde_json::Value;

        const LINKS: &[u8] = include_bytes!("../tests/fixtures/hdf5_huge_link_name.h5");
        const LINKS_ORACLE: &str =
            include_str!("../tests/fixtures/hdf5_huge_link_name.h5.oracle.json");
        /// Dataset `v` with ten dense attributes, two of whose records name one
        /// huge object.
        const SHARED_HUGE: &[u8] =
            include_bytes!("../tests/fixtures/hdf5_shared_huge_attribute.h5");
        const HUGE_ONLY: &[u8] = include_bytes!("../tests/fixtures/hdf5_huge_only_heaps.h5");
        const HUGE_ONLY_ORACLE: &str =
            include_str!("../tests/fixtures/hdf5_huge_only_heaps.h5.oracle.json");

        fn probe_of(bytes: &[u8]) -> Hdf5Probe {
            probe(bytes).expect("an HDF5 file")
        }

        #[test]
        fn a_huge_link_name_is_read() {
            let oracle: Value = serde_json::from_str(LINKS_ORACLE).unwrap();
            let want: Vec<String> = oracle["g_links"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_str().unwrap().to_string())
                .collect();
            assert!(want.iter().any(|n| n.len() == 5000));
            let p = probe_of(LINKS);
            let g = list_root_children(LINKS, &p)
                .unwrap()
                .into_iter()
                .find(|c| c.name == "g")
                .expect("group g");
            let mut got: Vec<String> = list_group_children(LINKS, g.object_header_address, &p)
                .expect("g's links list")
                .into_iter()
                .map(|c| c.name)
                .collect();
            got.sort();
            assert_eq!(got, want);
        }

        #[test]
        fn two_records_naming_one_huge_object_read_it_once() {
            // Each record's object used to be read in full: 15,000 records
            // naming one 1 MB attribute made a 1.9 MB file use 34 GB. A listing
            // now reads each object once and refuses a second name for it.
            // The fixture's builder left the leaf's checksum stale, which is
            // refused first (#2518), so it is re-checksummed here, as a
            // writer naming one object twice would leave it: ten 17-byte
            // records after the six-byte prefix.
            let mut file = SHARED_HUGE.to_vec();
            let leaf = file
                .windows(4)
                .position(|w| w == b"BTLF")
                .expect("the name index's leaf");
            let end = leaf + 6 + 10 * 17;
            let sum = super::object_header::checksum_lookup3(&file[leaf..end]);
            assert_ne!(
                file[end..end + 4],
                sum.to_le_bytes(),
                "the builder left it stale"
            );
            file[end..end + 4].copy_from_slice(&sum.to_le_bytes());
            let file = file.as_slice();
            let source = fieldglass_core::testing::Recording::new(file);
            let p = probe_of(file);
            let v = list_root_children(file, &p)
                .unwrap()
                .into_iter()
                .find(|c| c.name == "v")
                .expect("dataset v");
            let err = list_attributes(&source, v.object_header_address, &p)
                .expect_err("two names for one huge object");
            assert!(err.to_string().contains("huge heap object"), "{err}");
            let big_reads = source.reads().iter().filter(|r| r.len >= 5000).count();
            assert_eq!(big_reads, 1, "the 5,000-byte object is read once");
        }

        /// The link half of `tests/hdf5_huge_objects.rs`'s
        /// `heaps_holding_only_huge_objects_are_read`: libhdf5 gives a heap its
        /// root block on the first managed insert, so a heap of only huge
        /// objects has none, and the reader refused it (#907).
        #[test]
        fn a_link_heap_holding_only_huge_objects_is_read() {
            let oracle: Value = serde_json::from_str(HUGE_ONLY_ORACLE).unwrap();
            let p = probe_of(HUGE_ONLY);
            let children = list_root_children(HUGE_ONLY, &p).expect("the root lists");
            let g = children.iter().find(|c| c.name == "g").expect("group g");
            let mut links: Vec<(char, usize)> =
                list_group_children(HUGE_ONLY, g.object_header_address, &p)
                    .expect("g's links list")
                    .into_iter()
                    .map(|c| (c.name.chars().next().unwrap(), c.name.len()))
                    .collect();
            links.sort();
            let want: Vec<(char, usize)> = oracle["g_links"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| {
                    (
                        v[0].as_str().unwrap().chars().next().unwrap(),
                        v[1].as_u64().unwrap() as usize,
                    )
                })
                .collect();
            assert_eq!(links, want);
        }
    }

    // Moved from `tests/hdf5_userblock.rs` (#1076): the addressed view, the
    // root-group address, the root listing and the traversal counter are
    // crate-private. Fixtures from `tools/build_hdf5_userblock_fixtures.py`:
    // a root of a contiguous `v` on the dimension scales `y` and `x` and a
    // chunked `c`, written by h5py with `userblock_size=512`, in the earliest
    // and the latest format.
    mod userblock {
        use crate::hdf5::group::list_root_children;
        use crate::hdf5::root_group_address;
        use crate::{NetcdfBacking, NetcdfReader};

        const USERBLOCK: [&[u8]; 2] = [
            include_bytes!("../tests/fixtures/hdf5_userblock_earliest.h5"),
            include_bytes!("../tests/fixtures/hdf5_userblock_latest.h5"),
        ];

        /// Everything a host sees of one file: each variable's name, dimensions,
        /// attributes and decoded values, sorted by name.
        type Contents = Vec<(String, Vec<String>, String, Vec<Option<f64>>)>;

        fn contents(reader: &NetcdfReader) -> Contents {
            let view = reader.view().expect("view");
            let mut out: Vec<_> = view
                .vars
                .iter()
                .map(|v| {
                    (
                        v.name().to_string(),
                        v.array.dimensions.clone(),
                        format!("{:?}", v.array.attributes),
                        reader.decode_variable_raw(v.decode_index).expect("decodes"),
                    )
                })
                .collect();
            out.sort_by(|a, b| a.0.cmp(&b.0));
            out
        }

        #[test]
        fn the_low_level_walk_takes_the_file_as_the_probe_addresses_it() {
            for userblock in USERBLOCK {
                let reader = NetcdfReader::from_bytes(userblock.to_vec()).unwrap();
                let NetcdfBacking::Hdf5(probe) = reader.backing() else {
                    panic!("expected HDF5");
                };
                // Unwrapped, the superblock is not at 0: an error naming the
                // fix, not a walk of the userblock's bytes.
                let err = root_group_address(userblock, probe).unwrap_err();
                assert!(
                    err.to_string().contains("Hdf5Probe::addressed"),
                    "unexpected error: {err}"
                );
                let file = probe.addressed(userblock);
                let mut names: Vec<String> = list_root_children(&file, probe)
                    .expect("lists")
                    .into_iter()
                    .map(|c| c.name)
                    .collect();
                names.sort();
                assert_eq!(names, ["c", "v", "x", "y"]);
            }
        }

        #[test]
        fn the_traversal_memo_holds_across_calls_on_a_file_with_a_userblock() {
            // The addressed view has an identity of its own, so the memo binds
            // to it and a second pass walks nothing again. A view that declined
            // an identity would still read correctly, but re-walk the file on
            // every call.
            for userblock in USERBLOCK {
                let reader = NetcdfReader::from_bytes(userblock.to_vec()).unwrap();
                let NetcdfBacking::Hdf5(probe) = reader.backing() else {
                    panic!("expected HDF5");
                };
                let first = contents(&reader);
                let walked = probe.traversals();
                assert!(walked > 0);
                assert_eq!(contents(&reader), first);
                assert_eq!(probe.traversals(), walked, "the second pass re-walked");
            }
        }
    }
}

/// HDF5 metadata a ranged source can declare far larger than it holds (#997).
///
/// Each test takes a committed fixture, rewrites one length field to claim
/// gigabytes, and opens it through [`NetcdfReader::from_source`] over a source
/// that declares a terabyte and holds the fixture. Before #997 each of these
/// lengths was bounded only by the declared size, so the reader asked for the
/// gigabytes in one read. Now each is refused before the read, as a listing
/// too large (the file may be fine or damaged, #2472), and no read anywhere near the claimed
/// length is made.
///
/// The tests live in the crate rather than under `tests/` because a rewritten
/// version-2 header or B-tree leaf has to carry a fresh checksum, and the
/// checksum is the crate's own.
#[cfg(test)]
mod declared_tests {
    use fieldglass_core::FieldglassError;
    use fieldglass_core::array::{ArrayError, LeftOutCause};
    use fieldglass_core::bytes::MAX_WINDOW_BYTES;
    use fieldglass_core::testing::{Declared, Recording};

    use super::object_header::checksum_lookup3;
    use super::source::MAX_METADATA_BYTES;
    use crate::NetcdfReader;

    /// What a test makes a field claim: well past every cap, and far more than any
    /// one read the source allows.
    const CLAIM: u64 = 1 << 32;

    /// What the source declares itself to be: enough to hold [`CLAIM`] anywhere.
    const DECLARED: u64 = 1 << 40;

    /// An address in the declared file well past the bytes a fixture holds,
    /// where an object [`CLAIM`] bytes long overlaps nothing the reader reads.
    const PAST_THE_HELD_BYTES: u64 = 1 << 36;

    const EARLIEST: &[u8] = include_bytes!("../tests/fixtures/hdf5_no_userblock_earliest.h5");
    const LATEST: &[u8] = include_bytes!("../tests/fixtures/hdf5_no_userblock_latest.h5");
    const HUGE_ATTRIBUTES: &[u8] = include_bytes!("../tests/fixtures/netcdf4_huge_attributes.nc");

    /// Open `file` over a source that declares [`DECLARED`] bytes and resolve its
    /// metadata, returning the outcome and the longest single read asked for.
    fn open_declared(file: &[u8]) -> (Result<(), FieldglassError>, u64) {
        let source = Recording::new(Declared::new(file, DECLARED));
        let outcome = NetcdfReader::from_source(&source).and_then(|r| r.hdf5_metadata().map(drop));
        let longest = source.reads().iter().map(|r| r.len).max().unwrap_or(0);
        (outcome, longest)
    }

    /// The rewritten `file` is refused before the claimed read, and the
    /// fixture it came from resolves over the same declared source. A child's
    /// header past the cap is left out as one this reader does not hold
    /// (#2403); the root group's is the file's, refused as too large.
    fn assert_refused_before_the_read(original: &[u8], file: &[u8], what: &str) {
        let (outcome, _) = open_declared(original);
        outcome.expect("the fixture itself resolves over a declared source");

        let source = Recording::new(Declared::new(file, DECLARED));
        let outcome = NetcdfReader::from_source(&source).and_then(|r| r.hdf5_metadata());
        let longest = source.reads().iter().map(|r| r.len).max().unwrap_or(0);
        match outcome {
            Ok(meta) => assert!(
                meta.unsupported
                    .iter()
                    .any(|u| u.cause == LeftOutCause::Unsupported
                        && u.reason
                            .ends_with("The file may be fine, or it may be damaged.")),
                "{:?}",
                meta.unsupported
            ),
            Err(err) => {
                assert!(
                    matches!(
                        &err,
                        FieldglassError::Array(ArrayError::ListingMayBeTooLarge { what: w, limit, .. })
                            if *w == what && *limit == MAX_METADATA_BYTES
                    ),
                    "{err:?}"
                );
                assert!(
                    err.to_string()
                        .ends_with("The file may be fine, or it may be damaged."),
                    "{err}"
                );
            }
        }
        assert!(
            longest <= MAX_WINDOW_BYTES as u64,
            "read {longest} bytes at once"
        );
    }

    /// The parse error a length naming `what` gets when it runs past the end
    /// of the file.
    fn past_the_end(err: &FieldglassError, what: &str) -> bool {
        matches!(err, FieldglassError::Parse(m) if *m == format!("{what} runs past end of file"))
    }

    /// The parse error a variable's chunk gets when it runs past the end of
    /// the file, at the address `field` states (#2458).
    fn data_past_the_end(err: &FieldglassError, field: &str) -> bool {
        matches!(
            err.kind(),
            FieldglassError::Parse(m) if m.contains(&format!("({field}) run past the end of the "))
        )
    }

    /// The same rewritten `file`, opened from a buffer, is corrupt rather than
    /// too large: its claim runs past the end of the bytes in hand, so the
    /// header naming `what` is checked against the end of the file before
    /// its size meets the cap (#1017). That is damage to the one object, so
    /// it is left out and the rest of the file is listed (#2403), unless it
    /// is the root group's header, which is the file's and still fails it.
    fn assert_corrupt_over_a_buffer(file: &[u8], what: &str) {
        let meta = match NetcdfReader::from_bytes(file.to_vec()).and_then(|r| r.hdf5_metadata()) {
            Ok(meta) => meta,
            Err(err) => {
                assert!(past_the_end(&err, what), "{err:?}");
                return;
            }
        };
        let past = FieldglassError::Parse(format!("{what} runs past end of file")).to_string();
        assert!(
            meta.unsupported.iter().any(|u| {
                u.cause == LeftOutCause::UnreadableMetadata && u.reason.ends_with(&past)
            }),
            "{:?}",
            meta.unsupported
        );
    }

    fn u32_at(file: &[u8], at: usize) -> u32 {
        u32::from_le_bytes(file[at..at + 4].try_into().unwrap())
    }

    fn u64_at(file: &[u8], at: usize) -> u64 {
        u64::from_le_bytes(file[at..at + 8].try_into().unwrap())
    }

    fn put(file: &mut [u8], at: usize, bytes: &[u8]) {
        file[at..at + bytes.len()].copy_from_slice(bytes);
    }

    /// Every offset `needle` starts at in `file`.
    fn find_all(file: &[u8], needle: &[u8]) -> Vec<usize> {
        file.windows(needle.len())
            .enumerate()
            .filter(|(_, w)| *w == needle)
            .map(|(i, _)| i)
            .collect()
    }

    const HEADER: &str = "bytes in one HDF5 object header";

    /// A version-1 header whose size field claims gigabytes (#997): its chunk 0
    /// was read whole at that size.
    #[test]
    fn a_v1_header_size_past_the_cap_is_refused_before_the_read() {
        // The dataset header at 800, whose 4-byte size field follows the
        // version, reserved byte, message count and reference count.
        let mut file = EARLIEST.to_vec();
        assert_eq!(file[800], 1, "a version-1 header");
        assert_eq!(u32_at(&file, 808), 256);
        put(&mut file, 808, &(u32::MAX - 15).to_le_bytes());
        assert_refused_before_the_read(EARLIEST, &file, HEADER);
        assert_corrupt_over_a_buffer(&file, "object header");
    }

    /// A version-1 continuation message claiming a gigabyte-long chunk.
    #[test]
    fn a_v1_continuation_past_the_cap_is_refused_before_the_read() {
        // The continuation message body in the header at 800: an 8-byte address
        // then an 8-byte length.
        let mut file = EARLIEST.to_vec();
        let length = u64_at(&file, 880);
        assert!(
            (1..4096).contains(&length),
            "a continuation length: {length}"
        );
        assert!(u64_at(&file, 872) < file.len() as u64, "its address");
        put(&mut file, 880, &CLAIM.to_le_bytes());
        assert_refused_before_the_read(EARLIEST, &file, HEADER);
        assert_corrupt_over_a_buffer(&file, "object-header continuation chunk");
    }

    /// Where a version-2 header's chunk-0 size field sits, how wide it is, and
    /// where its messages start: `(size_at, width, messages_at)`.
    fn v2_chunk0(file: &[u8], at: usize) -> (usize, usize, usize) {
        assert_eq!(&file[at..at + 4], b"OHDR");
        let flags = file[at + 5];
        let mut pos = at + 6;
        if flags & 0x20 != 0 {
            pos += 16;
        }
        if flags & 0x10 != 0 {
            pos += 4;
        }
        let width = 1usize << (flags & 0x03);
        (pos, width, pos + width)
    }

    /// A version-2 header whose chunk-0 size field claims gigabytes. The read
    /// came before the checksum is checked, so the checksum is left as it is.
    #[test]
    fn a_v2_chunk0_size_past_the_cap_is_refused_before_the_read() {
        let mut file = LATEST.to_vec();
        let headers = find_all(&file, b"OHDR");
        assert!(!headers.is_empty());
        // Widen the first header's size field to four bytes and claim gigabytes.
        let at = headers[0];
        let (size_at, _, _) = v2_chunk0(&file, at);
        file[at + 5] = (file[at + 5] & !0x03) | 0x02;
        put(&mut file, size_at, &(u32::MAX - 15).to_le_bytes());
        assert_refused_before_the_read(LATEST, &file, HEADER);
        assert_corrupt_over_a_buffer(&file, "object header");
    }

    /// A version-2 continuation message claiming a gigabyte-long `OCHK` chunk,
    /// in a chunk 0 re-checksummed so it verifies.
    #[test]
    fn a_v2_continuation_past_the_cap_is_refused_before_the_read() {
        let mut file = LATEST.to_vec();
        let mut patched = false;
        for at in find_all(&file, b"OHDR") {
            let (size_at, width, messages_at) = v2_chunk0(&file, at);
            let mut size = 0usize;
            for (i, &b) in file[size_at..size_at + width].iter().enumerate() {
                size |= usize::from(b) << (8 * i);
            }
            let checksum_at = messages_at + size;
            assert_eq!(
                checksum_lookup3(&file[at..checksum_at]),
                u32_at(&file, checksum_at),
                "chunk 0 of the header at {at} is where it was found"
            );
            // Messages are type(1) size(2) flags(1): the fixture tracks no
            // creation order.
            assert_eq!(file[at + 5] & 0x04, 0);
            let mut pos = messages_at;
            while pos + 4 <= checksum_at {
                let msg_type = file[pos];
                let len = usize::from(u16::from_le_bytes([file[pos + 1], file[pos + 2]]));
                if msg_type == 0x10 {
                    // Address (8) then length (8).
                    put(&mut file, pos + 4 + 8, &CLAIM.to_le_bytes());
                    let sum = checksum_lookup3(&file[at..checksum_at]);
                    put(&mut file, checksum_at, &sum.to_le_bytes());
                    patched = true;
                    break;
                }
                pos += 4 + len;
            }
            if patched {
                break;
            }
        }
        assert!(patched, "the fixture has a version-2 continuation");
        assert_refused_before_the_read(LATEST, &file, HEADER);
        assert_corrupt_over_a_buffer(&file, "object-header continuation chunk");
    }

    /// `netcdf4_huge_attributes.nc` with each huge heap object, the global
    /// `history` and `t`'s `comment`, claiming gigabytes in its huge-object
    /// B-tree record. Each record's leaf (type 1: address, length, ID, eight
    /// bytes each, one record) is re-checksummed so it verifies.
    fn huge_attributes_past_the_cap() -> Vec<u8> {
        let mut file = HUGE_ATTRIBUTES.to_vec();
        let leaves: Vec<usize> = find_all(&file, b"BTLF")
            .into_iter()
            .filter(|&at| {
                file[at + 5] == 1 && checksum_lookup3(&file[at..at + 30]) == u32_at(&file, at + 30)
            })
            .collect();
        assert_eq!(leaves.len(), 2, "the global and the variable heap");
        for (n, leaf) in leaves.into_iter().enumerate() {
            let length = u64_at(&file, leaf + 6 + 8);
            assert!(
                (4096..65536).contains(&length),
                "a huge object's length: {length}"
            );
            // Each object moves past the bytes held, into a part of the
            // declared file nothing else is read from, so it is well formed:
            // in the file and overlapping nothing. Only its length is wrong.
            put(
                &mut file,
                leaf + 6,
                &(PAST_THE_HELD_BYTES << n).to_le_bytes(),
            );
            put(&mut file, leaf + 6 + 8, &CLAIM.to_le_bytes());
            let sum = checksum_lookup3(&file[leaf..leaf + 30]);
            put(&mut file, leaf + 30, &sum.to_le_bytes());
        }
        file
    }

    /// The metadata of `file` over a declared source, what it reports not
    /// read, its variable `t`'s values, and the longest single read. `t` is
    /// decoded by the slot it has in the fixture.
    fn resolve_declared(
        file: &[u8],
    ) -> (
        super::dimensions::Hdf5Metadata,
        super::dimensions::AttributesNotRead,
        Vec<Option<f64>>,
        u64,
    ) {
        let t = NetcdfReader::from_bytes(HUGE_ATTRIBUTES.to_vec())
            .and_then(|r| r.hdf5_metadata())
            .expect("the fixture resolves")
            .variables
            .into_iter()
            .find(|v| v.name == "t")
            .expect("t")
            .decode_index;
        let source = Recording::new(Declared::new(file, DECLARED));
        let reader = NetcdfReader::from_source(&source).expect("the file opens");
        let (meta, unread) = reader
            .hdf5_metadata_with_unread()
            .expect("the metadata resolves");
        let values = reader.decode_variable_raw(t).expect("t decodes");
        let longest = source.reads().iter().map(|r| r.len).max().unwrap_or(0);
        (meta, unread, values, longest)
    }

    fn names(attributes: &[super::attribute::Hdf5Attribute]) -> Vec<&str> {
        attributes.iter().map(|a| a.name.as_str()).collect()
    }

    /// What `t` is said to lack when one of its dense attributes is past the
    /// heap-object cap: its name is in the message not read.
    fn one_attribute_past_the_cap() -> String {
        let cap = FieldglassError::Array(ArrayError::listing_may_be_too_large(
            "bytes in one HDF5 heap object",
            MAX_METADATA_BYTES,
            None,
        ));
        format!("an attribute not read: {cap}")
    }

    /// A dense attribute past the heap-object cap is skipped, and the file
    /// kept (#997): the global `history` and `t`'s `comment` each claim
    /// gigabytes, and the file still lists its variables, their other
    /// attributes and dimensions, and decodes, with no long read. `t` stays
    /// listed, as 0.6.0 promised for anything but a datatype outside the
    /// decoded subset (#1681), and the report beside the metadata says it
    /// lacks an attribute, and why, as it says of the globals (#1569, #1604).
    #[test]
    fn an_attribute_past_the_cap_is_skipped_reported_and_the_file_kept() {
        let (before, unread, values, _) = resolve_declared(HUGE_ATTRIBUTES);
        assert_eq!(values, [Some(1.0), Some(2.0), Some(3.0), Some(4.0)]);
        let t_before = before.variables.iter().find(|v| v.name == "t").unwrap();
        assert!(names(&before.global_attributes).contains(&"history"));
        assert!(names(&t_before.attributes).contains(&"comment"));
        assert_eq!(t_before.dimensions, ["x"]);
        assert!(before.unsupported.is_empty(), "{:?}", before.unsupported);
        assert!(unread.is_empty(), "{unread:?}");

        let (after, unread, values, longest) = resolve_declared(&huge_attributes_past_the_cap());
        assert_eq!(values, [Some(1.0), Some(2.0), Some(3.0), Some(4.0)]);
        assert!(
            longest <= MAX_WINDOW_BYTES as u64,
            "read {longest} bytes at once"
        );
        assert!(after.unsupported.is_empty(), "{:?}", after.unsupported);
        let t_after = after.variables.iter().find(|v| v.name == "t").unwrap();
        let without = |all: Vec<&str>, gone: &str| -> Vec<String> {
            all.into_iter()
                .filter(|n| *n != gone)
                .map(str::to_owned)
                .collect()
        };
        assert_eq!(
            names(&after.global_attributes),
            without(names(&before.global_attributes), "history")
        );
        assert_eq!(
            names(&t_after.attributes),
            without(names(&t_before.attributes), "comment")
        );
        assert_eq!(t_after.dimensions, t_before.dimensions);
        assert_eq!(t_after.decode_index, t_before.decode_index);
        assert_eq!(after.dimensions, before.dimensions);
        assert_eq!(
            unread.variable("t"),
            Some(one_attribute_past_the_cap().as_str())
        );
        assert_eq!(unread.global(), Some(one_attribute_past_the_cap().as_str()));
        // A message past the cap is not read, so neither is its name: it is
        // counted, not named (#2059).
        let names = unread.global_names().expect("named with the note");
        assert_eq!(
            (
                names.names().count(),
                names.read_in_part().count(),
                names.unnamed()
            ),
            (0, 0, 1)
        );
        assert_eq!(unread.variables().count(), 1, "{unread:?}");
    }

    /// The attributes of the root group and of `t` in `file` over a declared
    /// source, as `list_attributes` returns them and with the note
    /// `list_attributes_with_unread` gives beside them, which must list the
    /// same attributes.
    fn listed_alone(
        file: &[u8],
    ) -> [(
        Vec<String>,
        Option<crate::hdf5::attribute::UnreadAttributes>,
    ); 2] {
        let source = Declared::new(file, DECLARED);
        let reader = NetcdfReader::from_source(&source).expect("the file opens");
        let crate::NetcdfBacking::Hdf5(probe) = &reader.backing else {
            panic!("expected the HDF5 backing");
        };
        let root = super::root_group_address(&source, probe).expect("the root");
        let t = super::group::list_root_children(&source, probe)
            .expect("the root lists")
            .into_iter()
            .find(|c| c.name == "t")
            .expect("t")
            .object_header_address;
        [root, t].map(|address| {
            let listed = super::attribute::list_attributes(&source, address, probe)
                .expect("the attributes list");
            let (with, note) =
                super::attribute::list_attributes_with_unread(&source, address, probe)
                    .expect("the attributes list with their note");
            assert_eq!(with, listed, "the same list either way");
            let names = listed.into_iter().map(|a| a.name).collect();
            (names, note)
        })
    }

    /// A dense attribute past the heap-object cap leaves `list_attributes`
    /// returning the rest, as in 0.6.0 (#997, #1689), and
    /// `list_attributes_with_unread` counts it among the unread: its name is
    /// in the part not read.
    #[test]
    fn a_listing_with_an_attribute_past_the_cap_returns_the_rest() {
        let [(root_before, note), (t_before, t_note)] = listed_alone(HUGE_ATTRIBUTES);
        assert!(
            root_before.iter().any(|n| n == "history"),
            "{root_before:?}"
        );
        assert!(t_before.iter().any(|n| n == "comment"), "{t_before:?}");
        assert_eq!((note, t_note), (None, None));

        let [(root, note), (t, t_note)] = listed_alone(&huge_attributes_past_the_cap());
        let without = |all: &[String], gone: &str| -> Vec<String> {
            all.iter().filter(|n| *n != gone).cloned().collect()
        };
        assert_eq!(root, without(&root_before, "history"));
        assert_eq!(t, without(&t_before, "comment"));
        assert!(!t.is_empty(), "t keeps its other attributes");
        for note in [note, t_note] {
            let note = note.expect("the attribute past the cap is counted");
            assert_eq!(note.to_string(), one_attribute_past_the_cap());
            assert_eq!(note.unnamed(), 1);
            assert_eq!(note.names().count(), 0, "its name is in the part not read");
        }
    }

    /// A dense link past the heap-object cap is skipped, and the group kept
    /// (#997): `hdf5_huge_link_name.h5`'s one huge link, a subgroup with a
    /// 5,000-character name, claims gigabytes in its huge-object record.
    #[test]
    fn a_link_past_the_cap_is_skipped_and_the_group_kept() {
        const HUGE_LINK: &[u8] = include_bytes!("../tests/fixtures/hdf5_huge_link_name.h5");
        let mut file = HUGE_LINK.to_vec();
        let leaf = find_all(&file, b"BTLF")
            .into_iter()
            .find(|&at| {
                file[at + 5] == 1 && checksum_lookup3(&file[at..at + 30]) == u32_at(&file, at + 30)
            })
            .expect("a one-record huge-object leaf");
        assert!((4096..65536).contains(&u64_at(&file, leaf + 6 + 8)));
        put(&mut file, leaf + 6, &PAST_THE_HELD_BYTES.to_le_bytes());
        put(&mut file, leaf + 6 + 8, &CLAIM.to_le_bytes());
        let sum = checksum_lookup3(&file[leaf..leaf + 30]);
        put(&mut file, leaf + 30, &sum.to_le_bytes());

        let (outcome, _) = open_declared(HUGE_LINK);
        outcome.expect("the fixture resolves");
        let (outcome, longest) = open_declared(&file);
        outcome.expect("the group resolves without its oversized link");
        assert!(
            longest <= MAX_WINDOW_BYTES as u64,
            "read {longest} bytes at once"
        );
    }

    /// `huge_attributes_past_the_cap` with `t`'s `DIMENSION_LIST` name-index
    /// record pointed at the oversized `comment`. With `drop_comment`, the
    /// `comment` record is taken out of the index, so one record names the
    /// object; without it, two do.
    fn dimension_list_past_the_cap(drop_comment: bool) -> Vec<u8> {
        let mut file = huge_attributes_past_the_cap();
        // `t`'s attribute name index is one leaf: signature, version, type,
        // then type-8 records of heap ID(8), flags(1), creation order(4) and
        // the name's lookup3 hash(4), then a checksum.
        let record = |file: &[u8], name: &str| -> usize {
            let hash = checksum_lookup3(name.as_bytes()).to_le_bytes();
            let at = find_all(file, &hash);
            assert_eq!(at.len(), 1, "one record names {name}");
            at[0] - 13
        };
        let dimension_list = record(&file, "DIMENSION_LIST");
        let comment = record(&file, "comment");
        let id: [u8; 8] = file[comment..comment + 8].try_into().unwrap();
        put(&mut file, dimension_list, &id);

        let leaf = find_all(&file, b"BTLF")
            .into_iter()
            .rfind(|&at| at < dimension_list && file[at + 5] == 8)
            .expect("the attribute name leaf");
        // Its header: signature, version, type, node size(4), record size(2),
        // depth(2), split and merge percents, root address(8), root record
        // count(2), total record count(8), then a checksum.
        let header = find_all(&file, b"BTHD")
            .into_iter()
            .find(|&at| file[at + 5] == 8 && u64_at(&file, at + 16) == leaf as u64)
            .expect("the attribute name index");
        let count = usize::from(u16::from_le_bytes([file[header + 24], file[header + 25]]));
        let mut records = leaf + 6 + 17 * count;
        assert_eq!(
            checksum_lookup3(&HUGE_ATTRIBUTES[leaf..records]),
            u32_at(&file, records),
            "the leaf's checksum"
        );
        if drop_comment {
            file.copy_within(comment + 17..records, comment);
            records -= 17;
            let count = (count - 1) as u16;
            put(&mut file, header + 24, &count.to_le_bytes());
            put(&mut file, header + 26, &u64::from(count).to_le_bytes());
            let sum = checksum_lookup3(&file[header..header + 34]);
            put(&mut file, header + 34, &sum.to_le_bytes());
        }
        let sum = checksum_lookup3(&file[leaf..records]);
        put(&mut file, records, &sum.to_le_bytes());
        file
    }

    /// A `DIMENSION_LIST` past the heap-object cap is the attribute skipped
    /// (#997): `t` keeps its values and gets the axis a variable with no
    /// `DIMENSION_LIST` does, here the scale `x` of its length, as netCDF-C
    /// puts such an axis (#2752). It stays listed (#1681), and
    /// the report says it lacks an attribute whose name was not read, so a
    /// host can say why its axis is anonymous (#1569, #1604).
    #[test]
    fn a_dimension_list_past_the_cap_falls_back_to_phony_dimensions() {
        let file = dimension_list_past_the_cap(true);
        let (meta, unread, values, longest) = resolve_declared(&file);
        assert_eq!(values, [Some(1.0), Some(2.0), Some(3.0), Some(4.0)]);
        assert!(
            longest <= MAX_WINDOW_BYTES as u64,
            "read {longest} bytes at once"
        );
        assert!(meta.unsupported.is_empty(), "{:?}", meta.unsupported);
        let t = meta.variables.iter().find(|v| v.name == "t").unwrap();
        assert_eq!(t.dimensions, ["x"]);
        assert!(!names(&t.attributes).contains(&"comment"));
        assert_eq!(
            unread.variable("t"),
            Some(one_attribute_past_the_cap().as_str())
        );
    }

    /// A variable whose `DIMENSION_LIST` is the attribute the cap left unread
    /// is numbered in turn with the rest, as 0.6.0 numbered it: 0.6.0
    /// skipped the oversized attribute too (#997), and the reader cannot
    /// tell a lost list from none (#1688). Only a damaged list, which 0.6.0
    /// read onto named axes, is numbered last (#1695); that `t` is not is
    /// what `a_dimension_list_past_the_cap_falls_back_to_phony_dimensions`
    /// shows, as a deferred axis joins no scale. `x` made a plain
    /// variable of length 3, with no `DIMENSION_LIST`, so it is on an
    /// anonymous axis too: its `CLASS` attribute renamed `CLASZ`, and its
    /// dataspace's size and maximum 4 made 3, in its version-2 header at
    /// 8189, whose chunk's checksum is at 8509. The file tracks the creation
    /// order of its links, and `x` was made before `t`, so netCDF-C, and
    /// this reader since #2752, visits `x` first and gives it
    /// `phony_dim_0`, where 0.6.0 visited them by name.
    #[test]
    fn a_dimension_list_past_the_cap_is_numbered_in_turn() {
        const HEADER: usize = 8189;
        const CHECKSUM: usize = 8509;
        let mut file = dimension_list_past_the_cap(true);
        assert_eq!(&file[HEADER..HEADER + 4], b"OHDR");
        assert_eq!(
            checksum_lookup3(&file[HEADER..CHECKSUM]),
            u32_at(&file, CHECKSUM)
        );
        assert_eq!(&file[8328..8334], b"CLASS\0");
        put(&mut file, 8332, b"Z");
        assert_eq!((u64_at(&file, 8207), u64_at(&file, 8215)), (4, 4));
        put(&mut file, 8207, &3u64.to_le_bytes());
        put(&mut file, 8215, &3u64.to_le_bytes());
        let sum = checksum_lookup3(&file[HEADER..CHECKSUM]);
        put(&mut file, CHECKSUM, &sum.to_le_bytes());

        let (meta, unread, values, _) = resolve_declared(&file);
        assert_eq!(values, [Some(1.0), Some(2.0), Some(3.0), Some(4.0)]);
        let axes = |name: &str| {
            let v = meta.variables.iter().find(|v| v.name == name).unwrap();
            v.dimensions.clone()
        };
        assert_eq!(axes("x"), ["phony_dim_0"]);
        assert_eq!(axes("t"), ["phony_dim_1"]);
        let lengths: Vec<(&str, u64)> = meta
            .dimensions
            .iter()
            .map(|d| (d.name.as_str(), d.length))
            .collect();
        assert_eq!(lengths, [("phony_dim_0", 3), ("phony_dim_1", 4)]);
        assert_eq!(
            unread.variable("t"),
            Some(one_attribute_past_the_cap().as_str())
        );
        assert_eq!(unread.variable("x"), None);
    }

    /// Two records naming one oversized object is shared storage, which is
    /// corrupt whatever the object's size, so it is refused rather than both
    /// skipped (#997, #899). It is damage to the attribute storage of the
    /// dataset it was met in, which is left out, named, and the rest of the
    /// file listed (#2403).
    #[test]
    fn two_records_naming_one_oversized_object_are_refused_not_skipped() {
        let (meta, _) = metadata_declared(&dimension_list_past_the_cap(false));
        let left_out: Vec<(&str, &LeftOutCause)> = meta
            .unsupported
            .iter()
            .map(|u| (u.name.as_str(), &u.cause))
            .collect();
        assert_eq!(left_out, [("t", &LeftOutCause::UnreadableMetadata)]);
        let reason = &meta.unsupported[0].reason;
        assert!(
            reason.starts_with("parse error: the dataset's attribute storage is damaged: ")
                && reason.contains("overlaps one already read"),
            "{reason}"
        );
        assert!(meta.variables.iter().all(|v| v.name != "t"));
    }

    /// `netcdf4_string_coordinate.nc`: a string coordinate variable
    /// `station`, a float one `x`, and `v(station, x)`, the two scales with
    /// dense attributes whose `comment` is a huge object (#2273).
    const STRING_COORDINATE: &[u8] =
        include_bytes!("../tests/fixtures/netcdf4_string_coordinate.nc");

    /// `STRING_COORDINATE` with both huge `comment` objects claimed past the
    /// heap-object cap, as in [`huge_attributes_past_the_cap`], and the
    /// `which`-th scale's `CLASS` name-index record pointed at its `comment`.
    /// With `drop_comment`, the `comment` record is taken out, so one record
    /// names the object, and that scale's `CLASS` is not read for a cap, its
    /// name unread. Without it, two records name one huge object, which is
    /// damage to the dense storage.
    fn class_past_the_cap(which: usize, drop_comment: bool) -> Vec<u8> {
        let mut file = STRING_COORDINATE.to_vec();
        let leaves: Vec<usize> = find_all(&file, b"BTLF")
            .into_iter()
            .filter(|&at| {
                file[at + 5] == 1 && checksum_lookup3(&file[at..at + 30]) == u32_at(&file, at + 30)
            })
            .collect();
        assert_eq!(leaves.len(), 2, "each scale's heap");
        for (n, leaf) in leaves.into_iter().enumerate() {
            assert!((4096..65536).contains(&u64_at(&file, leaf + 6 + 8)));
            put(
                &mut file,
                leaf + 6,
                &(PAST_THE_HELD_BYTES << n).to_le_bytes(),
            );
            put(&mut file, leaf + 6 + 8, &CLAIM.to_le_bytes());
            let sum = checksum_lookup3(&file[leaf..leaf + 30]);
            put(&mut file, leaf + 30, &sum.to_le_bytes());
        }
        // Each scale's attribute name index is one leaf of type-8 records:
        // heap ID(8), flags(1), creation order(4), the name's hash(4).
        let record = |file: &[u8], name: &str| -> usize {
            let hash = checksum_lookup3(name.as_bytes()).to_le_bytes();
            let at = find_all(file, &hash);
            assert_eq!(at.len(), 2, "a record of {name} in each scale");
            at[which] - 13
        };
        let class = record(&file, "CLASS");
        let comment = record(&file, "comment");
        let leaf_of = |at: usize| {
            find_all(&file, b"BTLF")
                .into_iter()
                .rfind(|&leaf| leaf < at && file[leaf + 5] == 8)
                .expect("the attribute name leaf")
        };
        let leaf = leaf_of(class);
        assert_eq!(leaf, leaf_of(comment), "one scale's records");
        let id: [u8; 8] = file[comment..comment + 8].try_into().unwrap();
        put(&mut file, class, &id);
        let header = find_all(&file, b"BTHD")
            .into_iter()
            .find(|&at| file[at + 5] == 8 && u64_at(&file, at + 16) == leaf as u64)
            .expect("the attribute name index");
        let count = usize::from(u16::from_le_bytes([file[header + 24], file[header + 25]]));
        let mut records = leaf + 6 + 17 * count;
        assert_eq!(
            checksum_lookup3(&STRING_COORDINATE[leaf..records]),
            u32_at(&file, records),
            "the leaf's checksum"
        );
        if drop_comment {
            file.copy_within(comment + 17..records, comment);
            records -= 17;
            let count = (count - 1) as u16;
            put(&mut file, header + 24, &count.to_le_bytes());
            put(&mut file, header + 26, &u64::from(count).to_le_bytes());
            let sum = checksum_lookup3(&file[header..header + 34]);
            put(&mut file, header + 34, &sum.to_le_bytes());
        }
        let sum = checksum_lookup3(&file[leaf..records]);
        put(&mut file, records, &sum.to_le_bytes());
        file
    }

    /// The metadata of `file` over a declared source, and what it reports
    /// not read.
    fn metadata_declared(
        file: &[u8],
    ) -> (
        super::dimensions::Hdf5Metadata,
        super::dimensions::AttributesNotRead,
    ) {
        let source = Recording::new(Declared::new(file, DECLARED));
        NetcdfReader::from_source(&source)
            .and_then(|r| r.hdf5_metadata_with_unread())
            .expect("the metadata resolves")
    }

    /// A variable attached to a string coordinate variable keeps its axis
    /// names (#2273). A scale whose `CLASS` a listing cap left unread may
    /// still be one, whether it was described (`x`) or left out for its type
    /// (`station`), so the variable that names it is on anonymous axes with
    /// a note that says a dimension was not read, not that the file is
    /// damaged.
    #[test]
    fn a_scale_whose_class_is_past_the_cap_is_not_called_damaged() {
        let (meta, unread) = metadata_declared(STRING_COORDINATE);
        let v = meta.variables.iter().find(|v| v.name == "v").unwrap();
        assert_eq!(v.dimensions, ["station", "x"]);
        assert_eq!(unread.variable("v"), None);
        let left_out: Vec<&str> = meta.unsupported.iter().map(|u| u.name.as_str()).collect();
        assert_eq!(left_out, ["station"]);

        let mut lost = Vec::new();
        for which in 0..2 {
            let (meta, unread) = metadata_declared(&class_past_the_cap(which, true));
            let v = meta.variables.iter().find(|v| v.name == "v").unwrap();
            assert!(
                v.dimensions.iter().all(|d| d.starts_with("phony_dim_")),
                "{which}: {:?}",
                v.dimensions
            );
            assert_eq!(
                unread.variable("v"),
                Some(
                    "attribute \"DIMENSION_LIST\" not read: a dimension it names was not read, \
                     so its axes are unnamed."
                ),
                "{which}"
            );
            let left_out: Vec<&str> = meta.unsupported.iter().map(|u| u.name.as_str()).collect();
            assert_eq!(left_out, ["station"], "{which}");
            let dimensions: Vec<&str> = meta.dimensions.iter().map(|d| d.name.as_str()).collect();
            let missing: Vec<&str> = ["station", "x"]
                .into_iter()
                .filter(|name| !dimensions.contains(name))
                .collect();
            assert_eq!(missing.len(), 1, "{which}: {dimensions:?}");
            lost.push(missing[0]);
        }
        lost.sort_unstable();
        assert_eq!(lost, ["station", "x"]);
    }

    /// A string coordinate variable whose `CLASS` record names the huge
    /// object its `comment` record names is not a scale the reader can know,
    /// and the file still opens, as it did before its attributes were read
    /// (#2273). The same damage to a described scale leaves the scale out
    /// (#2403), and the variable on it names its dimension as left out.
    ///
    /// The declined scale's attributes are looked up by name (#2615), so the
    /// `comment` record, whose name hash is none of theirs, is not read, and
    /// the second claim on the object is never made. What is read is a
    /// `CLASS` past the heap-object cap, as with the `comment` record taken
    /// out: a dimension not read, not damage. libhdf5 opening `CLASS` by name
    /// reads that one record too.
    #[test]
    fn a_declined_scale_whose_class_is_past_the_cap_leaves_axes_unnamed() {
        let mut outcomes = Vec::new();
        for which in 0..2 {
            let file = class_past_the_cap(which, false);
            let source = Recording::new(Declared::new(&file, DECLARED));
            let resolved =
                NetcdfReader::from_source(&source).and_then(|r| r.hdf5_metadata_with_unread());
            outcomes.push(match resolved {
                Ok((meta, unread)) => {
                    let v = meta.variables.iter().find(|v| v.name == "v").unwrap();
                    assert!(v.dimensions.iter().all(|d| d.starts_with("phony_dim_")));
                    let note = unread.variable("v").expect("v is named").to_string();
                    if meta.unsupported.iter().any(|u| u.name == "x") {
                        // The described scale `x`, left out for its attribute
                        // storage.
                        let x = meta.unsupported.iter().find(|u| u.name == "x").unwrap();
                        assert_eq!(x.cause, LeftOutCause::UnreadableMetadata);
                        assert!(
                            x.reason.contains("overlaps one already read"),
                            "{}",
                            x.reason
                        );
                        assert!(note.contains("its dimension \"x\" is left out"), "{note}");
                        assert!(meta.dimensions.iter().all(|d| d.name != "x"));
                    } else {
                        assert_eq!(
                            note,
                            "attribute \"DIMENSION_LIST\" not read: a dimension it names was \
                             not read, so its axes are unnamed."
                        );
                        // `x` is still a scale.
                        assert!(meta.dimensions.iter().any(|d| d.name == "x"));
                    }
                    "opens"
                }
                Err(err) => panic!("{which}: {err:?}"),
            });
        }
        outcomes.sort_unstable();
        assert_eq!(outcomes, ["opens", "opens"]);
    }

    /// Each scale's version-2 object header in `STRING_COORDINATE`, its
    /// chunk's checksum, and where its Attribute Info message's version
    /// byte is: `station` first, then `x`. Each message holds its fractal
    /// heap's address at the version's offset + 4, after the flags and the
    /// maximum creation index.
    const SCALE_HEADERS: [(usize, usize, usize, u64); 2] =
        [(239, 766, 357, 770), (1624, 2036, 1706, 7282)];

    /// A string coordinate variable whose attributes are in a version above
    /// the newest may be a scale, so the variable named on it is on anonymous
    /// axes with a note that does not call the file damaged (#2273), as it
    /// is for `x`, which a newer version leaves out whole (#2260).
    #[test]
    fn a_declined_scale_whose_attributes_are_newer_is_not_called_damaged() {
        for (header, checksum, version, heap) in SCALE_HEADERS {
            let mut file = STRING_COORDINATE.to_vec();
            assert_eq!(&file[header..header + 4], b"OHDR");
            assert_eq!(
                checksum_lookup3(&file[header..checksum]),
                u32_at(&file, checksum)
            );
            assert_eq!(u64_at(&file, version + 4), heap);
            assert_eq!(file[version], 0, "the Attribute Info message version");
            file[version] = 1;
            let sum = checksum_lookup3(&file[header..checksum]);
            put(&mut file, checksum, &sum.to_le_bytes());
            let (meta, unread) = metadata_declared(&file);
            let v = meta.variables.iter().find(|v| v.name == "v").unwrap();
            assert!(v.dimensions.iter().all(|d| d.starts_with("phony_dim_")));
            assert_eq!(
                unread.variable("v"),
                Some(
                    "attribute \"DIMENSION_LIST\" not read: the file's record of the variable's \
                     dimensions is written in a version Fieldglass doesn't read, so its axes \
                     are unnamed."
                ),
                "{header}"
            );
        }
    }

    /// `file`, whose reads of the bytes at `failing` fail as a transport
    /// failure would.
    struct Failing<'a> {
        file: &'a [u8],
        failing: u64,
    }

    impl fieldglass_core::bytes::ByteSource for Failing<'_> {
        fn size(&self) -> u64 {
            self.file.len() as u64
        }

        fn read(
            &self,
            range: fieldglass_core::bytes::ByteRange,
        ) -> Result<std::borrow::Cow<'_, [u8]>, FieldglassError> {
            if range.start <= self.failing && range.end().is_none_or(|end| end > self.failing) {
                return Err(FieldglassError::Io(std::io::Error::other(
                    "the read failed",
                )));
            }
            self.file.read(range)
        }
    }

    /// A read of the source that fails while a declined scale's attributes
    /// are read fails the listing, as it does for a described scale (#2273):
    /// the file is not at fault, and nothing is guessed about the scale.
    #[test]
    fn a_failed_read_of_a_declined_scales_attributes_fails_the_listing() {
        // `station` is declined for its type, `x` is described; either way
        // the error names the dataset whose header it was reading (#2340).
        for ((header, _, _, heap), name) in SCALE_HEADERS.into_iter().zip(["station", "x"]) {
            let source = Failing {
                file: STRING_COORDINATE,
                failing: heap,
            };
            let resolved =
                NetcdfReader::from_source(&source).and_then(|r| r.hdf5_metadata_with_unread());
            let err = resolved.expect_err("the read fails");
            assert!(
                matches!(err.kind(), FieldglassError::Io(_)),
                "{header}: {err:?}"
            );
            assert_eq!(
                err.location().and_then(|l| l.variable.as_deref()),
                Some(name),
                "{header}: {err:?}"
            );
        }
    }

    /// A huge object whose record claims more than the cap and runs past the
    /// end of a buffer is corrupt, not oversized, so it is a parse error
    /// rather than skipped (#997).
    #[test]
    fn a_huge_object_past_the_end_of_the_file_is_refused_not_skipped() {
        let mut file = HUGE_ATTRIBUTES.to_vec();
        let leaf = find_all(&file, b"BTLF")
            .into_iter()
            .find(|&at| {
                file[at + 5] == 1 && checksum_lookup3(&file[at..at + 30]) == u32_at(&file, at + 30)
            })
            .expect("a one-record huge-object leaf");
        put(&mut file, leaf + 6 + 8, &CLAIM.to_le_bytes());
        let sum = checksum_lookup3(&file[leaf..leaf + 30]);
        put(&mut file, leaf + 30, &sum.to_le_bytes());

        let err = NetcdfReader::from_bytes(file)
            .and_then(|r| r.hdf5_metadata().map(drop))
            .expect_err("a huge object past the end of the file");
        assert!(
            matches!(&err, FieldglassError::Parse(m) if m == "huge heap object runs past end of file"),
            "{err:?}"
        );
    }

    /// A global-heap collection, holding the `DIMENSION_LIST` references, whose
    /// size and whose first object both claim gigabytes (#997). The collection
    /// size was clamped only to the declared size, so the object was read whole.
    #[test]
    fn a_global_heap_object_past_the_cap_is_refused_before_the_read() {
        let mut file = EARLIEST.to_vec();
        let collections = find_all(&file, b"GCOL");
        assert!(!collections.is_empty());
        for at in collections {
            // signature(4) version(1) reserved(3) size(8), then the first object:
            // index(2) references(2) reserved(4) size(8).
            assert!(u64_at(&file, at + 8) >= 4096, "a collection size");
            assert_ne!(u16::from_le_bytes([file[at + 16], file[at + 17]]), 0);
            put(&mut file, at + 8, &(CLAIM * 2).to_le_bytes());
            put(&mut file, at + 24, &CLAIM.to_le_bytes());
            // Each `DIMENSION_LIST` ID naming that object claims as many
            // 8-byte references as it now holds, so the ID agrees with the
            // object and the size meets the cap, not the count check (#1569).
            let first = u32::from(u16::from_le_bytes([file[at + 16], file[at + 17]]));
            let id = [
                &1u32.to_le_bytes()[..],
                &(at as u64).to_le_bytes(),
                &first.to_le_bytes(),
            ]
            .concat();
            let ids = find_all(&file, &id);
            assert!(!ids.is_empty(), "an ID names the first object");
            for id_at in ids {
                put(&mut file, id_at, &((CLAIM / 8) as u32).to_le_bytes());
            }
        }
        assert_refused_before_the_read(EARLIEST, &file, "bytes in one HDF5 global-heap object");
    }

    const BTREE_K_SB1: &[u8] = include_bytes!("../tests/fixtures/hdf5_btree_k_sb1.h5");

    /// An unfiltered chunk whose version-1 B-tree key states gigabytes of stored
    /// bytes (#997). A chunk no filter runs on is its stored bytes, and one of the
    /// wrong length was refused only after it was fetched, at the length the key
    /// states.
    #[test]
    fn an_unfiltered_chunk_of_the_wrong_size_is_refused_before_the_read() {
        let decode = |file: &[u8]| {
            let source = Recording::new(Declared::new(file, DECLARED));
            let outcome = NetcdfReader::from_source(&source).and_then(|r| r.decode_variable_raw(0));
            let longest = source.reads().iter().map(|r| r.len).max().unwrap_or(0);
            (outcome, longest)
        };
        let (outcome, _) = decode(BTREE_K_SB1);
        assert_eq!(outcome.expect("the fixture decodes").len(), 100);

        // `v` is 100 int32 in chunks of one: a raw-data leaf (type 1, level 0)
        // whose keys are size(4) mask(4) offsets(2 × 8), after the signature,
        // type, level, entry count and two sibling addresses.
        let mut file = BTREE_K_SB1.to_vec();
        let leaf = find_all(&file, b"TREE")
            .into_iter()
            .find(|&at| file[at + 4] == 1 && file[at + 5] == 0)
            .expect("a raw-data B-tree leaf");
        assert_eq!(u32_at(&file, leaf + 24), 4, "one int32 a chunk");
        put(&mut file, leaf + 24, &(1u32 << 31).to_le_bytes());
        let (outcome, longest) = decode(&file);
        let err = outcome.expect_err("a chunk of the wrong size");
        assert!(
            err.to_string()
                .contains("chunk stored as 2147483648 bytes, expected 4"),
            "{err}"
        );
        assert!(
            longest <= MAX_WINDOW_BYTES as u64,
            "read {longest} bytes at once"
        );
    }

    const V1_SYMBOLTABLE: &[u8] = include_bytes!("../tests/fixtures/hdf5_v1_symboltable.h5");

    /// A filtered chunk whose version-1 B-tree key states gigabytes of stored
    /// bytes (#997). A filtered chunk is read whole at its stored size, and
    /// only its decoded size was held to the 256 MiB chunk ceiling, so the read
    /// was bounded by nothing but the size the source declares.
    #[test]
    fn a_filtered_chunk_stored_past_the_ceiling_is_refused_before_the_read() {
        // Every dataset in the file, decoded, with the longest single read.
        let decode_all = |file: &[u8]| {
            let source = Recording::new(Declared::new(file, DECLARED));
            let reader = NetcdfReader::from_source(&source).expect("the file opens");
            let outcomes: Vec<_> = (0..)
                .take_while(|&i| reader.variable_shape(i).is_ok())
                .map(|i| reader.decode_variable_raw(i).map(drop))
                .collect();
            let longest = source.reads().iter().map(|r| r.len).max().unwrap_or(0);
            (outcomes, longest)
        };
        let (outcomes, _) = decode_all(V1_SYMBOLTABLE);
        assert_eq!(outcomes.len(), 9);
        // `label` is text, which value decode refuses; every other dataset
        // decodes.
        let decoded = |outcomes: &[Result<(), FieldglassError>]| {
            outcomes
                .iter()
                .filter(|o| !matches!(o, Err(FieldglassError::UnsupportedSection(_))))
                .count()
        };
        assert_eq!(decoded(&outcomes), 8, "{outcomes:?}");
        assert!(
            outcomes
                .iter()
                .all(|o| matches!(o, Ok(()) | Err(FieldglassError::UnsupportedSection(_)))),
            "{outcomes:?}"
        );

        // `compressed` is 8×8 float32 in 4×4 chunks through shuffle and
        // deflate: a raw-data leaf (type 1, level 0) whose rank-2 keys are
        // size(4) mask(4) offsets(3 × 8), each followed by an 8-byte child
        // address. Its stored sizes are deflate's, so not the 64 bytes an
        // unfiltered 4×4 float32 chunk is stored as.
        let mut file = V1_SYMBOLTABLE.to_vec();
        let mut rewritten = 0;
        for leaf in find_all(&file, b"TREE") {
            if file[leaf + 4] != 1 || file[leaf + 5] != 0 {
                continue;
            }
            let entries = usize::from(u16::from_le_bytes([file[leaf + 6], file[leaf + 7]]));
            let key = |i: usize| leaf + 24 + i * 40;
            // The only leaf of four chunks: the other is a rank-1 dataset's.
            if entries != 4 || u32_at(&file, key(0)) == 64 {
                continue;
            }
            for i in 0..entries {
                put(&mut file, key(i), &(1u32 << 31).to_le_bytes());
            }
            rewritten += 1;
        }
        assert_eq!(rewritten, 1, "the one filtered raw-data leaf");

        let (outcomes, longest) = decode_all(&file);
        let refused: Vec<_> = outcomes
            .iter()
            .filter_map(|o| o.as_ref().err())
            .filter(|e| !matches!(e, FieldglassError::UnsupportedSection(_)))
            .collect();
        assert_eq!(refused.len(), 1, "{outcomes:?}");
        assert!(
            matches!(
                refused[0],
                FieldglassError::Array(ArrayError::StoredChunkTooLarge { bytes, limit })
                    if *bytes == 1 << 31 && *limit == CHUNK_CEILING
            ),
            "{:?}",
            refused[0]
        );
        // The sizes are damaged ones, which read the same as a large valid
        // chunk, so the refusal does not call the file fine (#2508).
        assert!(
            refused[0]
                .to_string()
                .ends_with("one chunk may decode to. The file may be fine, or it may be damaged."),
            "{}",
            refused[0]
        );
        assert!(
            longest <= MAX_WINDOW_BYTES as u64,
            "read {longest} bytes at once"
        );

        // From a buffer the same keys run past the end of the file, so the
        // chunk is corrupt, not too large (#1017).
        let reader = NetcdfReader::from_bytes(file).expect("the file opens");
        let refused: Vec<_> = (0..)
            .take_while(|&i| reader.variable_shape(i).is_ok())
            .filter_map(|i| reader.decode_variable_raw(i).err())
            .filter(|e| !matches!(e, FieldglassError::UnsupportedSection(_)))
            .collect();
        assert_eq!(refused.len(), 1, "{refused:?}");
        assert!(
            data_past_the_end(&refused[0], "its v1 B-tree child pointer"),
            "{refused:?}"
        );
    }

    /// What one chunk may decode to: `MAX_DECOMPRESSED_CHUNK` in
    /// `hdf5/filter.rs`.
    const CHUNK_CEILING: u64 = 256 << 20;

    const FLETCHER32: &[u8] = include_bytes!("../tests/fixtures/hdf5_fletcher32.h5");

    /// `f32_odd`, the single-chunk dataset of `hdf5_fletcher32.h5`, with the
    /// filtered size in its layout message set to `stored`, in a header
    /// re-checksummed so it verifies.
    fn single_chunk_stored_as(stored: u64) -> Vec<u8> {
        let mut file = FLETCHER32.to_vec();
        // The layout message (type 8) of a version-2 header: version 5, class
        // 2, flags 2 (filtered single chunk), rank + 1 = 2, 1-byte dimensions
        // 7 and 1, index type 1, then the filtered size (8), mask (4) and
        // address (8).
        let body = [5u8, 2, 2, 2, 1, 7, 1, 1, 11, 0, 0, 0, 0, 0, 0, 0];
        let at = find_all(&file, &body);
        assert_eq!(at.len(), 1, "one single-chunk layout");
        let size_at = at[0] + 8;
        let header = find_all(&file, b"OHDR")
            .into_iter()
            .rfind(|&h| h < size_at)
            .expect("the header holding it");
        let (field, width, messages_at) = v2_chunk0(&file, header);
        let mut size = 0usize;
        for (i, &b) in file[field..field + width].iter().enumerate() {
            size |= usize::from(b) << (8 * i);
        }
        let checksum_at = messages_at + size;
        assert!(size_at < checksum_at, "the layout is in chunk 0");
        assert_eq!(
            checksum_lookup3(&file[header..checksum_at]),
            u32_at(&file, checksum_at)
        );
        put(&mut file, size_at, &stored.to_le_bytes());
        let sum = checksum_lookup3(&file[header..checksum_at]);
        put(&mut file, checksum_at, &sum.to_le_bytes());
        file
    }

    /// Decode the variable `name` of the file `source` holds.
    fn decode_named<S: fieldglass_core::bytes::ByteSource>(
        source: S,
        name: &str,
    ) -> Result<Vec<Option<f64>>, FieldglassError> {
        let reader = NetcdfReader::from_source(source)?;
        let meta = reader.hdf5_metadata()?;
        let v = meta
            .variables
            .iter()
            .find(|v| v.name == name)
            .unwrap_or_else(|| panic!("no variable {name}"));
        reader.decode_variable_raw(v.decode_index)
    }

    /// A single-chunk layout whose filtered size runs past the end of a
    /// buffer is corrupt; the same size inside a declared file is too large,
    /// refused before the read (#1017).
    #[test]
    fn a_single_chunk_past_the_end_of_the_file_is_corrupt_not_too_large() {
        let values = decode_named(FLETCHER32, "f32_odd").expect("the fixture decodes");
        assert_eq!(values.len(), 7);

        let file = single_chunk_stored_as(CLAIM);
        let err = decode_named(&file[..], "f32_odd").expect_err("past the end of a buffer");
        assert!(
            data_past_the_end(&err, "its data layout's address"),
            "{err:?}"
        );

        let source = Recording::new(Declared::new(&file[..], DECLARED));
        let err = decode_named(&source, "f32_odd").expect_err("past the ceiling");
        assert!(
            matches!(
                &err,
                FieldglassError::Array(ArrayError::StoredChunkTooLarge { bytes, .. })
                    if *bytes == CLAIM
            ),
            "{err:?}"
        );
        let longest = source.reads().iter().map(|r| r.len).max().unwrap_or(0);
        assert!(longest <= MAX_WINDOW_BYTES as u64, "read {longest}");
    }

    const CHUNK_CEILING_FILE: &[u8] =
        include_bytes!("../tests/fixtures/hdf5_chunk_past_ceiling.h5");

    /// `hdf5_chunk_past_ceiling.h5` with the `(5120, 8192)` `float64` chunk of
    /// the dataset whose one chunk is stored as `stored_now` bytes cut to
    /// `(4096, 8192)`, exactly 256 MiB decoded, and its B-tree key stating
    /// `stored` bytes.
    fn chunk_at_the_ceiling(stored_now: u32, stored: u32) -> Vec<u8> {
        let mut file = CHUNK_CEILING_FILE.to_vec();
        // A raw-data leaf (type 1, level 0) of one entry: its rank-2 key is
        // size(4) mask(4) offsets(3 × 8), after the signature, type, level,
        // entry count and two sibling addresses.
        let leaves: Vec<usize> = find_all(&file, b"TREE")
            .into_iter()
            .filter(|&at| file[at + 4] == 1 && u32_at(&file, at + 24) == stored_now)
            .collect();
        assert_eq!(leaves.len(), 1, "one leaf stores {stored_now} bytes");
        let leaf = leaves[0];
        put(&mut file, leaf + 24, &stored.to_le_bytes());
        // Its layout message (version 3): the B-tree address, then the chunk
        // dimensions and element size as 4-byte values.
        let mut dims = (leaf as u64).to_le_bytes().to_vec();
        for d in [5120u32, 8192, 8] {
            dims.extend_from_slice(&d.to_le_bytes());
        }
        let at = find_all(&file, &dims);
        assert_eq!(at.len(), 1, "one layout names the leaf");
        put(&mut file, at[0] + 8, &4096u32.to_le_bytes());
        file
    }

    /// `zstd_f8_past_ceiling`'s chunk at the ceiling, with its pipeline's one
    /// filter, zstd, made fletcher32: the version-1 filter pipeline message
    /// keeps a name and client data for every filter, which fletcher32
    /// ignores, so only the id changes.
    fn fletcher32_chunk_at_the_ceiling(stored: u32) -> Vec<u8> {
        let mut file = chunk_at_the_ceiling(10_254, stored);
        // Version 1, one filter, 6 reserved bytes, then the id (32015).
        let pipelines = find_all(&file, &[1, 1, 0, 0, 0, 0, 0, 0, 0x0f, 0x7d]);
        assert_eq!(pipelines.len(), 2, "the two zstd datasets");
        // The second is `zstd_f8_past_ceiling`'s, which follows the other's.
        put(&mut file, pipelines[1] + 8, &3u16.to_le_bytes());
        file
    }

    /// Decode `name` from `file` over a declared source, returning the outcome
    /// and every read asked for.
    fn decode_declared(file: &[u8], name: &str) -> (Result<(), FieldglassError>, Vec<u64>) {
        let source = Recording::new(Declared::new(file, DECLARED));
        let outcome = decode_named(&source, name).map(drop);
        let reads = source.reads().iter().map(|r| r.len).collect();
        (outcome, reads)
    }

    /// A chunk that decodes to exactly the 256 MiB ceiling is stored a little
    /// past it when a filter grows it, and is read (#1016). With fletcher32 it
    /// is stored as 256 MiB and 4 bytes: the reader asks for the whole stored
    /// chunk, which the declared source, holding none of it, refuses as a
    /// read past its one-read ceiling. One byte more than fletcher32 can add
    /// is too large, refused with no long read.
    ///
    /// The chunk is never held: a real one is 256 MiB on disk, too large to
    /// commit or to decode in a test, so this shows the stored size passing
    /// the check and reaching the read, which is where #997 refused it.
    #[test]
    fn a_fletcher32_chunk_at_the_ceiling_is_read() {
        let stored = CHUNK_CEILING as u32 + 4;
        let (outcome, reads) = decode_declared(
            &fletcher32_chunk_at_the_ceiling(stored),
            "zstd_f8_past_ceiling",
        );
        let err = outcome.expect_err("the declared source holds no chunk");
        assert!(
            matches!(&err, FieldglassError::Parse(m)
                if m.contains(&format!("read of {stored} bytes"))),
            "{err:?}"
        );
        assert_eq!(reads.iter().max(), Some(&u64::from(stored)), "{reads:?}");

        let (outcome, reads) = decode_declared(
            &fletcher32_chunk_at_the_ceiling(stored + 1),
            "zstd_f8_past_ceiling",
        );
        let err = outcome.expect_err("past what fletcher32 adds");
        assert!(
            matches!(
                &err,
                FieldglassError::Array(ArrayError::StoredChunkTooLarge { bytes, limit })
                    if *bytes == u64::from(stored) + 1 && *limit == CHUNK_CEILING
            ),
            "{err:?}"
        );
        assert!(reads.iter().all(|&r| r <= MAX_WINDOW_BYTES as u64));
    }

    /// The same for deflate on data that does not compress: zlib then writes
    /// stored blocks of 65,535 bytes, 5 bytes of framing each (RFC 1951
    /// §3.2.4), inside 6 bytes of zlib wrapper, so a 256 MiB chunk is stored
    /// as 20,491 bytes more (#1016). Past zlib's `deflateBound` for any
    /// parameters it is too large.
    #[test]
    fn an_incompressible_deflate_chunk_at_the_ceiling_is_read() {
        let blocks = CHUNK_CEILING.div_ceil(65_535);
        let stored = (CHUNK_CEILING + 5 * blocks + 6) as u32;
        assert_eq!(stored - CHUNK_CEILING as u32, 20_491);
        let (outcome, reads) =
            decode_declared(&chunk_at_the_ceiling(17, stored), "deflate_f8_bomb");
        let err = outcome.expect_err("the declared source holds no chunk");
        assert!(
            matches!(&err, FieldglassError::Parse(m)
                if m.contains(&format!("read of {stored} bytes"))),
            "{err:?}"
        );
        assert_eq!(reads.iter().max(), Some(&u64::from(stored)), "{reads:?}");

        // zlib 1.3.1's fixed-block bound, the larger of its two, and the
        // wrapper.
        let n = CHUNK_CEILING;
        let bound = (n + (n >> 3) + (n >> 8) + (n >> 9) + 4 + 6) as u32;
        let (outcome, reads) =
            decode_declared(&chunk_at_the_ceiling(17, bound + 1), "deflate_f8_bomb");
        let err = outcome.expect_err("past deflate's bound");
        assert!(
            matches!(
                &err,
                FieldglassError::Array(ArrayError::StoredChunkTooLarge { bytes, .. })
                    if *bytes == u64::from(bound) + 1
            ),
            "{err:?}"
        );
        assert!(reads.iter().all(|&r| r <= MAX_WINDOW_BYTES as u64));
    }
}

#[cfg(test)]
mod version_tests {
    //! Every HDF5 structure whose version the reader used to skip is held to
    //! #1061's rule (#2260): a version below the first the format specification
    //! defines is damage ([`FieldglassError::Parse`]), and one above the newest
    //! may come from a newer edition ([`FieldglassError::UnsupportedSection`]).
    //!
    //! Each case patches one version byte of a committed fixture and reads it
    //! through the reader that meets the structure. Where the byte sits inside a
    //! version-2 object header, the chunk's checksum is recomputed, or the header
    //! would be refused before the message is read.
    //!
    //! The ranges, from the HDF5 File Format Specification version 3.0 (4.0
    //! agrees for all of them):
    //!
    //! | Structure | Section | Defined |
    //! |---|---|---|
    //! | Superblock 0/1 free-space information | II.A | 0 |
    //! | Superblock 0/1 root group symbol table entry | II.A | 0 |
    //! | Superblock 0/1 shared header message format | II.A | 0 |
    //! | Version 2 B-tree header, internal and leaf nodes | III.A.2 | 0 |
    //! | Symbol table node (`SNOD`) | III.B ("there is no version '0'") | 1 |
    //! | Local heap (`HEAP`) | III.D | 0 |
    //! | Fractal heap header, direct and indirect blocks | III.G | 0 |
    //! | Link Info message | IV.A.2.c | 0 |
    //! | Link message | IV.A.2.g | 1 |
    //! | Attribute Info message | IV.A.2.v | 0 |
    //! | Extensible Array index, secondary and data blocks | VII.D | 0 |

    use super::object_header::checksum_lookup3;
    use super::{attribute, group, probe, values};
    use fieldglass_core::FieldglassError;
    use std::ops::Range;

    /// Superblock 0, symbol-table groups: the local heap, the symbol table node.
    const EARLIEST: &[u8] = include_bytes!("../tests/fixtures/hdf5_no_userblock_earliest.h5");
    /// Superblock 3. The root's header holds a Link Info message and compact
    /// Link messages; dataset `t`'s holds an Attribute Info message naming a
    /// fractal heap and a one-leaf version 2 B-tree.
    const DENSE: &[u8] = include_bytes!("../tests/fixtures/hdf5_hard_linked_dense_attributes.h5");
    /// Dataset `many_attrs`, whose attribute index is a B-tree of depth 2 and
    /// whose heap has a root indirect block.
    const MULTILEVEL: &[u8] = include_bytes!("../tests/fixtures/hdf5_btreev2_multilevel.h5");
    /// Two extensible-array chunk indexes, one using direct data blocks and one
    /// reaching its data blocks through a secondary block.
    const EXTENSIBLE: &[u8] = include_bytes!("../tests/fixtures/hdf5_ea_chunk_index.h5");

    /// `file` with the byte at `at` set to `value`, after checking it held
    /// `was`. When `sealed` names a version-2 object-header chunk, its checksum,
    /// the four bytes after it, is recomputed.
    fn patched(
        file: &[u8],
        at: usize,
        was: u8,
        value: u8,
        sealed: Option<Range<usize>>,
    ) -> Vec<u8> {
        let mut file = file.to_vec();
        assert_eq!(file[at], was, "the fixture's byte at {at}");
        file[at] = value;
        if let Some(chunk) = sealed {
            let sum = checksum_lookup3(&file[chunk.clone()]);
            file[chunk.end..chunk.end + 4].copy_from_slice(&sum.to_le_bytes());
        }
        file
    }

    /// Hold the structure `what`, whose version byte is at `at` in `file`, to
    /// versions `lowest` to `highest`: the file's own version reads, every
    /// version below `lowest` is `Parse`, and versions above `highest` are
    /// `UnsupportedSection`, each naming the structure.
    fn follows_the_rule<T>(
        what: &str,
        (file, at, sealed): (&[u8], usize, Option<Range<usize>>),
        (lowest, highest): (u8, u8),
        read: impl Fn(&[u8]) -> Result<T, FieldglassError>,
    ) {
        let was = file[at];
        assert!(
            (lowest..=highest).contains(&was),
            "{what}: the fixture's own"
        );
        read(file).unwrap_or_else(|e| panic!("{what}: the fixture reads: {e}"));
        let below = (0..lowest).map(|v| (v, true));
        let above = [highest + 1, highest.saturating_add(2), 255].map(|v| (v, false));
        for (version, damaged) in below.chain(above) {
            let bytes = patched(file, at, was, version, sealed.clone());
            let err = match read(&bytes) {
                Ok(_) => panic!("{what} version {version} was read"),
                Err(e) => e,
            };
            let text = err.to_string();
            assert!(
                text.contains(&format!("HDF5 {what} version {version} ")),
                "{what} version {version}: {err:?}"
            );
            if damaged {
                assert!(
                    matches!(err, FieldglassError::Parse(_)),
                    "{what} {version}: {err:?}"
                );
            } else {
                assert!(
                    matches!(err, FieldglassError::UnsupportedSection(_)),
                    "{what} {version}: {err:?}"
                );
            }
        }
    }

    /// The links of every group, through the reader a listing uses.
    fn children(bytes: &[u8]) -> Result<usize, FieldglassError> {
        let p = probe(bytes)?;
        group::all_children(bytes, &p).map(|c| c.len())
    }

    /// The attributes of the object whose header is at `header`.
    fn attributes(header: u64) -> impl Fn(&[u8]) -> Result<usize, FieldglassError> {
        move |bytes| {
            let p = probe(bytes)?;
            attribute::list_attributes(bytes, header, &p).map(|a| a.len())
        }
    }

    /// The values of the dataset whose header is at `header`.
    fn dataset(header: u64) -> impl Fn(&[u8]) -> Result<usize, FieldglassError> {
        move |bytes| {
            let p = probe(bytes)?;
            values::read_dataset_values(bytes, header, &p, "v").map(|v| v.len())
        }
    }

    #[test]
    fn a_version_0_or_1_superblocks_inner_versions_follow_the_specification() {
        // After the signature and the superblock's own version (8): free-space,
        // root group symbol table entry, a reserved byte, shared header.
        for (what, at) in [
            ("superblock free-space information", 9),
            ("superblock root group symbol table entry", 10),
            ("superblock shared header message format", 12),
        ] {
            follows_the_rule(what, (EARLIEST, at, None), (0, 0), probe::<[u8]>);
        }
    }

    #[test]
    fn a_local_heap_version_follows_the_specification() {
        follows_the_rule("local heap", (EARLIEST, 680 + 4, None), (0, 0), children);
    }

    #[test]
    fn a_symbol_table_node_version_follows_the_specification() {
        follows_the_rule(
            "symbol table node",
            (EARLIEST, 1072 + 4, None),
            (1, 1),
            children,
        );
    }

    /// The root's version 2 object header, chunk 0: `OHDR` at 48, its messages
    /// through 175, the checksum after.
    const DENSE_ROOT: Range<usize> = 48..175;
    /// Dataset `t`'s header, chunk 0.
    const DENSE_T: Range<usize> = 179..581;

    #[test]
    fn a_link_info_message_version_follows_the_specification() {
        follows_the_rule(
            "link info message",
            (DENSE, 59, Some(DENSE_ROOT)),
            (0, 0),
            children,
        );
    }

    #[test]
    fn a_link_message_version_follows_the_specification() {
        follows_the_rule(
            "link message",
            (DENSE, 87, Some(DENSE_ROOT)),
            (1, 1),
            children,
        );
    }

    #[test]
    fn an_attribute_info_message_version_follows_the_specification() {
        follows_the_rule(
            "attribute info message",
            (DENSE, 267, Some(DENSE_T)),
            (0, 0),
            attributes(179),
        );
    }

    #[test]
    fn a_dense_attribute_stores_versions_follow_the_specification() {
        for (what, at) in [
            ("fractal heap header", 585),
            ("version 2 B-tree header", 731),
            ("version 2 B-tree leaf node", 851),
            ("fractal heap direct block", 2064),
        ] {
            follows_the_rule(what, (DENSE, at + 4, None), (0, 0), attributes(179));
        }
    }

    #[test]
    fn a_deeper_dense_attribute_stores_versions_follow_the_specification() {
        for (what, at) in [
            ("version 2 B-tree internal node", 1467),
            ("fractal heap indirect block", 46592),
        ] {
            follows_the_rule(what, (MULTILEVEL, at + 4, None), (0, 0), attributes(180));
        }
    }

    #[test]
    fn an_extensible_arrays_block_versions_follow_the_specification() {
        // `ea_direct`'s header is at 179, `ea_secondary`'s at 573.
        for (what, at, header) in [
            ("Extensible Array index block", 898, 179),
            ("Extensible Array data block", 1196, 179),
            ("Extensible Array secondary block", 1974, 573),
        ] {
            follows_the_rule(what, (EXTENSIBLE, at + 4, None), (0, 0), dataset(header));
        }
    }
}

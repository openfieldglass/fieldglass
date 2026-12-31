//! Traits a host implements to hand over a file or a store, and the types and
//! helpers readers use to read and search through them.
//!
//! No reader in Fieldglass opens a file or makes a network request. It asks a
//! source for bytes, and the host decides where they come from: memory, a file
//! on disk, or HTTP range requests. The same reader code then works in a
//! desktop program and in a browser.
//!
//! # The two sources
//!
//! [`ByteSource`] is one file seen as a run of bytes, which is how GRIB and
//! NetCDF are read. It works in two steps. A reader first calls
//! [`prefetch`](ByteSource::prefetch) with every range it is about to need, so
//! a remote source can fetch them in one batch. It then calls
//! [`read`](ByteSource::read) for each range, which answers from what was
//! fetched. Decoding never waits on the network partway through, which
//! matters in a browser, where code can't block. `prefetch` is only advice:
//! `read` still works for a range that wasn't prefetched.
//!
//! `[u8]` and `Vec<u8>` are already byte sources, so a file held in memory
//! needs no wrapper, and reading from it hands back a slice without copying.
//!
//! [`ObjectSource`] is a store of named objects, which is how Zarr is read: a
//! folder, a cloud bucket, or files fetched over HTTP. It has the same two
//! steps, by name rather than by range. [`MemoryObjects`] and
//! [`PrefetchedObjects`] are ready-made stores over objects already in memory.
//! `PrefetchedObjects` can also hold only part of an object, or record that an
//! object doesn't exist.
//!
//! # Knowing it is the same file
//!
//! A reader that remembers what it found in a file, such as the layout of an
//! HDF5 file, has to know the next call is about the same file.
//! [`SourceIdentity`] is how a source says which file it is. Length alone
//! isn't enough, because two different files of the same size would then
//! share one file's remembered layout.
//!
//! # Reading helpers
//!
//! - [`FileCursor`] walks forward through a source from an address. It
//!   fetches in windows rather than one field at a time, so walking a
//!   structure over a network takes a few requests, not one per number.
//! - [`read_exact`] and [`read_at`] read exactly the range asked for, and fail
//!   with [`ShortRead`](crate::FieldglassError::ShortRead) when a source
//!   returns less. [`read_up_to`] reads as much as the source holds up to a
//!   length, for headers whose size isn't known yet, and [`read_head`] does
//!   the same for format detection.
//! - [`find_forward`] finds the first place at or after an offset where some
//!   bytes pass a test you give it, such as the end of a name.
//!   [`scan_windows`] gives the window sizes it reads in, starting at
//!   [`FIRST_WINDOW_BYTES`] and doubling up to [`MAX_WINDOW_BYTES`]. That keeps
//!   requests few on a long structure without fetching far past a short one.
//! - [`checked_usize`] turns a 64-bit size or offset from a file into a memory
//!   size, and fails rather than wrapping on a 32-bit target such as a
//!   browser.
//!
//! # Writing a remote source
//!
//! `read` takes `&self`, so a source that caches what it fetched has to keep
//! the cache behind interior mutability, and it can't lend out a reference
//! from inside it. A cache-backed source therefore returns a copy on every
//! read. Next to the cost of a network fetch that copy is nothing, and it is
//! what lets the in-memory path stay a plain slice. A remote source also has
//! to know its [`size`](ByteSource::size) up front, from an HTTP `HEAD` or a
//! `Content-Range` header.

use crate::error::FieldglassError;
use crate::error::counted;
use crate::error::quoted;
use std::borrow::Cow;
use std::collections::BTreeMap;

/// A half-open byte range `[start, start + len)` in a source.
///
/// `u64` rather than `usize` because the range describes a *file*, which may be
/// larger than a 32-bit address space even where the decode of any one slab is
/// not. Converting to `usize` is the reader's business, at the point it has
/// bounded the value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct ByteRange {
    /// Offset of the first byte from the start of the source.
    pub start: u64,
    /// Length of the range in bytes.
    pub len: u64,
}

impl ByteRange {
    /// A range of `len` bytes beginning at `start`.
    pub fn new(start: u64, len: u64) -> Self {
        Self { start, len }
    }

    /// One past the last byte, or `None` on overflow — which for a range built
    /// from a file's own header is a malformed file, not an internal error.
    pub fn end(&self) -> Option<u64> {
        self.start.checked_add(self.len)
    }
}

/// How much of each end of a buffer goes into its identity.
///
/// Both ends rather than one: a container writes its header at the front and
/// its end-of-file mark at the back, so two different files of one size
/// disagree at one end or the other long before they disagree in the middle.
/// 256 is comfortably past HDF5's superblock and NetCDF classic's header start
/// (for an HDF5 file with a userblock, [`SourceIdentity::offset`] samples the
/// superblock itself, since the userblock may be all zeros or a fixed header),
/// and small enough that hashing it on every memo lookup is not worth measuring
/// against the walk it saves.
const SAMPLE_BYTES: usize = 256;

/// FNV-1a over the bytes at each end of `bytes`, as [`SourceIdentity::Buffer`]
/// carries. Not cryptographic: the threat is two files in one session being
/// confused for each other, not an adversary choosing them.
fn sample_of(bytes: &[u8]) -> u64 {
    let head = &bytes[..bytes.len().min(SAMPLE_BYTES)];
    // Overlaps `head` for a buffer shorter than twice the sample, which only
    // hashes those bytes twice.
    let tail = &bytes[bytes.len().saturating_sub(SAMPLE_BYTES)..];
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &byte in head.iter().chain(tail) {
        h ^= u64::from(byte);
        h = h.wrapping_mul(0x1000_0000_01b3);
    }
    h
}

/// What tells one [`ByteSource`]'s bytes from another's.
///
/// [ADR-0005] decision 2 asked for an identity "stronger than length", and this
/// is it. Length alone is not one: two files of the same size are
/// indistinguishable by it, which is how the HDF5 traversal memo came to serve
/// one file's structure for another (#681).
///
/// **Equality is the whole contract.** Equal identities mean the same bytes, so
/// work remembered against one may be reused for the other; unequal identities
/// mean they may differ, and the work is done again. A source that cannot say
/// answers `None` from [`ByteSource::identity`], which is never reused for
/// anything — the safe answer, and only ever slower.
///
/// [ADR-0005]: https://github.com/openfieldglass/fieldglass/blob/master/docs/decisions/0005-byte-access-and-the-remote-seam.md
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum SourceIdentity {
    /// One in-memory buffer: where it begins, how far it runs, and what is at
    /// each end of it.
    ///
    /// Address and length alone would not do. An allocator may hand the same
    /// address out again once a buffer is freed, and a caller may refill one
    /// buffer with a different file in place — neither moves the address or
    /// changes the length, and both are how a memo would go back to answering
    /// for the wrong file. So a sample of the bytes goes in too.
    ///
    /// It is a hash of a bounded sample, so it can collide in principle: two
    /// buffers at one address, of one length, agreeing at both ends are treated
    /// as the same bytes. That rules out every mistake a caller makes by
    /// accident, which is what this is for; it is not a proof, and a source
    /// that can offer one should answer [`Named`](Self::Named) with a version
    /// in the name instead.
    Buffer {
        /// Address of the first byte, in this process.
        addr: usize,
        /// Length in bytes, so two buffers that begin together but run to
        /// different ends are still told apart.
        len: u64,
        /// FNV-1a over the bytes at each end — see the variant doc for what it
        /// catches and what it cannot.
        sample: u64,
    },
    /// A name the host vouches for: a path, a URL, an object key.
    ///
    /// What a source that is not one contiguous buffer has to use. A sparse map
    /// of prefetched ranges has no single address to offer, and that is exactly
    /// the case where a memo is worth the most, since every walk it saves is a
    /// chain of dependent round-trips (ADR-0005).
    ///
    /// **The name has to change when the bytes do**, and only the host can
    /// promise that. A key overwritten with a different object of the same
    /// length is the same failure as an equal-length file, one layer up, and no
    /// inspection of the name would catch it — so a host that has a version,
    /// an ETag or a modification time should put it in the name rather than
    /// leave the promise to the path alone.
    Named {
        /// How the host names this object, version and all.
        name: String,
        /// Size in bytes, so a name reused for an object that has since changed
        /// length does not inherit the old one's memo even where the host
        /// forgot to version it.
        size: u64,
    },
    /// Another source's bytes, read from `offset` on.
    ///
    /// What an adapter that shifts addresses answers, such as the HDF5
    /// reader's view of a file from its superblock past a userblock (#936).
    /// The same bytes from a different start are a different source to a memo
    /// keyed by offset, so the shift is part of the identity.
    ///
    /// The bytes at the new start are sampled too. The outer source's sample
    /// covers its first 256 bytes, which past a userblock are the userblock:
    /// often zeros or a tool's fixed header, and the same in two different
    /// files.
    Offset {
        /// The identity of the source being read from `offset` on.
        source: Box<SourceIdentity>,
        /// How far into that source this one begins.
        offset: u64,
        /// FNV-1a over up to 256 bytes from `offset` on.
        sample: u64,
    },
}

impl SourceIdentity {
    /// The identity of an in-memory buffer.
    ///
    /// Costs a hash of at most 256 bytes from each end, which is what keeps it
    /// callable on every memo lookup rather than once per open.
    #[must_use]
    pub fn of_buffer(bytes: &[u8]) -> Self {
        Self::Buffer {
            addr: bytes.as_ptr().addr(),
            len: bytes.len() as u64,
            sample: sample_of(bytes),
        }
    }

    /// The identity of an object the host can name.
    #[must_use]
    pub fn named(name: impl Into<String>, size: u64) -> Self {
        Self::Named {
            name: name.into(),
            size,
        }
    }

    /// The identity of this source read from `offset` on, where `head` is the
    /// first bytes from `offset` (up to 256 of them are sampled). Offset 0 is
    /// the source itself, so it answers `self` unchanged.
    #[must_use]
    pub fn offset(self, offset: u64, head: &[u8]) -> Self {
        if offset == 0 {
            return self;
        }
        Self::Offset {
            source: Box::new(self),
            offset,
            sample: sample_of(&head[..head.len().min(SAMPLE_BYTES)]),
        }
    }
}

/// Somewhere bytes come from.
///
/// The blanket implementations for `[u8]` and `Vec<u8>` are what make migration
/// incremental: a reader can move to this trait without any of its callers
/// changing, because the buffer they already pass is a `ByteSource`.
pub trait ByteSource {
    /// Total size in bytes.
    fn size(&self) -> u64;

    /// Whether the source holds no bytes at all.
    fn is_empty(&self) -> bool {
        self.size() == 0
    }

    /// Which bytes these are, when the source can say.
    ///
    /// How a reader that memoizes what it found at a file offset asks whether
    /// the next call is about the same file. See [`SourceIdentity`] for what
    /// equality promises.
    ///
    /// The default declines, because there is nothing a source can answer from
    /// [`size`](Self::size) alone that is not the length aliasing this exists to
    /// end — and an identity that is wrong is worse than none, since it turns a
    /// repeated walk into a wrong answer. Declining costs only the walk.
    fn identity(&self) -> Option<SourceIdentity> {
        None
    }

    /// Resolve a batch of ranges before they are read.
    ///
    /// This is where a remote source does its work: one request per contiguous
    /// run, or one multi-range request, with the result cached for the [`read`]
    /// calls that follow. An in-memory source has nothing to do, which is why
    /// the default is a no-op — and why a reader that calls `prefetch` costs
    /// nothing locally.
    ///
    /// Calling it is advisory. `read` must work whether or not a range was
    /// prefetched; skipping the call only costs latency.
    ///
    /// [`read`]: ByteSource::read
    fn prefetch(&self, ranges: &[ByteRange]) -> Result<(), FieldglassError> {
        let _ = ranges;
        Ok(())
    }

    /// Read one range.
    ///
    /// Borrowed when the source already holds the bytes, so the in-memory path
    /// is a slice and not a copy. Errors when the range runs past the end —
    /// every range here derives from a file's own header, so out of bounds
    /// means the file said something untrue about itself.
    fn read(&self, range: ByteRange) -> Result<Cow<'_, [u8]>, FieldglassError>;
}

/// Somewhere *keyed* objects come from.
///
/// [`ByteSource`] models one object addressed by byte range: a GRIB file, a
/// NetCDF file, an archive somebody range-fetches into. A great deal of
/// meteorological data is not shaped like that. A Zarr store is a key for every
/// chunk and every metadata document; a directory is a key per file; a kerchunk
/// reference document is a key per chunk pointing into somebody else's object.
/// Reaching those needs a different seam, and this is it.
///
/// The two are siblings rather than one wrapping the other. A caller that has
/// an object and wants part of it uses `ByteSource`; a caller that has a name
/// and wants the object uses this. Nothing here is layered on ranges, because a
/// key-addressed store has no offsets to speak of.
///
/// # The rules are `ByteSource`'s
///
/// **Synchronous**, because fetching is the host's and ADR-0005 decision 1
/// keeps the library out of it: an implementation that reaches the network does
/// its waiting behind [`prefetch`](Self::prefetch), and every read after that is
/// a lookup.
///
/// **[`prefetch`](Self::prefetch) is advisory.** [`get`](Self::get) works
/// whether or not a key was prefetched; skipping the call costs latency and
/// nothing else. That is what lets a walker be written once and run against an
/// in-memory store, a directory and a bucket.
///
/// # An absent key is not an error
///
/// [`get`](Self::get) answers `Ok(None)` for a key the store does not hold,
/// because for the thing this seam exists to read, absence is ordinary and
/// frequent: a sparse Zarr array stores no object for a chunk that is entirely
/// fill value, and the missing chunks are the point rather than a fault. A
/// signature that made absence an error would push every caller into matching
/// on an error kind to recover the normal case.
///
/// [`require`](Self::require) is the other half, for the keys that must be
/// there — an array's own metadata document — and it is a provided method so
/// the two cannot disagree about what absence means.
///
/// ```
/// use fieldglass_core::bytes::{MemoryObjects, ObjectSource};
///
/// let store = MemoryObjects::from_iter([
///     ("temp/.zarray", b"{}".to_vec()),
///     ("temp/0.0", b"chunk".to_vec()),
/// ]);
///
/// // One batch before any read, which is where a remote store does its work.
/// store.prefetch(&["temp/.zarray", "temp/0.0"])?;
///
/// assert_eq!(store.get("temp/0.0")?.as_deref(), Some(&b"chunk"[..]));
/// // Absent, not broken: this chunk is the fill value.
/// assert!(store.get("temp/0.1")?.is_none());
/// assert_eq!(store.list("temp/")?, ["temp/.zarray", "temp/0.0"]);
/// # Ok::<(), fieldglass_core::FieldglassError>(())
/// ```
pub trait ObjectSource {
    /// The object stored under `key`, or `None` if the store does not hold one.
    ///
    /// Borrowed when the store already has the bytes, so an in-memory read is a
    /// slice and not a copy — the same reason [`ByteSource::read`] borrows.
    fn get(&self, key: &str) -> Result<Option<Cow<'_, [u8]>>, FieldglassError>;

    /// Every key the store holds that begins with `prefix`, in sorted order.
    ///
    /// Sorted so a walk is reproducible: two hosts listing the same store hand
    /// their reader the same sequence, and a test can assert on it. A prefix
    /// that matches nothing is an empty list, not an error — an empty group is
    /// a group.
    fn list(&self, prefix: &str) -> Result<Vec<String>, FieldglassError>;

    /// The *immediate* children under `prefix`, in sorted order.
    ///
    /// Objects directly under it by their whole key, and child "directories"
    /// as the prefix they are — `temp/`, ending in a slash. A caller tells the
    /// two apart with [`str::ends_with`].
    ///
    /// This is the listing a walker wants, and [`list`](Self::list) is not it.
    /// `list` returns every key beneath the prefix, so walking a store with it
    /// enumerates every chunk of every array to find a handful of metadata
    /// documents. That is nothing on a directory and millions of keys on a
    /// bucket.
    ///
    /// The default filters `list`, so no implementation has to change, and it
    /// pays a pass over every key below the prefix. [`MemoryObjects`] and
    /// [`PrefetchedObjects`] override it with one lookup per child, so a walk
    /// down a deep store is not quadratic in its depth (#2479). A
    /// bucket-backed one overrides it with a delimiter listing, which is the
    /// same answer for one request instead of a paged walk of the whole
    /// store. A wrapper forwards it, or the source it wraps is listed through
    /// the default.
    ///
    /// ```
    /// use fieldglass_core::bytes::{MemoryObjects, ObjectSource};
    ///
    /// let store = MemoryObjects::from_iter([
    ///     (".zgroup", b"{}".to_vec()),
    ///     ("temp/.zarray", b"{}".to_vec()),
    ///     ("temp/0/0", b"chunk".to_vec()),
    ///     ("temp/1/0", b"chunk".to_vec()),
    /// ]);
    ///
    /// assert_eq!(store.list_children("")?, [".zgroup", "temp/"]);
    /// // The array's own documents, and its chunk rows as directories — the
    /// // chunks themselves are never named.
    /// assert_eq!(store.list_children("temp/")?, ["temp/.zarray", "temp/0/", "temp/1/"]);
    /// # Ok::<(), fieldglass_core::FieldglassError>(())
    /// ```
    fn list_children(&self, prefix: &str) -> Result<Vec<String>, FieldglassError> {
        let mut children: Vec<String> = Vec::new();
        for key in self.list(prefix)? {
            // `list` promises sorted keys, and every key sharing a first
            // segment after the prefix shares a literal prefix — so they are
            // contiguous and comparing against the last one is the whole
            // deduplication.
            let child = match key.get(prefix.len()..).and_then(|r| r.split_once('/')) {
                Some((segment, _)) => format!("{prefix}{segment}/"),
                None => key,
            };
            if children.last() != Some(&child) {
                children.push(child);
            }
        }
        Ok(children)
    }

    /// Resolve a batch of keys before they are read.
    ///
    /// Where a remote store does its work: one request per key, or one batched
    /// request, with the result held for the [`get`](Self::get) calls that
    /// follow. An in-memory store has nothing to do, which is why the default
    /// is a no-op and why a reader that calls it costs nothing locally.
    ///
    /// Advisory, as [`ByteSource::prefetch`] is: a key that was not prefetched
    /// still reads.
    fn prefetch(&self, keys: &[&str]) -> Result<(), FieldglassError> {
        let _ = keys;
        Ok(())
    }

    /// The object stored under `key`, erroring when the store does not hold it.
    ///
    /// For the keys whose absence really is a fault — an array's metadata
    /// document, a group's — so that a caller does not write the same
    /// `ok_or_else` at each of them, and so every reader words it identically.
    fn require(&self, key: &str) -> Result<Cow<'_, [u8]>, FieldglassError> {
        self.get(key)?.ok_or_else(|| {
            FieldglassError::Parse(format!(
                "this store holds no object under {key}",
                key = quoted(key)
            ))
        })
    }

    /// Which of `keys` this source was never given, so it cannot say whether
    /// the store holds them (#1124, #1163).
    ///
    /// A source over what a host fetched ([`PrefetchedObjects`]) knows one of
    /// three things about a key: its bytes; that the store holds none, because
    /// the host's fetch was a 404; or nothing, because the host never fetched
    /// it. [`get`](Self::get) answers the third as it answers the second,
    /// `None`, so a walk that asks for documents a store may not have still
    /// opens on the metadata alone. A read about to take `None` as a chunk's
    /// fill value asks this first: a chunk nobody fetched is not one the store
    /// left unwritten, and filling it would show fill values as data.
    ///
    /// Empty by default: a whole map or a directory answers every key itself.
    ///
    /// **A wrapper must forward this.** One that wraps another source and
    /// takes the default answers "nothing unfetched" for whatever it wraps, and
    /// a read through it fills the keys nobody fetched with fill values.
    fn unfetched(&self, keys: &[&str]) -> Vec<String> {
        let _ = keys;
        Vec::new()
    }

    /// How many bytes the object under `key` holds, or `None` when the store
    /// holds none (#1123).
    ///
    /// A reader that addresses part of an object from its end — a Zarr shard
    /// whose index is its last bytes — needs this before it can name the
    /// range. A source given only some ranges of an object knows its size all
    /// the same, because the host learnt it beside the bytes (an HTTP
    /// `HEAD`'s `Content-Length`, or a `Content-Range`).
    ///
    /// The default reads the object, which a whole map or a directory does
    /// anyway.
    fn object_size(&self, key: &str) -> Result<Option<u64>, FieldglassError> {
        Ok(self.get(key)?.map(|bytes| bytes.len() as u64))
    }

    /// Bytes `range` of the object under `key`, or `None` when the store holds
    /// no such object (#1123).
    ///
    /// What a reader asks for when it wants part of an object rather than the
    /// whole of it: one inner chunk of a Zarr shard, or the shard's index. A
    /// range past the object's end is an error, as [`ByteSource::read`] has it.
    ///
    /// The default slices [`get`](Self::get), so a whole map or a directory
    /// answers without change and borrows when it can.
    fn get_range(
        &self,
        key: &str,
        range: ByteRange,
    ) -> Result<Option<Cow<'_, [u8]>>, FieldglassError> {
        let Some(object) = self.get(key)? else {
            return Ok(None);
        };
        Ok(Some(match object {
            Cow::Borrowed(bytes) => slice_of(bytes, range)?,
            Cow::Owned(bytes) => Cow::Owned(slice_of(&bytes, range)?.into_owned()),
        }))
    }

    /// Which of `wanted` this source cannot answer [`get_range`](Self::get_range)
    /// for because the host never fetched those bytes (#1123).
    ///
    /// The ranged twin of [`unfetched`](Self::unfetched): a source over what a
    /// host fetched may hold some ranges of an object and not others. A key
    /// it was never given at all is unfetched whatever the range. Empty by
    /// default beyond that, since a whole map or a directory holds every byte
    /// of every object it holds.
    ///
    /// **A wrapper must forward this**, for the reason it forwards
    /// [`unfetched`](Self::unfetched).
    fn unfetched_ranges(&self, wanted: &[(&str, ByteRange)]) -> Vec<(String, ByteRange)> {
        wanted
            .iter()
            .filter(|(key, _)| !self.unfetched(&[key]).is_empty())
            .map(|(key, range)| ((*key).to_string(), *range))
            .collect()
    }

    /// What the source repaired in the container it reads its objects out
    /// of, each with the [`Rule`](crate::Rule) it broke (ADR-0022): a ZIP
    /// archive whose entry names separate folders with `\`, read as `/`.
    /// A reader over the source lists these before its own findings.
    ///
    /// Empty by default, which is the answer for a map or a directory: the
    /// keys are what the host gave, and nothing was read to find them.
    ///
    /// **A wrapper must forward this**, or what the source it wraps
    /// repaired is not said.
    fn findings(&self) -> Vec<crate::Finding> {
        Vec::new()
    }

    /// The object the bytes of `key` are read out of, when this source reads
    /// `key` from another object, as a kerchunk reference does (#2375): a
    /// range of it, or the whole of it. `None` when the key is an object of
    /// its own, which is the default. [`RangeOrigin`] says which bytes.
    ///
    /// For words only: a reader that refuses what it found under `key` says
    /// where those bytes came from with it, since a place inside them is
    /// not a place in any object the host gave.
    ///
    /// **A wrapper must forward this**, or a refusal through it names only
    /// the key.
    fn range_origin(&self, key: &str) -> Option<RangeOrigin> {
        let _ = key;
        None
    }

    /// Not advertised API: shared with fieldglass-fetchplan and
    /// fieldglass-zarr.
    ///
    /// Whether the objects are a kerchunk reference document's, which
    /// `fieldglass-fetchplan`'s `KerchunkObjects` answers `true`. Such a
    /// store is most often a netCDF or HDF5 file's, whose variable on an
    /// unlimited dimension has the length of its own records, so a Zarr
    /// store over it reads an array shorter than its dimension at the
    /// dimension's length, as netCDF-C does (#2694). `false` by default.
    ///
    /// **A wrapper must forward this.**
    #[doc(hidden)]
    fn is_kerchunk_reference(&self) -> bool {
        false
    }
}

/// Where a source reads the bytes of a key from, when they are another
/// object's ([`ObjectSource::range_origin`], #2375): the object, the byte of
/// it they start at, and how many bytes they are when the source states it.
///
/// A kerchunk reference `[url, offset, length]` is a range of `url`, with a
/// length. A reference `[url]` is the whole of `url`: offset 0 and no length,
/// since the bytes run to the end of the object.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct RangeOrigin {
    object: String,
    offset: u64,
    length: Option<u64>,
}

impl RangeOrigin {
    /// `length` bytes of `object` from byte `offset`, or every byte from
    /// `offset` to its end when `length` is `None`.
    #[must_use]
    pub fn new(object: impl Into<String>, offset: u64, length: Option<u64>) -> Self {
        Self {
            object: object.into(),
            offset,
            length,
        }
    }

    /// The whole of `object`: from byte 0, with no length.
    #[must_use]
    pub fn whole(object: impl Into<String>) -> Self {
        Self::new(object, 0, None)
    }

    /// The object the bytes are read out of, as the source names it: a
    /// kerchunk reference's URL.
    #[must_use]
    pub fn object(&self) -> &str {
        &self.object
    }

    /// The byte of [`object`](Self::object) the bytes start at.
    #[must_use]
    pub fn offset(&self) -> u64 {
        self.offset
    }

    /// How many bytes, when the source states it. `None` when they run to
    /// the end of the object, as the whole of one does.
    #[must_use]
    pub fn length(&self) -> Option<u64> {
        self.length
    }
}

/// An [`ObjectSource`] over a map.
///
/// What a test, a fixture and an already-downloaded store all want: the objects
/// and nothing else. It used to record what was asked of it as well, which made
/// it a store that grew a string per read forever — fine for a test that reads a
/// dozen keys, and a leak for the host that uses it as its *real* store for an
/// opened directory (#659). Recording is `fieldglass_core::testing::Recording`
/// now — named rather than linked, because that module is behind the `testing`
/// feature and this item is not — and it records for any source rather than
/// only for this one.
#[derive(Debug, Default)]
pub struct MemoryObjects {
    objects: BTreeMap<String, Vec<u8>>,
}

impl MemoryObjects {
    /// An empty store.
    pub fn new() -> Self {
        Self::default()
    }

    /// Add one object, replacing anything under that key.
    pub fn insert(&mut self, key: impl Into<String>, bytes: Vec<u8>) {
        self.objects.insert(key.into(), bytes);
    }

    /// How many objects the store holds.
    pub fn len(&self) -> usize {
        self.objects.len()
    }

    /// Whether the store holds nothing.
    pub fn is_empty(&self) -> bool {
        self.objects.is_empty()
    }
}

impl<K: Into<String>> FromIterator<(K, Vec<u8>)> for MemoryObjects {
    fn from_iter<I: IntoIterator<Item = (K, Vec<u8>)>>(iter: I) -> Self {
        Self {
            objects: iter.into_iter().map(|(k, v)| (k.into(), v)).collect(),
        }
    }
}

/// So a caller holding `&O` can pass it where an `ObjectSource` is wanted —
/// the same forwarding [`ByteSource`] has, which lets a reader borrow its store
/// rather than own it and a test keep the store to inspect afterwards.
impl<O: ObjectSource + ?Sized> ObjectSource for &O {
    fn get(&self, key: &str) -> Result<Option<Cow<'_, [u8]>>, FieldglassError> {
        (**self).get(key)
    }

    fn list(&self, prefix: &str) -> Result<Vec<String>, FieldglassError> {
        (**self).list(prefix)
    }

    fn list_children(&self, prefix: &str) -> Result<Vec<String>, FieldglassError> {
        (**self).list_children(prefix)
    }

    fn prefetch(&self, keys: &[&str]) -> Result<(), FieldglassError> {
        (**self).prefetch(keys)
    }

    fn unfetched(&self, keys: &[&str]) -> Vec<String> {
        (**self).unfetched(keys)
    }

    fn object_size(&self, key: &str) -> Result<Option<u64>, FieldglassError> {
        (**self).object_size(key)
    }

    fn get_range(
        &self,
        key: &str,
        range: ByteRange,
    ) -> Result<Option<Cow<'_, [u8]>>, FieldglassError> {
        (**self).get_range(key, range)
    }

    fn unfetched_ranges(&self, wanted: &[(&str, ByteRange)]) -> Vec<(String, ByteRange)> {
        (**self).unfetched_ranges(wanted)
    }

    fn findings(&self) -> Vec<crate::Finding> {
        (**self).findings()
    }

    fn range_origin(&self, key: &str) -> Option<RangeOrigin> {
        (**self).range_origin(key)
    }

    fn is_kerchunk_reference(&self) -> bool {
        (**self).is_kerchunk_reference()
    }
}

/// Not advertised API: shared with the format crates' sources.
///
/// What [`ObjectSource::list_children`] returns for a store whose objects
/// are the keys of `objects` for which `holds` is true, found with a range
/// of the map for each child rather than a pass over every key below
/// `prefix` (#2479). A child directory's run of keys is stepped over in one
/// lookup, so listing a directory costs its children, not everything below
/// it. The answer is the provided method's, in the same order.
#[doc(hidden)]
pub fn sorted_children<V>(
    objects: &BTreeMap<String, V>,
    prefix: &str,
    holds: impl Fn(&V) -> bool,
) -> Vec<String> {
    use std::ops::Bound;
    let mut children = Vec::new();
    // The first key a child can be: `prefix` itself, then past each child.
    let mut from: Bound<std::borrow::Cow<'_, str>> = Bound::Included(prefix.into());
    loop {
        let bounds = (from.as_ref().map(|from| &**from), Bound::Unbounded);
        let Some((key, value)) = objects.range::<str, _>(bounds).next() else {
            break;
        };
        if !key.starts_with(prefix) {
            break;
        }
        let Some(at) = key[prefix.len()..].find('/') else {
            if holds(value) {
                children.push(key.clone());
            }
            from = Bound::Excluded(key.as_str().into());
            continue;
        };
        // The directory `prefix` + segment + `/`. Every key below it sorts
        // before the same text with its `/` raised to `0`, the next byte.
        let dir = &key[..prefix.len() + at + 1];
        let past = format!("{}0", &dir[..dir.len() - 1]);
        let held = objects
            .range::<str, _>((Bound::Included(dir), Bound::Excluded(past.as_str())))
            .any(|(_, value)| holds(value));
        if held {
            children.push(dir.to_string());
        }
        from = Bound::Included(past.into());
    }
    children
}

/// The keys of `objects` that begin with `prefix` and for which `holds` is
/// true, in key order, from a range of the map rather than a pass over every
/// key it has.
fn sorted_keys_under<V>(
    objects: &BTreeMap<String, V>,
    prefix: &str,
    holds: impl Fn(&V) -> bool,
) -> Vec<String> {
    use std::ops::Bound;
    objects
        .range::<str, _>((Bound::Included(prefix), Bound::Unbounded))
        .take_while(|(key, _)| key.starts_with(prefix))
        .filter(|(_, value)| holds(value))
        .map(|(key, _)| key.clone())
        .collect()
}

impl ObjectSource for MemoryObjects {
    fn get(&self, key: &str) -> Result<Option<Cow<'_, [u8]>>, FieldglassError> {
        Ok(self.objects.get(key).map(|bytes| Cow::Borrowed(&bytes[..])))
    }

    fn list(&self, prefix: &str) -> Result<Vec<String>, FieldglassError> {
        // `BTreeMap` is already in key order, so the sorted contract costs a
        // range rather than a sort.
        Ok(sorted_keys_under(&self.objects, prefix, |_| true))
    }

    /// One lookup per child, not a pass over every key below `prefix`, so a
    /// walk down a deep store is not quadratic in its depth (#2479).
    fn list_children(&self, prefix: &str) -> Result<Vec<String>, FieldglassError> {
        Ok(sorted_children(&self.objects, prefix, |_| true))
    }
}

/// An [`ObjectSource`] over the objects a host has fetched so far, which knows
/// the keys it was never given (#1124).
///
/// A page reading a remote store fetches a few objects at a time and opens the
/// store over what it holds. Each key it fetched is either bytes or absent (a
/// 404), and an absent chunk is the array's fill value. Every other key is one
/// it has not fetched, which [`MemoryObjects`] cannot tell from absent: a chunk
/// the host forgot would read as fill values. This source names those keys
/// through [`unfetched`](ObjectSource::unfetched), and a region read refuses
/// them rather than filling them.
///
/// [`get`](ObjectSource::get) answers `None` for a key never given, as for an
/// absent one, so the store's walk, which asks for documents a store may not
/// have, opens on the metadata alone.
///
/// **Part of an object** is given with [`insert_range`](Self::insert_range):
/// a range the host fetched and the object's whole size, which it learnt with
/// the bytes (#1123). That is how a page reads a few inner chunks of a Zarr
/// shard rather than the shard. Such a key answers
/// [`get_range`](ObjectSource::get_range) for any range inside one range it
/// was given, and [`object_size`](ObjectSource::object_size). Its whole object
/// was never given, so [`unfetched`](ObjectSource::unfetched) names it and
/// [`get`](ObjectSource::get) refuses it rather than answering `None`, which
/// would read the object as absent. That refusal, and
/// [`get_range`](ObjectSource::get_range)'s for bytes never given, is
/// [`FieldglassError::NotFetched`] naming the key.
///
/// ```
/// use fieldglass_core::bytes::{ByteRange, ObjectSource, PrefetchedObjects};
///
/// let mut store = PrefetchedObjects::new();
/// store.insert("temp/0.0", b"chunk".to_vec());
/// store.insert_absent("temp/0.1"); // fetched, and a 404: the fill value
///
/// assert!(store.get("temp/0.1")?.is_none());
/// assert_eq!(store.list("temp/")?, ["temp/0.0"]);
/// assert_eq!(store.unfetched(&["temp/0.0", "temp/0.1", "temp/0.2"]), ["temp/0.2"]);
///
/// // Bytes 4..8 of a 100-byte shard, and nothing else of it.
/// store.insert_range("temp/c/0/0", 100, 4, b"abcd".to_vec())?;
/// assert_eq!(store.object_size("temp/c/0/0")?, Some(100));
/// let part = store.get_range("temp/c/0/0", ByteRange::new(5, 2))?;
/// assert_eq!(part.as_deref(), Some(&b"bc"[..]));
/// assert_eq!(
///     store.unfetched_ranges(&[("temp/c/0/0", ByteRange::new(8, 4))]),
///     [("temp/c/0/0".to_string(), ByteRange::new(8, 4))]
/// );
/// # Ok::<(), fieldglass_core::FieldglassError>(())
/// ```
#[derive(Debug, Default)]
pub struct PrefetchedObjects {
    objects: BTreeMap<String, Fetched>,
}

/// What a host gave [`PrefetchedObjects`] under one key.
#[derive(Debug)]
enum Fetched {
    /// The whole object.
    Whole(Vec<u8>),
    /// A fetch that found no object: a 404.
    Absent,
    /// Some ranges of an object `size` bytes long, by their first byte.
    Ranges {
        size: u64,
        ranges: BTreeMap<u64, Vec<u8>>,
    },
}

impl PrefetchedObjects {
    /// A source given nothing yet.
    pub fn new() -> Self {
        Self::default()
    }

    /// An object the host fetched, replacing anything given under that key.
    pub fn insert(&mut self, key: impl Into<String>, bytes: Vec<u8>) {
        self.objects.insert(key.into(), Fetched::Whole(bytes));
    }

    /// A key the host fetched and the store does not hold (a 404), replacing
    /// anything given under it. A chunk given this way reads as its array's
    /// fill value.
    pub fn insert_absent(&mut self, key: impl Into<String>) {
        self.objects.insert(key.into(), Fetched::Absent);
    }

    /// Bytes the host fetched from `offset` of the object under `key`, which
    /// is `size` bytes long (#1123). Ranges add up: give each one the host
    /// fetched. A key given whole keeps its whole object.
    ///
    /// # Errors
    ///
    /// [`FieldglassError::InvalidRequest`] for a range that runs past `size`,
    /// a `size` other than one already given for the key (or than its whole
    /// object's length), and a key already given as absent: each says the
    /// host's fetches disagree about the object. Nothing is kept from a
    /// refused call.
    pub fn insert_range(
        &mut self,
        key: impl Into<String>,
        size: u64,
        offset: u64,
        bytes: Vec<u8>,
    ) -> Result<(), FieldglassError> {
        let key = key.into();
        let end = offset.checked_add(bytes.len() as u64);
        if end.is_none_or(|end| end > size) {
            return Err(FieldglassError::invalid_request(format!(
                "bytes {offset}..+{} of {key} run past its stated size of {size}",
                bytes.len(),
                key = quoted(&key)
            )));
        }
        let disagrees = |given: u64| {
            FieldglassError::invalid_request(format!(
                "{key} was given as {} long, and now as {size}",
                counted(given, "byte"),
                key = quoted(&key)
            ))
        };
        match self.objects.get_mut(&key) {
            None => {
                self.objects.insert(
                    key,
                    Fetched::Ranges {
                        size,
                        ranges: BTreeMap::from([(offset, bytes)]),
                    },
                );
            }
            Some(Fetched::Ranges {
                size: given,
                ranges,
            }) => {
                if *given != size {
                    return Err(disagrees(*given));
                }
                // Two fetches from one offset: keep the longer.
                let longer = ranges
                    .get(&offset)
                    .is_none_or(|held| held.len() < bytes.len());
                if longer {
                    ranges.insert(offset, bytes);
                }
            }
            Some(Fetched::Whole(whole)) => {
                if whole.len() as u64 != size {
                    return Err(disagrees(whole.len() as u64));
                }
            }
            Some(Fetched::Absent) => {
                return Err(FieldglassError::invalid_request(format!(
                    "{key} was given as absent (a 404), and now with bytes",
                    key = quoted(&key)
                )));
            }
        }
        Ok(())
    }

    /// How many keys the source was given, absent ones and ones given by range
    /// included.
    pub fn len(&self) -> usize {
        self.objects.len()
    }

    /// Whether it was given none.
    pub fn is_empty(&self) -> bool {
        self.objects.is_empty()
    }

    /// The bytes of `range` from what was given under `key`: `Ok(None)` when
    /// the key was given as absent, `Err` with `true` when those bytes were
    /// never given, and `Err` with `false` for a range past the object's end.
    fn ranged(&self, key: &str, range: ByteRange) -> Result<Option<&[u8]>, bool> {
        let end = range.end().ok_or(false)?;
        match self.objects.get(key) {
            None => Err(true),
            Some(Fetched::Absent) => Ok(None),
            Some(Fetched::Whole(bytes)) => match slice_of(bytes, range) {
                Ok(Cow::Borrowed(part)) => Ok(Some(part)),
                _ => Err(false),
            },
            Some(Fetched::Ranges { size, ranges }) => {
                if end > *size {
                    return Err(false);
                }
                if range.len == 0 {
                    return Ok(Some(&[]));
                }
                // Any given range that starts at or before `range` and runs
                // to its end holds it.
                ranges
                    .range(..=range.start)
                    .rev()
                    .find_map(|(&at, bytes)| {
                        let from = usize::try_from(range.start - at).ok()?;
                        let to = from.checked_add(usize::try_from(range.len).ok()?)?;
                        bytes.get(from..to)
                    })
                    .map(Some)
                    .ok_or(true)
            }
        }
    }
}

impl ObjectSource for PrefetchedObjects {
    fn get(&self, key: &str) -> Result<Option<Cow<'_, [u8]>>, FieldglassError> {
        match self.objects.get(key) {
            None | Some(Fetched::Absent) => Ok(None),
            Some(Fetched::Whole(bytes)) => Ok(Some(Cow::Borrowed(bytes))),
            // `None` would read the object as one the store never wrote. The
            // whole object is what was never given, so it is named whole, as
            // `unfetched` names it (#2667).
            Some(Fetched::Ranges { .. }) => {
                Err(FieldglassError::not_fetched(vec![key.to_string()]))
            }
        }
    }

    fn list(&self, prefix: &str) -> Result<Vec<String>, FieldglassError> {
        // The objects the store holds; an absent key is not one. `BTreeMap`
        // keeps them in key order, which the sorted contract asks for.
        Ok(sorted_keys_under(&self.objects, prefix, |fetched| {
            !matches!(fetched, Fetched::Absent)
        }))
    }

    /// One lookup per child, as for [`MemoryObjects`], and a directory
    /// whose every key is absent is not one (#2479).
    fn list_children(&self, prefix: &str) -> Result<Vec<String>, FieldglassError> {
        Ok(sorted_children(&self.objects, prefix, |fetched| {
            !matches!(fetched, Fetched::Absent)
        }))
    }

    /// A key never given, and one given only by range, whose whole object
    /// was never fetched.
    fn unfetched(&self, keys: &[&str]) -> Vec<String> {
        keys.iter()
            .filter(|key| matches!(self.objects.get(**key), None | Some(Fetched::Ranges { .. })))
            .map(|key| (*key).to_string())
            .collect()
    }

    fn object_size(&self, key: &str) -> Result<Option<u64>, FieldglassError> {
        Ok(match self.objects.get(key) {
            None | Some(Fetched::Absent) => None,
            Some(Fetched::Whole(bytes)) => Some(bytes.len() as u64),
            Some(Fetched::Ranges { size, .. }) => Some(*size),
        })
    }

    fn get_range(
        &self,
        key: &str,
        range: ByteRange,
    ) -> Result<Option<Cow<'_, [u8]>>, FieldglassError> {
        match self.ranged(key, range) {
            Ok(part) => Ok(part.map(Cow::Borrowed)),
            // The host has not fetched those bytes: the key, as
            // `unfetched_ranges` would name the range (#2667).
            Err(true) => Err(FieldglassError::not_fetched(vec![key.to_string()])),
            Err(false) => Err(FieldglassError::Parse(format!(
                "bytes {}..+{} of {key} run past the object's end",
                range.start,
                range.len,
                key = quoted(key)
            ))),
        }
    }

    /// Each range whose bytes were never given: the key was not given at all,
    /// or only ranges of it were and none holds this one. A range past the
    /// object's end is not named: no fetch can supply it, and reading it is
    /// refused as past the end.
    fn unfetched_ranges(&self, wanted: &[(&str, ByteRange)]) -> Vec<(String, ByteRange)> {
        wanted
            .iter()
            .filter(|(key, range)| self.ranged(key, *range) == Err(true))
            .map(|(key, range)| ((*key).to_string(), *range))
            .collect()
    }
}

/// Narrow a length, count or offset that came out of a file to `usize`.
///
/// This is the "at the point it has bounded the value" step [`ByteRange`]
/// describes. A file field is `u64` because the file says so; `usize` is 32 bits
/// wide on `wasm32-unknown-unknown`, the browser target the crate is built for.
/// A bare `as usize` there wraps, and the wrapped value can still pass the
/// bounds check that follows it — so the reader goes on to slice the wrong
/// bytes and answer confidently with the wrong field. Failing the parse instead
/// keeps a 32-bit host from disagreeing silently with a 64-bit one.
///
/// `what` names the field for the error message, e.g. `"NetCDF vsize"`.
///
/// Only a value that can genuinely exceed `u32::MAX` needs this. A field read
/// from four bytes or fewer already fits `usize` on every target Rust supports,
/// since `usize` is at least 32 bits wide; it is the 8-byte HDF5 lengths and
/// offsets, and products of several dimensions, that can overflow.
pub fn checked_usize(value: u64, what: &str) -> Result<usize, FieldglassError> {
    usize::try_from(value).map_err(|_| {
        FieldglassError::Parse(format!(
            "{what} {value} does not fit this target's address space"
        ))
    })
}

/// A [`FileCursor`]'s first window.
///
/// Small on purpose. Most structures a traversal walks are a few dozen bytes —
/// an HDF5 B-tree node prefix, a GRIB section header — and a generous first
/// window would read a hundred times what they need.
pub const FIRST_WINDOW_BYTES: usize = 64;

/// The largest window a [`FileCursor`] or [`find_forward`] will grow to.
///
/// Each refill doubles, so a cursor that keeps going reaches a structure of `N`
/// bytes in `log2(N/64)` reads having fetched under `2N`, rather than one read
/// per field (a round trip per integer over a transport) or one fixed large
/// window per structure (a hundredfold over-read on the small ones). Both axes
/// matter and this is the shape that bounds both.
pub const MAX_WINDOW_BYTES: usize = 64 << 10;

/// Read exactly the bytes `range` names.
///
/// "Exactly" is the whole point. [`ByteSource::read`] bounds-checks the range
/// against the source's own size, which an in-memory buffer can always honor;
/// a transport with a truncated response cannot, and every caller goes on to
/// index the result at offsets the file told it about. So the length is checked
/// once, here, rather than at each call site that would otherwise have to.
///
/// A range longer than this target can address is refused rather than
/// narrowed — see [`checked_usize`].
pub fn read_exact<S: ByteSource + ?Sized>(
    source: &S,
    range: ByteRange,
) -> Result<Cow<'_, [u8]>, FieldglassError> {
    let len = checked_usize(range.len, "byte range length")?;
    let got = source.read(range)?;
    if got.len() != len {
        return Err(FieldglassError::ShortRead {
            at: range.start,
            got: got.len() as u64,
            wanted: range.len,
        });
    }
    Ok(got)
}

/// [`read_exact`] for a length already in hand as a `usize`.
pub fn read_at<S: ByteSource + ?Sized>(
    source: &S,
    addr: u64,
    len: usize,
) -> Result<Cow<'_, [u8]>, FieldglassError> {
    read_exact(source, ByteRange::new(addr, len as u64))
}

/// Read up to `len` bytes at `addr`, stopping at the end of the source.
///
/// For the reads whose length is not yet known — a superblock prefix, an object
/// header whose size field is inside the bytes being read — where running short
/// is ordinary and the parse that follows does its own bounds checking. An
/// `addr` past the end is still an error: that is a bad address, not a short
/// read.
pub fn read_up_to<S: ByteSource + ?Sized>(
    source: &S,
    addr: u64,
    len: usize,
) -> Result<Cow<'_, [u8]>, FieldglassError> {
    let size = source.size();
    if addr > size {
        return Err(FieldglassError::Parse(format!(
            "address {addr} past end of file ({})",
            counted(size, "byte")
        )));
    }
    let available = size - addr;
    source.read(ByteRange::new(addr, (len as u64).min(available)))
}

/// Read the first `len` bytes at `addr` for format detection: as many as the
/// source holds, up to `len`, and a read that comes back with fewer than that
/// is an error (#998).
///
/// [`read_up_to`] for a caller whose verdict is "these bytes are no container".
/// A source shorter than `len` is an honest short answer, so the bytes it has
/// are returned; a source that holds the bytes but serves fewer is
/// [`FieldglassError::ShortRead`], which a host can tell from a file it cannot
/// open. An `addr` past the end is an error, as in [`read_up_to`].
pub fn read_head<S: ByteSource + ?Sized>(
    source: &S,
    addr: u64,
    len: usize,
) -> Result<Cow<'_, [u8]>, FieldglassError> {
    let size = source.size();
    if addr > size {
        return Err(FieldglassError::Parse(format!(
            "address {addr} past end of file ({})",
            counted(size, "byte")
        )));
    }
    let want = (len as u64).min(size - addr);
    read_exact(source, ByteRange::new(addr, want))
}

/// The window sizes a scan for a terminator steps through, up to `ceiling`.
///
/// Same argument as [`FileCursor`]'s: a name is usually a dozen bytes, so
/// asking for the ceiling every time would fetch it over a transport to read
/// ten bytes out of it.
pub fn scan_windows(ceiling: usize) -> impl Iterator<Item = usize> {
    std::iter::successors(Some(FIRST_WINDOW_BYTES.min(ceiling)), move |&w| {
        (w < ceiling).then(|| w.saturating_mul(4).min(ceiling))
    })
}

/// The first offset at or after `from` where `span` bytes satisfy `hit`.
///
/// The answer a byte-at-a-time search gives, over a source that charges for
/// every read: `hit` is asked about every position `p` with `p + span` inside
/// the source, in order, and the first `p` it accepts is returned. `None` when
/// no position qualifies, including when fewer than `span` bytes remain.
///
/// The bytes come in growing windows, overlapping by `span - 1` so a match
/// straddling two of them is still seen. Skipping `G` bytes of garbage costs
/// `O(log G)` reads up to [`MAX_WINDOW_BYTES`] and one read per window after
/// that, where a naive search over a transport would cost one per byte.
///
/// # Errors
///
/// [`FieldglassError::InvalidRequest`] for a `span` of zero: every position
/// would trivially match nothing at all, which is a caller bug rather than an
/// answer. Then whatever reading `source` returns.
pub fn find_forward<S: ByteSource + ?Sized>(
    source: &S,
    from: u64,
    span: usize,
    mut hit: impl FnMut(&[u8]) -> bool,
) -> Result<Option<u64>, FieldglassError> {
    if span == 0 {
        return Err(FieldglassError::invalid_request(
            "a forward search needs a non-empty span",
        ));
    }
    let size = source.size();
    let mut at = from;
    let mut window = FIRST_WINDOW_BYTES.max(span);
    loop {
        let available = size.saturating_sub(at);
        if available < span as u64 {
            return Ok(None);
        }
        // `available >= span`, so `want >= span` and the subtraction below
        // cannot underflow.
        let want = (window as u64).min(available) as usize;
        let bytes = read_at(source, at, want)?;
        if let Some(i) = bytes.windows(span).position(&mut hit) {
            return Ok(Some(at + i as u64));
        }
        at += (want - span + 1) as u64;
        window = window.saturating_mul(2).min(MAX_WINDOW_BYTES.max(span));
    }
}

/// A forward cursor over a [`ByteSource`], at an absolute address, that reads
/// in windows rather than fields.
///
/// A structure walk asks for two bytes here and eight there. One
/// [`ByteSource::read`] per field would be free over a buffer and a round trip
/// per integer over a network, which is the cost ADR-0005 exists to keep
/// visible rather than to hide. So a cursor refills in **windows**, and a
/// B-tree node or a run of section headers costs a handful of reads rather than
/// forty.
///
/// The window **grows** rather than starting large, because both mistakes are
/// real. One read per field is a round trip per integer; one fixed 4 KiB window
/// per structure read six times the whole file on a 31 KB HDF5 fixture, because
/// most structures are a few dozen bytes. Starting at [`FIRST_WINDOW_BYTES`] and
/// doubling to [`MAX_WINDOW_BYTES`] bounds the round trips on a long structure
/// and the over-read on a short one at once.
///
/// A window is clamped at the cursor's end — the end of the source, or of the
/// one structure [`within`](Self::within) bounds it to — so the last structure
/// never asks for bytes that are not there, and a read larger than the window is
/// still served in one call.
///
/// Written for the HDF5 traversal (#682) and hoisted here when the GRIB scan
/// needed the same thing (#697).
pub struct FileCursor<'a, S: ?Sized> {
    source: &'a S,
    /// Where the cursor stops: the source's size, or the end of the structure it
    /// was bounded to. Cached so every bounds check is local.
    end: u64,
    /// Address of byte zero of `window`.
    base: u64,
    window: Cow<'a, [u8]>,
    /// Position within `window`.
    pos: usize,
    /// How much the next refill asks for — see [`MAX_WINDOW_BYTES`].
    next_window: usize,
}

/// The cursor's place, not its bytes: a window can be 64 KiB, and a source need
/// not be `Debug` at all.
impl<S: ?Sized> std::fmt::Debug for FileCursor<'_, S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FileCursor")
            .field("position", &self.base.saturating_add(self.pos as u64))
            .field("end", &self.end)
            .field("window", &self.window.len())
            .finish()
    }
}

impl<'a, S: ByteSource + ?Sized> FileCursor<'a, S> {
    /// A cursor positioned at address `addr`, running to the end of the source.
    ///
    /// Nothing is read yet — the first field read fills the window. The address
    /// itself is checked here, so a structure pointer past the end of the file
    /// is refused at the seek rather than at whatever it would have read.
    pub fn at(source: &'a S, addr: u64) -> Result<Self, FieldglassError> {
        Self::within(source, addr, source.size())
    }

    /// A cursor positioned at `addr` that treats `end` as the end of the file.
    ///
    /// For a walk over one structure whose extent is already known — a GRIB
    /// message, whose total length its indicator states — so no window runs
    /// into the next one, and the clamped reads below stop where the structure
    /// does rather than where the source does.
    pub fn within(source: &'a S, addr: u64, end: u64) -> Result<Self, FieldglassError> {
        if end > source.size() || addr > end {
            return Err(FieldglassError::Parse("address past end of file".into()));
        }
        Ok(Self {
            source,
            end,
            base: addr,
            window: Cow::Borrowed(&[]),
            pos: 0,
            next_window: FIRST_WINDOW_BYTES,
        })
    }

    /// The address the cursor is about to read from.
    ///
    /// Saturating rather than bare: this cannot overflow under the cursor's own
    /// invariant (`base <= end`, and the window never runs past it), but that
    /// last step rests on a [`ByteSource`] returning no *more* than it was asked
    /// for, which is a contract and not a type.
    pub fn position(&self) -> u64 {
        self.base.saturating_add(self.pos as u64)
    }

    /// How many bytes lie between the cursor and its end.
    pub fn remaining(&self) -> u64 {
        self.end.saturating_sub(self.position())
    }

    /// Make at least `n` bytes available from the current position.
    ///
    /// Refills when they are not already in the window, growing what it asks
    /// for as a structure turns out to be long — see [`MAX_WINDOW_BYTES`].
    fn need(&mut self, n: usize) -> Result<(), FieldglassError> {
        if self
            .pos
            .checked_add(n)
            .is_some_and(|e| e <= self.window.len())
        {
            return Ok(());
        }
        let addr = self.position();
        let available = self.remaining();
        if (n as u64) > available {
            return Err(FieldglassError::Parse("read past end of file".into()));
        }
        let want = (n.max(self.next_window) as u64).min(available);
        self.next_window = self.next_window.saturating_mul(2).min(MAX_WINDOW_BYTES);
        // `base`/`pos` move with the window rather than after it, so the three
        // never disagree — including on the error return below. A cursor whose
        // position pointed into a window it no longer held would be a trap for
        // the first caller that kept it past an error.
        self.window = self.source.read(ByteRange::new(addr, want))?;
        self.base = addr;
        self.pos = 0;
        // A source that served short would leave the window smaller than the
        // parse is about to index. Catching it here is what keeps every reader
        // above from having to.
        if self.window.len() < n {
            return Err(FieldglassError::ShortRead {
                at: addr,
                got: self.window.len() as u64,
                wanted: n as u64,
            });
        }
        Ok(())
    }

    /// Take `n` bytes, borrowed from the window the cursor is holding.
    ///
    /// Tied to the cursor rather than to the file, because a source that is not
    /// one contiguous buffer has nothing file-lived to lend. Callers that keep
    /// the bytes copy them out.
    pub fn take(&mut self, n: usize) -> Result<&[u8], FieldglassError> {
        self.need(n)?;
        let out = &self.window[self.pos..self.pos + n];
        self.pos += n;
        Ok(out)
    }

    /// Look at up to `n` bytes without consuming them, stopping at the
    /// cursor's end.
    ///
    /// For a parser that takes "the rest of the structure" and checks a length
    /// field inside it: handing it `min(n, remaining)` bytes reproduces exactly
    /// what slicing a whole-file buffer to the structure's end would have, so
    /// a length that overruns is reported with the same count it always was.
    pub fn peek_up_to(&mut self, n: usize) -> Result<&[u8], FieldglassError> {
        let n = (n as u64).min(self.remaining()) as usize;
        self.need(n)?;
        Ok(&self.window[self.pos..self.pos + n])
    }

    /// The next `n` bytes if the window already holds them, without
    /// consuming them. Never reads: `None` when any of them would need a
    /// refill.
    ///
    /// For a caller that wants bytes only when they cost nothing more, such
    /// as an object a scan passes over and may be asked for later.
    pub fn buffered(&self, n: usize) -> Option<&[u8]> {
        let end = self.pos.checked_add(n)?;
        self.window.get(self.pos..end)
    }

    /// Advance `n` bytes without reading them.
    ///
    /// Skipping does not fetch: a field or a whole section the reader does not
    /// want costs nothing over a transport. Skipping past the end is still an
    /// error, because the structure said it had bytes there.
    pub fn skip(&mut self, n: usize) -> Result<(), FieldglassError> {
        if self
            .pos
            .checked_add(n)
            .is_some_and(|e| e <= self.window.len())
        {
            self.pos += n;
            return Ok(());
        }
        let addr = self
            .position()
            .checked_add(n as u64)
            .filter(|&a| a <= self.end)
            .ok_or_else(|| FieldglassError::Parse("skip past end of file".into()))?;
        self.base = addr;
        self.pos = 0;
        self.window = Cow::Borrowed(&[]);
        Ok(())
    }

    /// Take four bytes and require them to be `signature`.
    pub fn tag(&mut self, signature: &[u8; 4]) -> Result<(), FieldglassError> {
        let got = self.take(4)?;
        if got != signature {
            return Err(FieldglassError::Parse(format!(
                "expected signature \"{}\", got \"{}\"",
                crate::printable_bytes(signature),
                crate::printable_bytes(got)
            )));
        }
        Ok(())
    }
}

/// Shared bounds check, so every in-memory implementation reports a range past
/// the end the same way.
fn slice_of(bytes: &[u8], range: ByteRange) -> Result<Cow<'_, [u8]>, FieldglassError> {
    let end = range.end().ok_or_else(|| {
        FieldglassError::Parse(format!(
            "byte range [{}, +{}) overflows u64",
            range.start, range.len
        ))
    })?;
    let (start, end) = (usize::try_from(range.start).ok(), usize::try_from(end).ok());
    match (start, end) {
        // `end > len` and the `usize` conversion failing are the same answer
        // for an in-memory source: the bytes are not there.
        (Some(start), Some(end)) if end <= bytes.len() => Ok(Cow::Borrowed(&bytes[start..end])),
        _ => Err(FieldglassError::Parse(format!(
            "byte range [{}, +{}) exceeds source size {}",
            range.start,
            range.len,
            bytes.len()
        ))),
    }
}

impl ByteSource for [u8] {
    fn size(&self) -> u64 {
        self.len() as u64
    }

    fn identity(&self) -> Option<SourceIdentity> {
        Some(SourceIdentity::of_buffer(self))
    }

    fn read(&self, range: ByteRange) -> Result<Cow<'_, [u8]>, FieldglassError> {
        slice_of(self, range)
    }
}

impl ByteSource for Vec<u8> {
    fn size(&self) -> u64 {
        self.len() as u64
    }

    fn identity(&self) -> Option<SourceIdentity> {
        Some(SourceIdentity::of_buffer(self))
    }

    fn read(&self, range: ByteRange) -> Result<Cow<'_, [u8]>, FieldglassError> {
        slice_of(self, range)
    }
}

/// So an *owned, type-erased* source is a source: `Box<dyn ByteSource>` is what
/// lets one reader instantiation serve every host (#709).
///
/// Without it a caller that does not know the source's type at compile time has
/// to be generic all the way up, which for [`Session`] would mean a type
/// parameter on the whole API — or a second monomorphization of every reader per
/// source type, which is bundle weight the browser build pays for.
///
/// `?Sized` so `Box<dyn ByteSource>` is covered and not only `Box<Concrete>`.
///
/// [`Session`]: https://docs.rs/fieldglass/latest/fieldglass/struct.Session.html
impl<S: ByteSource + ?Sized> ByteSource for Box<S> {
    fn size(&self) -> u64 {
        (**self).size()
    }

    fn identity(&self) -> Option<SourceIdentity> {
        (**self).identity()
    }

    fn prefetch(&self, ranges: &[ByteRange]) -> Result<(), FieldglassError> {
        (**self).prefetch(ranges)
    }

    fn read(&self, range: ByteRange) -> Result<Cow<'_, [u8]>, FieldglassError> {
        (**self).read(range)
    }
}

/// So one allocation can back a reader and a caller at once (#726).
///
/// `&S` lets a reader *borrow* its source, but only for a lifetime, and a
/// `Session` holds its source for as long as it lives — so a host that also
/// needs the bytes itself had to keep a second copy of the file. The GRIB1
/// handle is exactly that host: it reads through a session and edits the file's
/// `P1` octet, which needs the whole buffer. `Arc<[u8]>` gives both one shared
/// allocation, which is what #411 removed a copy to save.
///
/// `?Sized` for the reason `Box`'s impl is, so `Arc<[u8]>` is covered.
impl<S: ByteSource + ?Sized> ByteSource for std::sync::Arc<S> {
    fn size(&self) -> u64 {
        (**self).size()
    }

    fn identity(&self) -> Option<SourceIdentity> {
        (**self).identity()
    }

    fn prefetch(&self, ranges: &[ByteRange]) -> Result<(), FieldglassError> {
        (**self).prefetch(ranges)
    }

    fn read(&self, range: ByteRange) -> Result<Cow<'_, [u8]>, FieldglassError> {
        (**self).read(range)
    }
}

/// So a caller holding `&S` can pass it where a `ByteSource` is wanted, which
/// is what lets a reader borrow its source rather than own it.
impl<S: ByteSource + ?Sized> ByteSource for &S {
    fn size(&self) -> u64 {
        (**self).size()
    }

    fn identity(&self) -> Option<SourceIdentity> {
        (**self).identity()
    }

    fn prefetch(&self, ranges: &[ByteRange]) -> Result<(), FieldglassError> {
        (**self).prefetch(ranges)
    }

    fn read(&self, range: ByteRange) -> Result<Cow<'_, [u8]>, FieldglassError> {
        (**self).read(range)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Keys whose children are easy to get wrong: a sibling that sorts
    /// between a directory and its keys (`a-b` before `a/`), a key that is
    /// a directory's name or ends in `/`, a leading `/`, doubled and
    /// trailing ones, a byte past `/` (`a0`), and text that is not ASCII.
    const KEYS: [&str; 22] = [
        "",
        "/",
        "//x",
        "/t/.zarray",
        ".zgroup",
        "a",
        "a-b",
        "a-b/c",
        "a/",
        "a//",
        "a//b",
        "a/b",
        "a/b/c/d",
        "a/b/e",
        "a/c",
        "a0",
        "a0/z",
        "b/0/0",
        "b/0/1",
        "b/1/0",
        "é/ü",
        "é/ü/v",
    ];

    /// The provided `list_children`, over `list` alone.
    struct Provided(MemoryObjects);

    impl ObjectSource for Provided {
        fn get(&self, key: &str) -> Result<Option<Cow<'_, [u8]>>, FieldglassError> {
            self.0.get(key)
        }

        fn list(&self, prefix: &str) -> Result<Vec<String>, FieldglassError> {
            self.0.list(prefix)
        }
    }

    /// Every prefix a listing might be asked for: each key's own prefixes
    /// at a `/`, and a few that name nothing.
    fn prefixes() -> Vec<String> {
        let mut out: Vec<String> = KEYS
            .iter()
            .flat_map(|key| key.match_indices('/').map(|(at, _)| key[..=at].to_string()))
            .chain(["", "a", "a-", "nowhere/", "é"].map(String::from))
            .collect();
        out.sort();
        out.dedup();
        out
    }

    /// The in-memory stores list a directory's children as the provided
    /// method does, in the same order, by stepping over each child's keys
    /// rather than filtering every key below (#2479). A directory whose
    /// every key a `PrefetchedObjects` was told is absent is not one, as
    /// `list` leaves those keys out.
    #[test]
    fn the_in_memory_stores_list_children_as_the_provided_method_does() {
        let memory = MemoryObjects::from_iter(KEYS.map(|key| (key, vec![0u8])));
        let provided = Provided(MemoryObjects::from_iter(KEYS.map(|key| (key, vec![0u8]))));
        // Absent: every key under `b/0/`, one of `a/b`'s, and a lone key.
        let absent = ["b/0/0", "b/0/1", "a/b/c/d", "a0"];
        let mut prefetched = PrefetchedObjects::new();
        let mut held = MemoryObjects::default();
        for key in KEYS {
            if absent.contains(&key) {
                prefetched.insert_absent(key);
            } else {
                prefetched.insert(key, vec![0u8]);
                held.insert(key, vec![0u8]);
            }
        }
        let held = Provided(held);
        for prefix in prefixes() {
            let expected = provided.list_children(&prefix).unwrap();
            assert_eq!(
                memory.list_children(&prefix).unwrap(),
                expected,
                "{prefix:?}"
            );
            assert_eq!(
                memory.list(&prefix).unwrap(),
                provided.list(&prefix).unwrap()
            );
            let expected = held.list_children(&prefix).unwrap();
            assert_eq!(
                prefetched.list_children(&prefix).unwrap(),
                expected,
                "{prefix:?}"
            );
            assert_eq!(
                prefetched.list(&prefix).unwrap(),
                held.list(&prefix).unwrap()
            );
        }
        assert_eq!(prefetched.list_children("b/").unwrap(), ["b/1/"]);
    }

    /// A key is quoted as it was typed (#1659), not with `{:?}`'s `\u{301}`.
    #[test]
    fn a_missing_object_is_named_by_its_key_as_typed() {
        let store = MemoryObjects::from_iter([("other", vec![1u8])]);
        let err = store.require("tempe\u{301}rature/.zarray").unwrap_err();
        assert!(
            err.to_string()
                .ends_with("under \"tempe\u{301}rature/.zarray\""),
            "{err}"
        );
    }

    #[test]
    fn a_slice_reads_borrowed_not_copied() {
        let data: Vec<u8> = (0..64u8).collect();
        let got = data.read(ByteRange::new(8, 4)).expect("in range");
        assert_eq!(&*got, &[8, 9, 10, 11]);
        // The whole point of `Cow` here: the in-memory path must not allocate,
        // or migrating a reader to the trait would cost a copy per slab.
        assert!(
            matches!(got, Cow::Borrowed(_)),
            "an in-memory source must lend its bytes, not clone them"
        );
        assert!(std::ptr::eq(got.as_ptr(), data[8..].as_ptr()));
    }

    #[test]
    fn a_range_past_the_end_is_an_error_not_a_panic() {
        let data = vec![0u8; 16];
        for range in [
            ByteRange::new(16, 1),
            ByteRange::new(0, 17),
            ByteRange::new(u64::MAX, 1),
            ByteRange::new(1, u64::MAX),
        ] {
            assert!(
                data.read(range).is_err(),
                "{range:?} should be rejected, not sliced"
            );
        }
        // The boundary itself is fine, and so is an empty range at it.
        assert!(data.read(ByteRange::new(16, 0)).is_ok());
        assert!(data.read(ByteRange::new(0, 16)).is_ok());
    }

    #[test]
    fn prefetch_is_a_no_op_that_still_has_to_be_callable() {
        let data = vec![0u8; 8];
        // Ranges that would fail to read are not an error to prefetch: the call
        // is advisory, and a source is free to ignore it entirely.
        assert!(
            data.prefetch(&[ByteRange::new(0, 4), ByteRange::new(99, 4)])
                .is_ok()
        );
    }

    #[test]
    fn checked_usize_passes_through_what_the_target_can_address() {
        assert_eq!(checked_usize(0, "n").unwrap(), 0);
        assert_eq!(checked_usize(4_294_967_295, "n").unwrap(), 4_294_967_295);
    }

    #[test]
    fn checked_usize_refuses_to_wrap_a_value_a_32_bit_target_cannot_hold() {
        // 0x1_0000_0000 fits `u64` and does not fit a 32-bit `usize`. The
        // assertion has to hold on both widths, because the point of the helper
        // is that the two disagree with an error rather than with a value: a
        // 64-bit host returns the number unchanged, a 32-bit one refuses. What
        // is ruled out on either is the wrap `as usize` would have given.
        for value in [1u64 << 32, (1u64 << 32) + 7, u64::MAX] {
            match checked_usize(value, "field") {
                Ok(n) => {
                    assert_eq!(usize::BITS, 64, "only a 64-bit target can hold {value}");
                    assert_eq!(n as u64, value, "a value that fits must not be altered");
                }
                Err(err) => {
                    assert_eq!(usize::BITS, 32);
                    assert!(
                        err.to_string().contains("does not fit"),
                        "unexpected message: {err}"
                    );
                }
            }
        }
    }

    #[test]
    fn two_buffers_of_equal_length_have_different_identities() {
        // The whole point of #681: length alone said these were the same file.
        let (a, b) = (vec![0u8; 32], vec![1u8; 32]);
        assert_eq!(a.size(), b.size());
        assert_ne!(a.identity(), b.identity());
        // And a buffer is equal to itself, or no memo could ever hit.
        assert_eq!(a.identity(), a.identity());
    }

    #[test]
    fn a_buffer_and_a_slice_of_it_are_the_same_source() {
        // A reader holds a `Vec` and hands its traversal a `&[u8]`. Those are
        // the same bytes, so they have to be the same identity or every memo
        // keyed on this would miss on every call.
        let data = vec![7u8; 16];
        let as_slice: &[u8] = &data;
        assert_eq!(data.identity(), as_slice.identity());
    }

    #[test]
    fn a_source_that_will_not_say_is_never_reused() {
        struct Silent(Vec<u8>);
        impl ByteSource for Silent {
            fn size(&self) -> u64 {
                self.0.len() as u64
            }
            fn read(&self, range: ByteRange) -> Result<Cow<'_, [u8]>, FieldglassError> {
                slice_of(&self.0, range)
            }
        }
        // The default declines, and a decline must not compare equal to another
        // decline — that is what keeps an unidentified source out of a memo.
        let (a, b) = (Silent(vec![0; 8]), Silent(vec![0; 8]));
        // Byte-identical and the same length, so anything derived from `size()`
        // would call them one source. The default says nothing instead, and a
        // memo asks `Some(x) == Some(y)`, which no `None` can satisfy.
        assert_eq!(a.identity(), None);
        assert_eq!(b.identity(), None);
    }

    #[test]
    fn refilling_one_buffer_in_place_is_a_different_source() {
        // The address does not move and the length does not change, so an
        // identity built from those two alone would go on answering for the
        // first file. A reader that recycles one buffer across files is an
        // ordinary thing to write, which is why this is not a hypothetical.
        let mut buf = vec![0xAAu8; 4096];
        let before = buf.identity();
        buf.copy_from_slice(&[0xBBu8; 4096]);
        let after = buf.identity();
        assert_ne!(before, after, "refilling a buffer must change its identity");

        // And putting the original contents back gets the original identity:
        // it is the bytes that are being identified, not the event of writing.
        buf.copy_from_slice(&[0xAAu8; 4096]);
        assert_eq!(buf.identity(), before);
    }

    #[test]
    fn two_buffers_that_differ_only_in_the_middle_are_told_apart() {
        // The sample is taken from both ends, so this is the case it is
        // weakest at. Guard the boundary it does cover: a difference inside
        // either sampled end is caught however far in it sits.
        let base = vec![9u8; SAMPLE_BYTES * 2];
        for at in [0, 1, SAMPLE_BYTES - 1, SAMPLE_BYTES * 2 - 1] {
            let mut other = base.clone();
            other[at] = 0;
            assert_ne!(
                sample_of(&base),
                sample_of(&other),
                "a byte changed at {at} must change the sample"
            );
        }
    }

    #[test]
    fn a_short_buffer_still_samples_without_panicking() {
        // Head and tail overlap below twice the sample, and a buffer can be
        // shorter than the sample or empty. None of that may index out of
        // bounds.
        for len in [0usize, 1, SAMPLE_BYTES - 1, SAMPLE_BYTES, SAMPLE_BYTES + 1] {
            let bytes = vec![1u8; len];
            let _ = bytes.identity();
        }
        assert_ne!(sample_of(&[1u8, 2]), sample_of(&[2u8, 1]));
    }

    #[test]
    fn a_named_source_is_identified_by_name_and_size() {
        let a = SourceIdentity::named("s3://bucket/one.nc", 4096);
        assert_eq!(a, SourceIdentity::named("s3://bucket/one.nc", 4096));
        assert_ne!(a, SourceIdentity::named("s3://bucket/two.nc", 4096));
        // Same name, different size: the object changed, so the memo must not
        // carry over.
        assert_ne!(a, SourceIdentity::named("s3://bucket/one.nc", 8192));
        // A name is not a buffer, whatever the numbers.
        assert_ne!(a, SourceIdentity::of_buffer(&[0u8; 4096]));
    }

    #[test]
    fn a_reference_forwards_to_its_source() {
        let data = vec![1u8, 2, 3, 4];
        let by_ref: &Vec<u8> = &data;
        assert_eq!(by_ref.size(), 4);
        assert_eq!(&*by_ref.read(ByteRange::new(1, 2)).unwrap(), &[2, 3]);
        // Identity forwards too, or a reader that borrows its source would be
        // a different source from the one its caller holds.
        assert_eq!(by_ref.identity(), data.identity());
    }
}

#[cfg(test)]
mod cursor_tests {
    use super::*;
    use crate::testing::{Recording, Short};

    fn word<S: ByteSource>(cur: &mut FileCursor<'_, S>) -> u32 {
        let b = cur.take(4).expect("word in range");
        u32::from_le_bytes([b[0], b[1], b[2], b[3]])
    }

    #[test]
    fn a_cursor_cannot_be_placed_past_the_end_of_the_file() {
        let bytes: Vec<u8> = vec![0u8; 64];
        assert!(FileCursor::at(&bytes, 4096).is_err());
        // The end of the file is a legal position — it is where a zero-length
        // structure sits — and only reading from it fails.
        let mut at_end = FileCursor::at(&bytes, 64).expect("end is a position");
        assert!(at_end.take(1).is_err());
    }

    /// Reads that cross the window boundary have to see the same bytes a single
    /// window would, or every structure larger than a window is decoded from
    /// the wrong offsets.
    #[test]
    fn refilling_does_not_move_the_file_position() {
        // Each 4-byte little-endian word holds its own index, so a value read
        // at any offset names where it came from.
        let mut bytes = Vec::new();
        for i in 0..4096u32 {
            bytes.extend_from_slice(&i.to_le_bytes());
        }
        let mut cur = FileCursor::at(&bytes, 0).expect("in range");
        for i in 0..4096u32 {
            assert_eq!(word(&mut cur), i);
        }
        assert!(cur.take(1).is_err(), "the file ends here");

        // Skipping across windows lands in the same place as reading across
        // them.
        let mut cur = FileCursor::at(&bytes, 0).expect("in range");
        cur.skip(4 * 3000).expect("in range");
        assert_eq!(word(&mut cur), 3000);
        assert_eq!(cur.position(), 4 * 3001);
    }

    /// A read wider than the window is served whole rather than clipped to it.
    #[test]
    fn a_read_larger_than_the_window_is_one_read() {
        let bytes: Vec<u8> = (0..u8::MAX).cycle().take(MAX_WINDOW_BYTES * 3).collect();
        let mut cur = FileCursor::at(&bytes, 0).expect("in range");
        let got = cur.take(MAX_WINDOW_BYTES * 2).expect("in range");
        assert_eq!(got.len(), MAX_WINDOW_BYTES * 2);
        assert_eq!(got, &bytes[..MAX_WINDOW_BYTES * 2]);
    }

    /// The window grows, so a long run is a handful of reads rather than one
    /// per field — and a short one does not pay for a run it never makes.
    #[test]
    fn the_window_doubles_rather_than_starting_large() {
        let source = Recording::new(vec![0u8; 1 << 20]);

        // A short structure: one small read, not one large one.
        let mut cur = FileCursor::at(&source, 0).expect("in range");
        for _ in 0..8 {
            cur.take(4).expect("in range");
        }
        let lens: Vec<u64> = source.reads().iter().map(|r| r.len).collect();
        assert_eq!(
            lens,
            [FIRST_WINDOW_BYTES as u64],
            "32 bytes of fields should cost one 64-byte read"
        );

        // A long one: a few doubling reads, not 4096 one-field ones.
        source.clear();
        let mut cur = FileCursor::at(&source, 0).expect("in range");
        for _ in 0..4096 {
            cur.take(4).expect("in range");
        }
        let reads = source.reads();
        assert!(
            reads.len() <= 10,
            "16 KiB of fields took {} reads: {reads:?}",
            reads.len()
        );
        let fetched: u64 = reads.iter().map(|r| r.len).sum();
        assert!(
            fetched < 4 * 4096 * 2,
            "fetched {fetched} bytes for 16384 bytes of fields"
        );
    }

    /// `read_up_to` is for the reads whose length is not known yet, so a short
    /// file shortens the read rather than failing it — but a bad address still
    /// fails.
    #[test]
    fn read_up_to_shortens_at_the_end_of_the_file() {
        let bytes: Vec<u8> = vec![7u8; 10];
        assert_eq!(read_up_to(&bytes, 6, 16).expect("short read").len(), 4);
        assert_eq!(read_up_to(&bytes, 10, 16).expect("empty read").len(), 0);
        assert!(read_up_to(&bytes, 11, 1).is_err());
        assert!(read_at(&bytes, 6, 16).is_err());
    }

    /// The length check `read_exact` exists for: a source that serves short is
    /// an error, not a short slice the caller then indexes past.
    #[test]
    fn a_source_that_serves_short_is_an_error_not_a_short_slice() {
        let source = Short::new(vec![1u8; 32], 0, 1);
        let err = read_exact(&source, ByteRange::new(4, 8)).expect_err("served 7 of 8");
        // The variant, not the prose: a host branches on the shape to decide
        // whether to retry a truncated transfer or report a corrupt file, and a
        // substring match would keep passing if this became `Parse` again.
        assert!(
            matches!(
                err,
                FieldglassError::ShortRead {
                    at: 4,
                    got: 7,
                    wanted: 8
                }
            ),
            "unexpected error: {err}"
        );
        // The cursor holds the same line on its refill. A short window that
        // still covers the read is fine; one that does not cover it is not.
        let mut cur = FileCursor::at(&source, 0).expect("in range");
        assert!(cur.take(4).is_ok(), "31 of 64 bytes still covers four");
        let mut cur = FileCursor::at(&source, 0).expect("in range");
        let err = cur.take(32).expect_err("31 of 32 bytes does not cover 32");
        assert!(
            matches!(
                err,
                FieldglassError::ShortRead {
                    at: 0,
                    got: 31,
                    wanted: 32
                }
            ),
            "the cursor refill must raise the same variant: {err}"
        );
    }

    /// A cursor bounded to one structure never reads past it, however much
    /// file follows, and its clamped peek stops there too.
    #[test]
    fn a_bounded_cursor_stops_at_its_end_not_the_sources() {
        let source = Recording::new((0..=255u8).collect::<Vec<u8>>());
        let mut cur = FileCursor::within(&source, 10, 20).expect("in range");
        assert_eq!(cur.remaining(), 10);
        let peeked = cur.peek_up_to(100).expect("clamped").to_vec();
        assert_eq!(peeked, (10..20u8).collect::<Vec<_>>());
        // Peeking does not consume.
        assert_eq!(cur.position(), 10);
        assert_eq!(cur.take(3).expect("in range"), &[10, 11, 12]);
        assert!(cur.take(8).is_err(), "only seven bytes are left");
        assert!(cur.skip(8).is_err());
        cur.skip(7).expect("to the end exactly");
        assert_eq!(cur.peek_up_to(5).expect("empty at the end"), &[] as &[u8]);
        for r in source.reads().iter() {
            assert!(
                r.start >= 10 && r.end().is_some_and(|e| e <= 20),
                "read {r:?} left the structure"
            );
        }

        assert!(
            FileCursor::within(&source, 0, 257).is_err(),
            "end past the source"
        );
        assert!(
            FileCursor::within(&source, 21, 20).is_err(),
            "start past the end"
        );
    }

    /// The contract `find_forward` is written to: the answer a byte-at-a-time
    /// search gives. Checked against one, from every start, over data with the
    /// pattern planted on and across the first few window boundaries.
    #[test]
    fn a_forward_search_agrees_with_a_byte_at_a_time_one() {
        let mut bytes = vec![0u8; 1000];
        for at in [0usize, 61, 62, 63, 64, 125, 190, 191, 500, 996] {
            bytes[at..at + 4].copy_from_slice(b"GRIB");
        }
        let hit = |w: &[u8]| &w[..4] == b"GRIB";
        for span in [4usize, 8, 16, 100] {
            for from in 0..bytes.len() as u64 + 2 {
                let naive = (from as usize..)
                    .take_while(|p| p + span <= bytes.len())
                    .find(|&p| hit(&bytes[p..p + span]))
                    .map(|p| p as u64);
                let got = find_forward(&bytes, from, span, hit).expect("in memory");
                assert_eq!(got, naive, "span {span}, from {from}");
            }
        }
        assert!(find_forward(&bytes, 0, 0, |_| true).is_err());
    }

    /// Garbage costs windows, not bytes: a megabyte before the match is a
    /// couple of dozen reads, where a naive search over a transport would be a
    /// million.
    #[test]
    fn a_forward_search_over_garbage_reads_in_growing_windows() {
        let mut bytes = vec![0u8; 1 << 20];
        let at = bytes.len() - 10;
        bytes[at..at + 4].copy_from_slice(b"GRIB");
        let source = Recording::new(bytes);
        let got = find_forward(&source, 0, 8, |w| &w[..4] == b"GRIB").expect("in memory");
        assert_eq!(got, Some(at as u64));
        let reads = source.reads();
        // Ten doublings from 64 B to 64 KiB, then sixteen full windows.
        assert!(
            reads.len() <= 30,
            "{} reads for 1 MiB of garbage",
            reads.len()
        );
        assert!(reads.iter().all(|r| r.len <= MAX_WINDOW_BYTES as u64));
    }

    /// The parts of a shard a host fetched: a range inside one given range
    /// reads, one that straddles two or lies outside every one is named as
    /// unfetched, and one past the end is an error rather than a fetch to make
    /// (#1123).
    #[test]
    fn a_partly_fetched_object_answers_only_the_ranges_it_was_given() {
        let mut store = PrefetchedObjects::new();
        store.insert_range("s", 20, 0, b"0123".to_vec()).unwrap();
        store.insert_range("s", 20, 16, b"wxyz".to_vec()).unwrap();
        // A second fetch from one offset keeps the longer.
        store.insert_range("s", 20, 0, b"01".to_vec()).unwrap();

        let read = |start, len| store.get_range("s", ByteRange::new(start, len));
        assert_eq!(read(1, 2).unwrap().as_deref(), Some(&b"12"[..]));
        assert_eq!(read(16, 4).unwrap().as_deref(), Some(&b"wxyz"[..]));
        // Zero bytes inside the object need no fetch.
        assert_eq!(read(9, 0).unwrap().as_deref(), Some(&b""[..]));
        assert!(read(2, 4).is_err(), "straddles the end of a given range");
        assert!(read(8, 2).is_err(), "never given");
        assert!(read(18, 4).is_err(), "past the end");
        assert!(read(u64::MAX, 2).is_err(), "overflows");

        let wanted = [
            ("s", ByteRange::new(1, 2)),
            ("s", ByteRange::new(2, 4)),
            ("s", ByteRange::new(18, 4)),
            ("t", ByteRange::new(0, 1)),
        ];
        assert_eq!(
            store.unfetched_ranges(&wanted),
            [
                ("s".to_string(), ByteRange::new(2, 4)),
                ("t".to_string(), ByteRange::new(0, 1)),
            ]
        );
        // The whole object was never given: named as unfetched, refused by
        // `get` rather than read as absent, and listed as held.
        assert_eq!(store.unfetched(&["s"]), ["s"]);
        assert!(store.get("s").is_err());
        assert_eq!(store.list("").unwrap(), ["s"]);
        assert_eq!(store.object_size("s").unwrap(), Some(20));
        assert_eq!(store.object_size("t").unwrap(), None);
    }

    /// A host whose fetches disagree about an object is told so, rather than
    /// one answer being kept silently.
    #[test]
    fn ranges_that_disagree_about_their_object_are_refused() {
        let mut store = PrefetchedObjects::new();
        assert!(store.insert_range("s", 4, 2, b"abc".to_vec()).is_err());
        assert!(store.insert_range("s", 4, u64::MAX, b"a".to_vec()).is_err());
        store.insert_range("s", 4, 0, b"ab".to_vec()).unwrap();
        assert!(store.insert_range("s", 5, 0, b"ab".to_vec()).is_err());

        store.insert_absent("gone");
        assert!(store.insert_range("gone", 4, 0, b"ab".to_vec()).is_err());

        // A whole object keeps its bytes and answers any range of itself.
        store.insert("whole", b"abcd".to_vec());
        store.insert_range("whole", 4, 1, b"bc".to_vec()).unwrap();
        assert!(store.insert_range("whole", 9, 1, b"bc".to_vec()).is_err());
        assert_eq!(store.get("whole").unwrap().as_deref(), Some(&b"abcd"[..]));
        assert!(store.unfetched(&["whole"]).is_empty());
        assert!(
            store
                .unfetched_ranges(&[("whole", ByteRange::new(0, 4))])
                .is_empty()
        );
        // An absent object has no bytes: `None`, as `get` says.
        assert!(
            store
                .get_range("gone", ByteRange::new(0, 1))
                .unwrap()
                .is_none()
        );
    }

    /// Every refusal names the store key in double quotes, as `{:?}` writes it,
    /// so one key reads one way across the arms (#1648).
    #[test]
    fn prefetched_object_refusals_name_the_key_in_double_quotes() {
        let mut store = PrefetchedObjects::new();
        store.insert_range("s", 20, 0, b"0123".to_vec()).unwrap();
        let says = |err: FieldglassError, want: &str| {
            assert!(err.to_string().contains(want), "{err}");
        };

        let past_stated = store.insert_range("t/1.0", 4, 2, b"abc".to_vec());
        says(
            past_stated.unwrap_err(),
            "of \"t/1.0\" run past its stated size",
        );
        let disagrees = store.insert_range("s", 5, 0, b"ab".to_vec());
        says(disagrees.unwrap_err(), "\"s\" was given as 20 bytes long");
        store.insert_absent("gone");
        let absent = store.insert_range("gone", 4, 0, b"ab".to_vec());
        says(absent.unwrap_err(), "\"gone\" was given as absent");
        let ranges_only = store.get("s");
        says(ranges_only.unwrap_err(), "1 key is not fetched: \"s\"");
        let past_end = store.get_range("s", ByteRange::new(18, 4));
        says(past_end.unwrap_err(), "of \"s\" run past the object's end");
    }

    /// The provided default slices the whole object, so a map or a directory
    /// answers ranges without implementing anything.
    #[test]
    fn a_whole_object_source_answers_ranges_by_slicing() {
        let store = MemoryObjects::from_iter([("k", b"abcdef".to_vec())]);
        assert_eq!(
            store
                .get_range("k", ByteRange::new(2, 3))
                .unwrap()
                .as_deref(),
            Some(&b"cde"[..])
        );
        assert!(store.get_range("k", ByteRange::new(4, 3)).is_err());
        assert!(
            store
                .get_range("absent", ByteRange::new(0, 1))
                .unwrap()
                .is_none()
        );
        assert_eq!(store.object_size("k").unwrap(), Some(6));
        assert!(
            store
                .unfetched_ranges(&[("k", ByteRange::new(0, 99))])
                .is_empty()
        );
    }
}

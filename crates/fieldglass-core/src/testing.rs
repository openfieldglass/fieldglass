//! Byte sources that behave the way a network transfer can, for testing a
//! reader.
//!
//! Every reader that reads through [`bytes`](crate::bytes) needs the same few
//! kinds of source to test against. These wrap any buffer, store or each
//! other, so they can be stacked:
//!
//! - [`Recording`] records every range asked of it, so a test can check what
//!   a reader fetched and in how many batches.
//! - [`Short`], [`CutOff`] and [`Starved`] return fewer bytes than asked, as
//!   a truncated transfer would: from an address on, past an offset, or, for
//!   `Starved`, on every read once a test arms it, so an operation gets
//!   through its header and fails in its data.
//! - [`FailsOne`] fails one read, counted, in one of the four ways a source
//!   fails ([`Failure`]), so a test can fail each read of an operation in
//!   turn.
//! - [`OneRange`] holds only one fetched range, as a host does after fetching
//!   the range an index gave for one message.
//! - [`Declared`] states a size far larger than what it holds, as a remote
//!   object's stated length can.
//! - [`Copying`] owns nothing a caller can borrow, so every read copies.
//!   [`Fetching`] holds nothing until asked and counts what it fetched.
//! - [`Minimal`] is an [`ObjectSource`] with only the two required methods,
//!   so a test can check the provided ones work through it.
//!
//! # The feature
//!
//! This module is behind the `testing` feature, which is meant to be turned on
//! only from a `[dev-dependencies]` entry. Cargo keeps a dev-dependency's
//! features out of any build that doesn't build tests, so nothing a program
//! links carries this code.
//!
//! ```
//! use fieldglass_core::bytes::{ByteRange, ByteSource};
//! use fieldglass_core::testing::Recording;
//!
//! let source = Recording::new(&b"0123456789"[..]);
//! source.prefetch(&[ByteRange::new(0, 4)])?;
//! assert_eq!(&*source.read(ByteRange::new(0, 4))?, b"0123");
//!
//! // What a test can say with this that it couldn't without: the read came
//! // out of the batch, rather than being a request of its own.
//! assert_eq!(source.prefetches(), [[ByteRange::new(0, 4)]]);
//! assert_eq!(source.reads(), [ByteRange::new(0, 4)]);
//! # Ok::<(), fieldglass_core::FieldglassError>(())
//! ```

use crate::error::counted;
use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

use crate::bytes::{ByteRange, ByteSource, ObjectSource, RangeOrigin, SourceIdentity};
use crate::error::FieldglassError;

/// `mutex`, locked. Every log here is pushed to or cleared whole, so a panic
/// on another thread leaves it readable, and a test reads through a poisoned
/// lock rather than failing on it.
fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Wraps any source and records what was asked of it.
///
/// Otherwise transparent: every call forwards, including
/// [`identity`](ByteSource::identity) and any
/// [`list_children`](ObjectSource::list_children) override the wrapped store
/// defines, so a decode through this is the decode without it.
///
/// It records **both** seams, because one wrapper over both is what lets the
/// reader tests and the store tests make the same kind of claim. A wrapped
/// [`ByteSource`] only ever fills the range logs and a wrapped
/// [`ObjectSource`] only the key logs; the other side stays empty.
///
/// What a test gets out of it is the property the seam exists for and the one
/// an implementation silently loses first: that an operation **prefetched in
/// one batch and then read exactly that**, rather than merely that it
/// succeeded.
#[derive(Debug, Default)]
pub struct Recording<S> {
    inner: S,
    ranges: Mutex<Vec<ByteRange>>,
    range_batches: Mutex<Vec<Vec<ByteRange>>>,
    /// How many reads had happened when each range batch arrived, so a read
    /// can be matched against the batches that came before it and no others.
    ranges_before_batch: Mutex<Vec<usize>>,
    keys: Mutex<Vec<String>>,
    key_batches: Mutex<Vec<Vec<String>>>,
    /// How many `get`s had happened when each key batch arrived.
    keys_before_batch: Mutex<Vec<usize>>,
    listings: Mutex<Vec<(String, Vec<String>)>>,
    /// Every [`ObjectSource::get_range`], as its key and range.
    key_ranges: Mutex<Vec<(String, ByteRange)>>,
}

impl<S> Recording<S> {
    /// Record what is asked of `inner`.
    pub fn new(inner: S) -> Self {
        Self {
            inner,
            ranges: Mutex::new(Vec::new()),
            range_batches: Mutex::new(Vec::new()),
            ranges_before_batch: Mutex::new(Vec::new()),
            keys: Mutex::new(Vec::new()),
            key_batches: Mutex::new(Vec::new()),
            keys_before_batch: Mutex::new(Vec::new()),
            listings: Mutex::new(Vec::new()),
            key_ranges: Mutex::new(Vec::new()),
        }
    }

    /// The source underneath.
    pub fn inner(&self) -> &S {
        &self.inner
    }

    /// Every range [`ByteSource::read`] was called with, in order.
    pub fn reads(&self) -> Vec<ByteRange> {
        locked(&self.ranges).clone()
    }

    /// Every [`ByteSource::prefetch`] batch, in order.
    ///
    /// A `Vec` per call rather than one flat list, because "one batch" is
    /// usually the property under test: an operation that prefetched each
    /// range separately would make a remote source issue one request per
    /// section.
    pub fn prefetches(&self) -> Vec<Vec<ByteRange>> {
        locked(&self.range_batches).clone()
    }

    /// The reads that came after the first prefetch batch — a variable's
    /// stored data, as opposed to the traversal that located it.
    pub fn reads_after_batch(&self) -> Vec<ByteRange> {
        let mark = locked(&self.ranges_before_batch).first().copied();
        match mark {
            Some(mark) => locked(&self.ranges)[mark..].to_vec(),
            None => Vec::new(),
        }
    }

    /// For each [`prefetches`](Self::prefetches) batch, how many
    /// [`reads`](Self::reads) came before it.
    ///
    /// A batch only saves the reads after it. An operation that runs several
    /// times over one recording batches several times, and without this a read
    /// could not be told apart from one the *next* batch covered.
    pub fn reads_before_each_batch(&self) -> Vec<usize> {
        locked(&self.ranges_before_batch).clone()
    }

    /// Every key [`ObjectSource::get`] was called with, in order, including
    /// the ones the store did not hold.
    pub fn gets(&self) -> Vec<String> {
        locked(&self.keys).clone()
    }

    /// Every key and range [`ObjectSource::get_range`] was called with, in
    /// order (#1123): the part of an object a read took instead of the whole.
    pub fn range_gets(&self) -> Vec<(String, ByteRange)> {
        locked(&self.key_ranges).clone()
    }

    /// Every [`ObjectSource::prefetch`] batch, in order.
    pub fn key_prefetches(&self) -> Vec<Vec<String>> {
        locked(&self.key_batches).clone()
    }

    /// For each [`key_prefetches`](Self::key_prefetches) batch, how many
    /// [`gets`](Self::gets) came before it: the key-side
    /// [`reads_before_each_batch`](Self::reads_before_each_batch).
    pub fn gets_before_each_batch(&self) -> Vec<usize> {
        locked(&self.keys_before_batch).clone()
    }

    /// Every listing, as the prefix asked for and the keys that came back.
    ///
    /// [`ObjectSource::list`] and [`ObjectSource::list_children`] both land
    /// here: what a test is usually asking is how much of the store a walk
    /// made it enumerate, and that is the same question either way.
    pub fn listings(&self) -> Vec<(String, Vec<String>)> {
        locked(&self.listings).clone()
    }

    /// Every key any listing returned, deduplicated and sorted.
    ///
    /// The one a walker is held to: a walk that lists a chunk key has made a
    /// bucket enumerate an array to find a metadata document.
    pub fn listed_keys(&self) -> Vec<String> {
        let mut keys: Vec<String> = locked(&self.listings)
            .iter()
            .flat_map(|(_, keys)| keys.iter().cloned())
            .collect();
        keys.sort();
        keys.dedup();
        keys
    }

    /// Forget what has been asked of it, keeping the source.
    pub fn clear(&self) {
        locked(&self.ranges).clear();
        locked(&self.range_batches).clear();
        locked(&self.ranges_before_batch).clear();
        locked(&self.keys).clear();
        locked(&self.key_batches).clear();
        locked(&self.keys_before_batch).clear();
        locked(&self.listings).clear();
        locked(&self.key_ranges).clear();
    }
}

impl<S: ByteSource> ByteSource for Recording<S> {
    fn size(&self) -> u64 {
        self.inner.size()
    }

    fn identity(&self) -> Option<SourceIdentity> {
        self.inner.identity()
    }

    fn prefetch(&self, ranges: &[ByteRange]) -> Result<(), FieldglassError> {
        let reads = locked(&self.ranges).len();
        locked(&self.ranges_before_batch).push(reads);
        locked(&self.range_batches).push(ranges.to_vec());
        self.inner.prefetch(ranges)
    }

    fn read(&self, range: ByteRange) -> Result<Cow<'_, [u8]>, FieldglassError> {
        locked(&self.ranges).push(range);
        self.inner.read(range)
    }
}

impl<O: ObjectSource> ObjectSource for Recording<O> {
    fn get(&self, key: &str) -> Result<Option<Cow<'_, [u8]>>, FieldglassError> {
        locked(&self.keys).push(key.to_string());
        self.inner.get(key)
    }

    fn list(&self, prefix: &str) -> Result<Vec<String>, FieldglassError> {
        let keys = self.inner.list(prefix)?;
        locked(&self.listings).push((prefix.to_string(), keys.clone()));
        Ok(keys)
    }

    /// Forwards rather than taking the provided default, so a store that
    /// answers children with a delimiter listing is recorded doing that and
    /// not recorded doing a whole-store `list` this wrapper turned it into.
    fn list_children(&self, prefix: &str) -> Result<Vec<String>, FieldglassError> {
        let keys = self.inner.list_children(prefix)?;
        locked(&self.listings).push((prefix.to_string(), keys.clone()));
        Ok(keys)
    }

    fn prefetch(&self, keys: &[&str]) -> Result<(), FieldglassError> {
        let gets = locked(&self.keys).len();
        locked(&self.keys_before_batch).push(gets);
        locked(&self.key_batches).push(keys.iter().map(|k| (*k).to_string()).collect());
        self.inner.prefetch(keys)
    }

    /// Forwards, or a recorded `PrefetchedObjects` would answer that it was
    /// given everything, and a read over it would fill what nobody fetched.
    fn unfetched(&self, keys: &[&str]) -> Vec<String> {
        self.inner.unfetched(keys)
    }

    fn object_size(&self, key: &str) -> Result<Option<u64>, FieldglassError> {
        self.inner.object_size(key)
    }

    /// Recorded in [`range_gets`](Self::range_gets), not in
    /// [`gets`](Self::gets): what a test asks is which objects were read
    /// whole, and these were not.
    fn get_range(
        &self,
        key: &str,
        range: ByteRange,
    ) -> Result<Option<Cow<'_, [u8]>>, FieldglassError> {
        locked(&self.key_ranges).push((key.to_string(), range));
        self.inner.get_range(key, range)
    }

    fn unfetched_ranges(&self, wanted: &[(&str, ByteRange)]) -> Vec<(String, ByteRange)> {
        self.inner.unfetched_ranges(wanted)
    }

    fn findings(&self) -> Vec<crate::Finding> {
        self.inner.findings()
    }

    fn range_origin(&self, key: &str) -> Option<RangeOrigin> {
        self.inner.range_origin(key)
    }

    fn is_kerchunk_reference(&self) -> bool {
        self.inner.is_kerchunk_reference()
    }
}

/// Serves fewer bytes than it was asked for, from an address onward.
///
/// A buffer cannot do this and a truncated transfer can, which makes it the
/// one way the seam could silently shorten a field: a decoder that trusts the
/// length it asked for would read past what it got, or answer with a field
/// that looks complete and is not.
#[derive(Debug)]
pub struct Short<S> {
    inner: S,
    from: u64,
    shortfall: u64,
}

impl<S> Short<S> {
    /// Reads starting at or after `from` come back `shortfall` bytes short.
    pub fn new(inner: S, from: u64, shortfall: u64) -> Self {
        Self {
            inner,
            from,
            shortfall,
        }
    }
}

impl<S: ByteSource> ByteSource for Short<S> {
    fn size(&self) -> u64 {
        self.inner.size()
    }

    fn identity(&self) -> Option<SourceIdentity> {
        self.inner.identity()
    }

    fn read(&self, range: ByteRange) -> Result<Cow<'_, [u8]>, FieldglassError> {
        let full = self.inner.read(range)?;
        if range.start < self.from || full.is_empty() {
            return Ok(full);
        }
        let keep = full
            .len()
            .saturating_sub(usize::try_from(self.shortfall).unwrap_or(usize::MAX));
        Ok(Cow::Owned(full[..keep].to_vec()))
    }
}

/// A response cut off at an absolute offset: a read running past it comes back
/// short, the way a truncated transfer would, while
/// [`size`](ByteSource::size) still claims the whole source.
#[derive(Debug)]
pub struct CutOff<S> {
    inner: S,
    cut: u64,
}

impl<S> CutOff<S> {
    /// Nothing at or after `cut` is ever served.
    pub fn new(inner: S, cut: u64) -> Self {
        Self { inner, cut }
    }
}

impl<S: ByteSource> ByteSource for CutOff<S> {
    fn size(&self) -> u64 {
        self.inner.size()
    }

    fn identity(&self) -> Option<SourceIdentity> {
        self.inner.identity()
    }

    fn read(&self, range: ByteRange) -> Result<Cow<'_, [u8]>, FieldglassError> {
        let served = range.len.min(self.cut.saturating_sub(range.start));
        self.inner.read(ByteRange::new(range.start, served))
    }
}

/// Serves every read in full until armed, then half of every read: a source
/// whose *later* transfers came back truncated.
///
/// The difference from [`CutOff`] is where the truncation starts. This one
/// lets an operation get through its header and fail in its data, which is the
/// order a real transfer fails in and the one a decoder is least prepared for.
#[derive(Debug)]
pub struct Starved<S> {
    inner: S,
    armed: AtomicBool,
}

impl<S> Starved<S> {
    /// Serving in full, until [`arm`](Self::arm).
    pub fn new(inner: S) -> Self {
        Self {
            inner,
            armed: AtomicBool::new(false),
        }
    }

    /// Serve half of every read from here on.
    pub fn arm(&self) {
        self.armed.store(true, Ordering::Relaxed);
    }
}

impl<S: ByteSource> ByteSource for Starved<S> {
    fn size(&self) -> u64 {
        self.inner.size()
    }

    fn identity(&self) -> Option<SourceIdentity> {
        self.inner.identity()
    }

    fn read(&self, range: ByteRange) -> Result<Cow<'_, [u8]>, FieldglassError> {
        let got = self.inner.read(range)?;
        if self.armed.load(Ordering::Relaxed) {
            return Ok(Cow::Owned(got[..got.len() / 2].to_vec()));
        }
        Ok(got)
    }
}

/// One of the four ways a source fails a read, as [`FailsOne`] fails one.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    /// An I/O error, worded [`Failure::IO_TEXT`].
    Io,
    /// The read comes back with half the bytes, as a cut-off transfer does.
    Short,
    /// A key the source was never given.
    NotFetched,
    /// The caller canceled the work.
    Canceled,
}

impl Failure {
    /// Every failure, to loop over.
    pub const ALL: &'static [Self] = &[Self::Io, Self::Short, Self::NotFetched, Self::Canceled];

    /// The words of the I/O error a [`Failure::Io`] read fails with.
    pub const IO_TEXT: &'static str = "the transport failed";

    /// Whether `err` is this failure as a reader passes it on: the same kind,
    /// past any [`Located`](FieldglassError::Located) wrapper, and for
    /// [`Failure::Io`] the same words. A short read is any
    /// [`ShortRead`](FieldglassError::ShortRead), wherever it was.
    #[must_use]
    pub fn is(self, err: &FieldglassError) -> bool {
        match (self, err.kind()) {
            (Self::Io, FieldglassError::Io(e)) => e.to_string() == Self::IO_TEXT,
            (Self::Short, FieldglassError::ShortRead { .. })
            | (Self::NotFetched, FieldglassError::NotFetched { .. })
            | (Self::Canceled, FieldglassError::Canceled) => true,
            _ => false,
        }
    }
}

/// Serves every read in full but one: read number `fail`, counted from 0,
/// fails as a [`Failure`].
///
/// Where [`Starved`] fails every read from a point on, this fails exactly one,
/// so a test can walk an operation's reads and fail each in turn, and check
/// that a reader hands each failure on as itself rather than reading it as an
/// answer about the file. [`prefetch`](ByteSource::prefetch) is not a read and
/// is not counted.
#[derive(Debug)]
pub struct FailsOne<S> {
    inner: S,
    fail: AtomicUsize,
    how: Failure,
    reads: AtomicUsize,
}

impl<S> FailsOne<S> {
    /// Read number `fail`, counted from 0, fails as `how`.
    pub fn new(inner: S, fail: usize, how: Failure) -> Self {
        Self {
            inner,
            fail: AtomicUsize::new(fail),
            how,
            reads: AtomicUsize::new(0),
        }
    }

    /// How many reads were asked of it so far.
    pub fn reads(&self) -> usize {
        self.reads.load(Ordering::Relaxed)
    }

    /// From here on, the read `after` reads from now fails instead, so a
    /// test can open a reader cleanly and fail a read of what it asks next.
    pub fn arm(&self, after: usize) {
        self.fail
            .store(self.reads().saturating_add(after), Ordering::Relaxed);
    }
}

impl<S: ByteSource> ByteSource for FailsOne<S> {
    fn size(&self) -> u64 {
        self.inner.size()
    }

    fn identity(&self) -> Option<SourceIdentity> {
        self.inner.identity()
    }

    fn prefetch(&self, ranges: &[ByteRange]) -> Result<(), FieldglassError> {
        self.inner.prefetch(ranges)
    }

    fn read(&self, range: ByteRange) -> Result<Cow<'_, [u8]>, FieldglassError> {
        let n = self.reads.fetch_add(1, Ordering::Relaxed);
        let got = self.inner.read(range)?;
        if n != self.fail.load(Ordering::Relaxed) {
            return Ok(got);
        }
        match self.how {
            Failure::Io => Err(std::io::Error::other(Failure::IO_TEXT).into()),
            Failure::Short => Ok(Cow::Owned(got[..got.len() / 2].to_vec())),
            Failure::NotFetched => Err(FieldglassError::not_fetched(vec!["object".into()])),
            Failure::Canceled => Err(FieldglassError::Canceled),
        }
    }
}

/// A source of which only one range was ever fetched — what a host holds after
/// fetching the range a sidecar index gave for one message.
///
/// It knows the whole source's [`size`](ByteSource::size), and refuses any read
/// outside what it holds, so a reader that wandered outside its message says so
/// instead of quietly succeeding against a buffer that happens to hold the rest.
#[derive(Debug)]
pub struct OneRange<S> {
    inner: S,
    held: ByteRange,
}

impl<S> OneRange<S> {
    /// Only `held` was fetched.
    pub fn new(inner: S, held: ByteRange) -> Self {
        Self { inner, held }
    }
}

impl<S: ByteSource> ByteSource for OneRange<S> {
    fn size(&self) -> u64 {
        self.inner.size()
    }

    fn read(&self, range: ByteRange) -> Result<Cow<'_, [u8]>, FieldglassError> {
        let inside = range.start >= self.held.start
            && range
                .end()
                .is_some_and(|end| end <= self.held.start + self.held.len);
        if !inside {
            return Err(FieldglassError::Parse(format!(
                "{range:?} was never fetched; only {:?} was",
                self.held
            )));
        }
        self.inner.read(range)
    }
}

/// A source that declares a size far past what it holds, as a remote
/// object's stated length can (#950, #997).
///
/// Over a buffer, a length a file states is bounded by the bytes in hand; over
/// a transport, only by the length the host declares. This holds a small file
/// and declares it as large as a test likes, so a reader that trusts a length
/// field asks for that length. Past the held bytes it serves zeros, as a
/// cursor's look-ahead window may ask for, but a single read longer than its
/// ceiling (a megabyte unless set) is refused, so a read of what a hostile
/// field claims fails the test rather than allocating it. Wrap it in a
/// [`Recording`] to say how large a read the reader actually asked for.
#[derive(Debug)]
pub struct Declared<S> {
    inner: S,
    size: u64,
    ceiling: u64,
}

impl<S> Declared<S> {
    /// `inner`, declared to be `size` bytes long.
    pub fn new(inner: S, size: u64) -> Self {
        Self {
            inner,
            size,
            ceiling: 1 << 20,
        }
    }

    /// Refuse any one read longer than `ceiling` bytes.
    pub fn with_ceiling(mut self, ceiling: u64) -> Self {
        self.ceiling = ceiling;
        self
    }
}

impl<S: ByteSource> ByteSource for Declared<S> {
    fn size(&self) -> u64 {
        self.size
    }

    fn read(&self, range: ByteRange) -> Result<Cow<'_, [u8]>, FieldglassError> {
        if range.len > self.ceiling {
            return Err(FieldglassError::Parse(format!(
                "read of {} at {}, past the {} one read may ask for",
                counted(range.len, "byte"),
                range.start,
                self.ceiling
            )));
        }
        if range.end().is_none_or(|end| end > self.size) {
            return Err(FieldglassError::Parse(format!(
                "{range:?} runs past the declared {}",
                counted(self.size, "byte")
            )));
        }
        let held = self.inner.size();
        let mut out = vec![0u8; range.len as usize];
        if range.start < held {
            let len = range.len.min(held - range.start);
            let got = self.inner.read(ByteRange::new(range.start, len))?;
            out[..got.len()].copy_from_slice(&got);
        }
        Ok(Cow::Owned(out))
    }
}

/// A source that owns nothing the caller can borrow: every read copies.
///
/// This is what a transport that fetched into a `RefCell` is forced to be — a
/// reference cannot be handed out of a borrow guard — so decoding through it
/// proves a reader never depends on [`Cow::Borrowed`]. It names an identity
/// rather than hashing bytes it does not hold, which is also the only kind a
/// transport can offer.
#[derive(Debug)]
pub struct Copying<S> {
    inner: S,
    name: String,
}

impl<S> Copying<S> {
    /// Copy out of `inner`, under `name` as the identity a transport would give.
    pub fn new(inner: S, name: impl Into<String>) -> Self {
        Self {
            inner,
            name: name.into(),
        }
    }
}

impl<S: ByteSource> ByteSource for Copying<S> {
    fn size(&self) -> u64 {
        self.inner.size()
    }

    fn identity(&self) -> Option<SourceIdentity> {
        Some(SourceIdentity::named(self.name.clone(), self.inner.size()))
    }

    fn read(&self, range: ByteRange) -> Result<Cow<'_, [u8]>, FieldglassError> {
        Ok(Cow::Owned(self.inner.read(range)?.into_owned()))
    }
}

/// A cache-backed source that owns nothing until asked, and counts what it
/// fetched.
///
/// The closest thing to an answer for "will the shape survive its first remote
/// implementation" that can be written before there is one: it resolves during
/// [`prefetch`](ByteSource::prefetch), serves reads out of the cache, and still
/// works for a range that was never prefetched, since the batch is advisory.
#[derive(Debug)]
pub struct Fetching<S> {
    inner: S,
    cache: Mutex<HashMap<(u64, u64), Vec<u8>>>,
    fetches: AtomicUsize,
}

impl<S> Fetching<S> {
    /// Holding nothing yet.
    pub fn new(inner: S) -> Self {
        Self {
            inner,
            cache: Mutex::new(HashMap::new()),
            fetches: AtomicUsize::new(0),
        }
    }

    /// How many "requests" it made: one per batch, plus one per read that
    /// missed the cache.
    pub fn fetches(&self) -> usize {
        self.fetches.load(Ordering::Relaxed)
    }
}

impl<S: ByteSource> ByteSource for Fetching<S> {
    fn size(&self) -> u64 {
        self.inner.size()
    }

    fn prefetch(&self, ranges: &[ByteRange]) -> Result<(), FieldglassError> {
        // One "request" per batch, which is the whole point of the batch.
        self.fetches.fetch_add(1, Ordering::Relaxed);
        let mut cache = locked(&self.cache);
        for range in ranges {
            let bytes = self.inner.read(*range)?.into_owned();
            cache.insert((range.start, range.len), bytes);
        }
        Ok(())
    }

    fn read(&self, range: ByteRange) -> Result<Cow<'_, [u8]>, FieldglassError> {
        if let Some(hit) = locked(&self.cache).get(&(range.start, range.len)).cloned() {
            return Ok(Cow::Owned(hit));
        }
        // `read` must work whether or not a range was prefetched — skipping the
        // batch costs latency, not correctness. A remote source would issue a
        // single-range request here.
        self.fetches.fetch_add(1, Ordering::Relaxed);
        Ok(Cow::Owned(self.inner.read(range)?.into_owned()))
    }
}

/// An [`ObjectSource`] that implements the two required methods and nothing
/// else, so a test can check that the provided ones reach through it.
///
/// [`MemoryObjects`](crate::bytes::MemoryObjects) would not do: it is the
/// implementation the provided methods are usually measured against, and an
/// override it grew later would quietly stop them being measured at all.
#[derive(Debug, Default)]
pub struct Minimal {
    objects: BTreeMap<String, Vec<u8>>,
}

impl<K: Into<String>> FromIterator<(K, Vec<u8>)> for Minimal {
    fn from_iter<I: IntoIterator<Item = (K, Vec<u8>)>>(iter: I) -> Self {
        Self {
            objects: iter.into_iter().map(|(k, v)| (k.into(), v)).collect(),
        }
    }
}

impl ObjectSource for Minimal {
    fn get(&self, key: &str) -> Result<Option<Cow<'_, [u8]>>, FieldglassError> {
        Ok(self.objects.get(key).map(|bytes| Cow::Borrowed(&bytes[..])))
    }

    fn list(&self, prefix: &str) -> Result<Vec<String>, FieldglassError> {
        Ok(self
            .objects
            .keys()
            .filter(|key| key.starts_with(prefix))
            .cloned()
            .collect())
    }
}

#[cfg(test)]
mod tests {
    // `ALL` is a slice, as `CombineOp::ALL` is (#2082): a count in its type
    // would make a new variant a breaking change.
    const _: () = {
        trait Slice {}
        impl<E> Slice for &'static [E] {}
        const fn pin<S: Slice + Copy>(_: S) {}
        pin(Failure::ALL);
    };

    use super::*;
    use crate::bytes::MemoryObjects;

    /// `ALL` is written by hand, and tests loop over it to fail every read
    /// each way. The variants are listed once here: the `match` stops
    /// compiling when a variant is missing from the list, and the comparison
    /// fails when one is missing from `ALL`.
    #[test]
    fn all_lists_every_failure() {
        macro_rules! every_failure {
            ($($variant:ident),+) => {{
                let _ = |how: Failure| match how {
                    $(Failure::$variant => ()),+
                };
                [$(Failure::$variant),+]
            }};
        }
        assert_eq!(
            Failure::ALL,
            every_failure!(Io, Short, NotFetched, Canceled)
        );
    }

    /// A source whose every key is a range of one object, as a kerchunk
    /// reference's are.
    #[derive(Debug)]
    struct Referenced;

    impl ObjectSource for Referenced {
        fn get(&self, _: &str) -> Result<Option<Cow<'_, [u8]>>, FieldglassError> {
            Ok(None)
        }

        fn list(&self, _: &str) -> Result<Vec<String>, FieldglassError> {
            Ok(Vec::new())
        }

        fn range_origin(&self, key: &str) -> Option<RangeOrigin> {
            Some(RangeOrigin::new(format!("file of {key}"), 1000, Some(24)))
        }

        fn is_kerchunk_reference(&self) -> bool {
            true
        }
    }

    /// Where a key's bytes come from reaches through a borrow and through
    /// `Recording` (#2375), and a source of whole objects says none.
    #[test]
    fn range_origin_is_forwarded() {
        // Through a generic, so the borrow's own impl is the one called.
        fn origin<O: ObjectSource>(source: O) -> Option<RangeOrigin> {
            source.range_origin("a/0")
        }
        let said = Some(RangeOrigin::new("file of a/0", 1000, Some(24)));
        assert_eq!(origin(&Referenced), said);
        assert_eq!(Recording::new(Referenced).range_origin("a/0"), said);
        assert_eq!(Minimal::default().range_origin("a/0"), None);
    }

    /// Whether the objects are a kerchunk reference's reaches through a
    /// borrow and through `Recording` (#2694), and a source of its own
    /// objects is not one.
    #[test]
    fn is_kerchunk_reference_is_forwarded() {
        fn reference<O: ObjectSource>(source: O) -> bool {
            source.is_kerchunk_reference()
        }
        assert!(reference(&Referenced));
        assert!(reference(Recording::new(Referenced)));
        assert!(!reference(Minimal::default()));
    }

    /// Each batch is marked with the reads before it, so a read the second
    /// batch covers is not mistaken for one the first batch saved.
    #[test]
    fn a_one_byte_read_past_the_ceiling_is_named_in_the_singular() {
        let source = Declared::new(vec![0u8], 1).with_ceiling(0);
        let error = source.read(ByteRange::new(0, 1)).unwrap_err();
        assert_eq!(
            error.to_string(),
            "parse error: read of 1 byte at 0, past the 0 one read may ask for"
        );
    }

    #[test]
    fn each_batch_marks_the_reads_before_it() {
        let source = Recording::new(vec![0u8; 200]);
        for start in [0, 100] {
            source.read(ByteRange::new(start, 10)).unwrap();
            source.prefetch(&[ByteRange::new(start, 100)]).unwrap();
            source.read(ByteRange::new(start + 20, 10)).unwrap();
        }
        assert_eq!(source.reads_before_each_batch(), [1, 3]);
        assert_eq!(source.reads_after_batch().len(), 3);
        source.clear();
        assert!(source.reads_before_each_batch().is_empty());
        assert!(source.reads_after_batch().is_empty());
    }

    /// Declared serves what it holds, zeros past it up to the size it
    /// declares, and refuses a read past its ceiling or its declared end.
    #[test]
    fn declared_serves_its_bytes_then_zeros_and_refuses_a_long_read() {
        let source = Declared::new(&b"abc"[..], 1 << 40).with_ceiling(8);
        assert_eq!(source.size(), 1 << 40);
        assert_eq!(&*source.read(ByteRange::new(1, 4)).unwrap(), b"bc\0\0");
        assert_eq!(&*source.read(ByteRange::new(100, 2)).unwrap(), b"\0\0");
        assert!(
            source.read(ByteRange::new(0, 9)).is_err(),
            "past the ceiling"
        );
        assert!(
            source.read(ByteRange::new((1 << 40) - 1, 2)).is_err(),
            "past the declared end"
        );
    }

    #[test]
    fn each_key_batch_marks_the_gets_before_it() {
        let source = Recording::new(MemoryObjects::from_iter([("a", vec![1])]));
        source.get("a").unwrap();
        source.prefetch(&["a"]).unwrap();
        source.get("a").unwrap();
        source.prefetch(&["a"]).unwrap();
        assert_eq!(source.gets_before_each_batch(), [1, 2]);
        source.clear();
        assert!(source.gets_before_each_batch().is_empty());
    }
}

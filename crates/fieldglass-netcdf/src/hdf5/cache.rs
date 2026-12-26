//! Per-file traversal memo for the HDF5 backing (issue #414).
//!
//! The deep walk is re-derived from scratch on every call today: decoding one
//! variable re-walks the whole group tree to find its object header, walks that
//! header for the dataspace/datatype/layout, then walks it *again* for the
//! `_FillValue` attributes; resolving metadata walks every dataset twice more.
//! For a file with `D` datasets that is `O(D)` object-header parses per decode,
//! all of them recomputing bytes that have not changed.
//!
//! In memory that is only wasted CPU. Over a byte-range transport (the Phase B
//! remote seam) each parse is a chain of dependent reads, so it is the whole
//! cost — which is why the memo lives here rather than being left to the OS
//! page cache.
//!
//! The memo hangs off [`Hdf5Probe`](super::Hdf5Probe), the per-file handle the
//! traversal functions already thread everywhere, so nothing about their
//! signatures changes. It is keyed by **file offset**, which makes it valid only
//! for the byte slice the probe was built from — the pre-existing contract for a
//! probe, now load-bearing (see [`Hdf5Cache::header`]).
//!
//! Which slice that is comes from [`ByteSource::identity`] (#681). It used to be
//! the slice's *length*, which is not an identity: two files of equal size
//! passed the guard, and the second was served the first's root address, child
//! list, object headers and chunk records — a wrong answer rather than an error.
//!
//! Everything here is a pure memo: a cache hit and a cache miss must produce the
//! same value, so a full miss (a budget-refused entry, or one the identity guard
//! declines to serve) is only ever slower, never wrong.
//!
//! Failures are deliberately not remembered. A malformed header reached from D
//! places is re-parsed and re-fails D times, which is what the code did before
//! and keeps the walk bounded the same way (`MAX_CHUNKS`, `MAX_BTREE_NODES`)
//! rather than pinning an error to an address forever.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use super::BtreeK;
use super::group::Children;
use super::object_header::{self, HeaderChunks, ObjectHeader};
use super::values::ChunkRecord;
use fieldglass_core::FieldglassError;
use fieldglass_core::bytes::{ByteSource, SourceIdentity};

/// Ceiling on the message bytes retained by the object-header memo, across all
/// headers of one file.
///
/// Object headers are a small fraction of a file, but "small fraction" is not
/// "bounded": a file can be mostly header (many datasets, or large inline
/// attributes), and the reader already holds the whole file in memory — the
/// peak-memory problem #411 is about. Past the budget we stop *inserting* and
/// keep serving what is already cached; the traversal still returns the right
/// answer, just without the memo. 64 MiB is far above any real NetCDF-4 header
/// set and far below a level that would matter next to the file itself.
const HEADER_BYTE_BUDGET: usize = 64 << 20;

/// Ceiling on the decompressed chunk bytes [`Hdf5Cache::expanded_chunk`] keeps
/// across one file (#939).
///
/// A region read inflates every chunk it overlaps. A chunk usually spans more
/// than one plane — netCDF-C's default chunking of a `(time, lat, lon)`
/// variable puts 24 time steps in each — so a time scrub that read each plane
/// on its own would inflate the same chunks once per frame. Holding the last
/// few lets the next frame reuse them. 64 MiB holds the chunks one plane of a
/// 0.25° global grid covers at netCDF-C's default chunking, and those of a
/// 0.5° grid cut into 64 small chunks a plane; libhdf5's own cache is 1 MiB
/// per dataset and netCDF-C raises it to tens. It is a memo of a pure
/// function bounded by size, not by use, which is the kind ADR-0011 lets a
/// library keep; the slices drawn from the chunks are the host's to retain.
pub(crate) const CHUNK_BYTE_BUDGET: usize = 64 << 20;

/// The smallest decompressed chunk the memo keeps.
///
/// Holding a chunk costs a map slot, an `Arc` and a `Vec` besides its bytes,
/// and its memo is only worth that when inflating it again would cost more. A
/// chunk under 16 KiB inflates in tens of microseconds, about what the
/// bookkeeping of a large map costs per lookup, and admitting such chunks is
/// what let 64 MiB hold a million entries (#939 review: 1 Mi chunks of 64
/// bytes). Real scrub chunking is far above it: netCDF-C's default chunk of a
/// 0.5° hourly field is 6 MB, and the perf corpus's smallest spanning chunk is
/// 256 KiB.
pub(crate) const MIN_KEPT_CHUNK_BYTES: usize = 16 << 10;

/// What each kept chunk is charged on top of its bytes: its map slot, its
/// place in the use order, the `Arc` and the `Vec` header.
const ENTRY_OVERHEAD_BYTES: usize = 128;

/// The most chunks the memo keeps, whatever their size: the budget over the
/// smallest chunk it keeps, so 4,096.
pub(crate) const MAX_KEPT_CHUNKS: usize = CHUNK_BYTE_BUDGET / MIN_KEPT_CHUNK_BYTES;

/// What names one decompressed chunk: the dataset whose filters reversed it
/// (by object-header address), and the stored chunk (address, stored size,
/// and the filter mask over the pipeline's own filters, as the read compares
/// storage).
pub(crate) type ExpandedKey = (u64, u64, u32, u32);

/// The decompressed-chunk memo: chunks by key, each with the tick it was last
/// used at, the keys in the order they were last used, and the bytes charged
/// against [`CHUNK_BYTE_BUDGET`].
///
/// The use order is a `BTreeMap` from tick to key, so the least recently used
/// is its first entry: a lookup, a keep and each eviction are `O(log n)`, not
/// a scan of every entry (#939 review).
#[derive(Debug, Default)]
pub(crate) struct ExpandedStore {
    by_key: HashMap<ExpandedKey, (Arc<Vec<u8>>, u64)>,
    by_use: std::collections::BTreeMap<u64, ExpandedKey>,
    bytes: usize,
    tick: u64,
    /// Entries dropped to make room. Instrumentation for tests.
    evicted: u64,
}

impl ExpandedStore {
    /// What one kept chunk is charged.
    fn charge(chunk: &[u8]) -> usize {
        chunk.len() + ENTRY_OVERHEAD_BYTES
    }

    /// The chunk `key` names, if kept, marked as the most recently used.
    pub(crate) fn get(&mut self, key: &ExpandedKey) -> Option<Arc<Vec<u8>>> {
        self.tick += 1;
        let tick = self.tick;
        let entry = self.by_key.get_mut(key)?;
        self.by_use.remove(&entry.1);
        self.by_use.insert(tick, *key);
        entry.1 = tick;
        Some(Arc::clone(&entry.0))
    }

    /// Keep `chunk` as the most recently used, dropping the least recently
    /// used past [`CHUNK_BYTE_BUDGET`] or [`MAX_KEPT_CHUNKS`]. A chunk under
    /// [`MIN_KEPT_CHUNK_BYTES`] or over the whole budget is not kept.
    pub(crate) fn keep(&mut self, key: ExpandedKey, chunk: &Arc<Vec<u8>>) {
        if chunk.len() < MIN_KEPT_CHUNK_BYTES || Self::charge(chunk) > CHUNK_BYTE_BUDGET {
            return;
        }
        self.tick += 1;
        let tick = self.tick;
        if let Some((old, used)) = self.by_key.insert(key, (Arc::clone(chunk), tick)) {
            self.bytes -= Self::charge(&old);
            self.by_use.remove(&used);
        }
        self.by_use.insert(tick, key);
        self.bytes += Self::charge(chunk);
        while self.bytes > CHUNK_BYTE_BUDGET || self.by_key.len() > MAX_KEPT_CHUNKS {
            let Some((_, oldest)) = self.by_use.pop_first() else {
                break;
            };
            if let Some((gone, _)) = self.by_key.remove(&oldest) {
                self.bytes -= Self::charge(&gone);
                self.evicted += 1;
            }
        }
    }
}

/// Chunk-index address paired with the dataset's rank — see
/// [`Hdf5Cache::chunks`] for why the rank is part of the key.
type ChunkIndexKey = (u64, usize);

/// A parsed object header with the file ranges it was read from, which a
/// whole-file listing claims (#921).
pub(crate) type WalkedHeader = (Arc<ObjectHeader>, Arc<HeaderChunks>);

/// The object-header memo and the bytes it is holding, behind one lock so the
/// two cannot disagree — two threads that miss on the same offset would
/// otherwise each add its size to a separately-locked total.
#[derive(Debug, Default)]
struct HeaderStore {
    by_offset: HashMap<u64, WalkedHeader>,
    /// Retained message bytes, against [`HEADER_BYTE_BUDGET`].
    bytes: usize,
}

/// The memo itself. Every field is independently locked: the maps are filled on
/// different call paths and never taken together.
///
/// `Mutex` rather than `RefCell` for the same reason as the napi handles — the
/// reader has to stay `Send` for `#[napi]`, and at zero contention a lock is one
/// uncontended atomic.
#[derive(Debug, Default)]
pub(crate) struct Hdf5Cache {
    /// Root-group object-header address, from the superblock.
    root: Mutex<Option<u64>>,
    /// The B-tree "K" values, from the superblock or its extension.
    btree_k: Mutex<Option<BtreeK>>,
    /// Whole-file depth-first child list — the order that defines every
    /// dataset's decode index.
    children: Mutex<Option<Arc<Children>>>,
    /// Parsed object headers by file offset, with their retained size.
    headers: Mutex<HeaderStore>,
    /// Which bytes this memo was populated against, empty before the first
    /// use. See [`Hdf5Cache::usable`].
    bound: OnceLock<SourceIdentity>,
    /// Chunk records by `(chunk-index address, dataset rank)`. Rank is part of
    /// the key because a record's `offset` vector is rank-length: a malformed
    /// file that pointed two datasets of different rank at one index address
    /// would otherwise be served offsets of the wrong length.
    chunks: Mutex<HashMap<ChunkIndexKey, Arc<Vec<ChunkRecord>>>>,
    /// Decompressed chunks, least recently used dropped first past
    /// [`CHUNK_BYTE_BUDGET`]. Boxed so the probe, which a reader's backing
    /// enum holds inline, does not grow by a map for it.
    expanded: Box<Mutex<ExpandedStore>>,
    /// Structure walks actually performed, as opposed to served from the memo:
    /// object-header parses plus chunk-index collections. Instrumentation only —
    /// see [`Hdf5Probe::traversals`](super::Hdf5Probe::traversals).
    traversals: AtomicU64,
}

impl Hdf5Cache {
    /// Whether the memo may answer for `source`.
    ///
    /// Every entry here is keyed by *file offset*, which only means anything
    /// relative to the slice it was read from. A probe was always tied to its
    /// own file — it carries that file's superblock offset sizes — but before
    /// the memo, pairing one with another file's bytes merely parsed the wrong
    /// layout and usually failed. Unguarded, a memo would instead hand back the
    /// *first* file's structure for the second, which is a worse failure: a
    /// wrong answer instead of an error. This is that guard.
    ///
    /// The first lookup binds the memo to its source's
    /// [identity](ByteSource::identity); a later lookup against any other is
    /// served without the memo — correct, just uncached. Identity is what makes
    /// that a real discriminator: length alone let two files of exactly equal
    /// size alias (#681), which is the one mistake a reader holding several
    /// files would actually make.
    ///
    /// A source that will not identify itself is never served from the memo,
    /// because there is no answer that is safe: two anonymous sources may be
    /// the same bytes or may not, and guessing wrong is the wrong answer again.
    fn usable<S: ByteSource + ?Sized>(&self, source: &S) -> bool {
        self.usable_as(source.identity())
    }

    /// [`Self::usable`] for a source whose identity was already asked for.
    fn usable_as(&self, identity: Option<SourceIdentity>) -> bool {
        let Some(identity) = identity else {
            return false;
        };
        // `get_or_init` is the bind: the first caller stores its identity, and
        // one that lost the race reads the winner's and compares against it.
        *self.bound.get_or_init(|| identity.clone()) == identity
    }

    /// The value in `slot`, read from the superblock once, with `check` run
    /// first unless the memo serves it (#2552).
    ///
    /// `check` is the test that `source` is the file the probe addresses
    /// ([`superblock_at_base`](super::superblock_at_base)). It runs before
    /// anything binds the memo, so a raw userblock file passed by mistake
    /// fails without binding the memo to the wrong source for the life of
    /// the probe. A hit needs no check: the slot is filled only after a
    /// check passed on a source of the identity the memo is bound to, and a
    /// lookup that does not bind serves it only to a source of that identity.
    fn checked_superblock_field<T: Copy, S, C, F>(
        &self,
        slot: &Mutex<Option<T>>,
        source: &S,
        check: C,
        build: F,
    ) -> Result<T, FieldglassError>
    where
        S: ByteSource + ?Sized,
        C: FnOnce() -> Result<(), FieldglassError>,
        F: FnOnce() -> Result<T, FieldglassError>,
    {
        let lock = || slot.lock().expect("hdf5 superblock field cache poisoned");
        let identity = source.identity();
        // Looked up without binding: only a source of the bound identity.
        let bound = self.bound.get();
        if bound.is_some_and(|bound| Some(bound) == identity.as_ref())
            && let Some(hit) = *lock()
        {
            return Ok(hit);
        }
        check()?;
        if !self.usable_as(identity) {
            return build();
        }
        if let Some(hit) = *lock() {
            return Ok(hit);
        }
        let built = build()?;
        *lock() = Some(built);
        Ok(built)
    }

    /// The object header at `offset`, parsing it only on the first request.
    ///
    /// `source` must be the file the probe was built from. That was already the
    /// contract — a probe carries another file's offset sizes otherwise — but a
    /// memo makes a mismatch return *stale* data rather than a parse error, so
    /// it is worth stating.
    ///
    /// Returned with the file ranges the header was read from.
    pub(crate) fn header<S: ByteSource + ?Sized>(
        &self,
        source: &S,
        offset: u64,
        offset_size: u8,
        length_size: u8,
    ) -> Result<WalkedHeader, FieldglassError> {
        self.header_checked(source, offset, (offset_size, length_size), &mut |_, _| {
            Ok(())
        })
    }

    /// [`Self::header`], asking `before_read` about each chunk before a walk
    /// reads it ([`object_header::walk_chunks_checked`]). A header served
    /// from the memo is not walked, so is not asked about.
    pub(crate) fn header_checked<S: ByteSource + ?Sized>(
        &self,
        source: &S,
        offset: u64,
        (offset_size, length_size): (u8, u8),
        before_read: &mut object_header::BeforeRead<'_>,
    ) -> Result<WalkedHeader, FieldglassError> {
        let mut walk = || -> Result<WalkedHeader, FieldglassError> {
            let (header, chunks) = object_header::walk_chunks_checked(
                source,
                offset,
                offset_size,
                length_size,
                before_read,
            )?;
            Ok((Arc::new(header), Arc::new(chunks)))
        };
        if !self.usable(source) {
            self.traversals.fetch_add(1, Ordering::Relaxed);
            return walk();
        }
        if let Some((header, chunks)) = self
            .headers
            .lock()
            .expect("hdf5 header cache poisoned")
            .by_offset
            .get(&offset)
        {
            return Ok((Arc::clone(header), Arc::clone(chunks)));
        }

        // Parsed outside the lock: a malformed header can walk a long
        // continuation chain, and holding the map meanwhile would serialize
        // unrelated lookups for no gain. Two threads can therefore race to the
        // same offset; the loser adopts the winner's copy below, so callers
        // still share one header rather than two.
        self.traversals.fetch_add(1, Ordering::Relaxed);
        let (header, chunks) = walk()?;
        let retained: usize = header.messages.iter().map(|m| m.body.len()).sum::<usize>()
            + chunks.len() * std::mem::size_of::<(u64, u64)>();

        let mut store = self.headers.lock().expect("hdf5 header cache poisoned");
        if let Some((header, chunks)) = store.by_offset.get(&offset) {
            return Ok((Arc::clone(header), Arc::clone(chunks)));
        }
        if store.bytes + retained <= HEADER_BYTE_BUDGET {
            store.bytes += retained;
            store
                .by_offset
                .insert(offset, (Arc::clone(&header), Arc::clone(&chunks)));
        }
        Ok((header, chunks))
    }

    /// The whole-file depth-first child list, walked only once.
    pub(crate) fn children<S: ByteSource + ?Sized, F>(
        &self,
        source: &S,
        build: F,
    ) -> Result<Arc<Children>, FieldglassError>
    where
        F: FnOnce() -> Result<Children, FieldglassError>,
    {
        if !self.usable(source) {
            return Ok(Arc::new(build()?));
        }
        if let Some(hit) = self
            .children
            .lock()
            .expect("hdf5 child cache poisoned")
            .as_ref()
        {
            return Ok(Arc::clone(hit));
        }
        let built = Arc::new(build()?);
        *self.children.lock().expect("hdf5 child cache poisoned") = Some(Arc::clone(&built));
        Ok(built)
    }

    /// The root-group object-header address, read from the superblock once,
    /// with `check` run first unless the memo serves it.
    pub(crate) fn root<S, C, F>(
        &self,
        source: &S,
        check: C,
        build: F,
    ) -> Result<u64, FieldglassError>
    where
        S: ByteSource + ?Sized,
        C: FnOnce() -> Result<(), FieldglassError>,
        F: FnOnce() -> Result<u64, FieldglassError>,
    {
        self.checked_superblock_field(&self.root, source, check, build)
    }

    /// The B-tree "K" values, read from the superblock once, with `check`
    /// run first unless the memo serves them.
    pub(crate) fn btree_k<S, C, F>(
        &self,
        source: &S,
        check: C,
        build: F,
    ) -> Result<BtreeK, FieldglassError>
    where
        S: ByteSource + ?Sized,
        C: FnOnce() -> Result<(), FieldglassError>,
        F: FnOnce() -> Result<BtreeK, FieldglassError>,
    {
        self.checked_superblock_field(&self.btree_k, source, check, build)
    }

    /// The chunk records behind one dataset's chunk index, collected once.
    pub(crate) fn chunk_records<S: ByteSource + ?Sized, F>(
        &self,
        source: &S,
        index_address: u64,
        rank: usize,
        build: F,
    ) -> Result<Arc<Vec<ChunkRecord>>, FieldglassError>
    where
        F: FnOnce() -> Result<Vec<ChunkRecord>, FieldglassError>,
    {
        if !self.usable(source) {
            self.traversals.fetch_add(1, Ordering::Relaxed);
            return Ok(Arc::new(build()?));
        }
        let key = (index_address, rank);
        if let Some(hit) = self
            .chunks
            .lock()
            .expect("hdf5 chunk cache poisoned")
            .get(&key)
        {
            return Ok(Arc::clone(hit));
        }
        self.traversals.fetch_add(1, Ordering::Relaxed);
        let built = Arc::new(build()?);
        self.chunks
            .lock()
            .expect("hdf5 chunk cache poisoned")
            .insert(key, Arc::clone(&built));
        Ok(built)
    }

    /// A decompressed chunk already held, marked as the most recently used.
    ///
    /// `None` when the memo may not answer for `source`, as for every other
    /// entry here.
    pub(crate) fn expanded_chunk<S: ByteSource + ?Sized>(
        &self,
        source: &S,
        key: ExpandedKey,
    ) -> Option<Arc<Vec<u8>>> {
        if !self.usable(source) {
            return None;
        }
        self.expanded
            .lock()
            .expect("hdf5 expanded-chunk cache poisoned")
            .get(&key)
    }

    /// Keep a decompressed chunk; see [`ExpandedStore::keep`] for what is kept
    /// and what is dropped.
    pub(crate) fn keep_expanded_chunk<S: ByteSource + ?Sized>(
        &self,
        source: &S,
        key: ExpandedKey,
        chunk: &Arc<Vec<u8>>,
    ) {
        if !self.usable(source) {
            return;
        }
        self.expanded
            .lock()
            .expect("hdf5 expanded-chunk cache poisoned")
            .keep(key, chunk);
    }

    #[cfg(test)]
    /// Structure walks performed rather than served from the memo.
    pub(crate) fn traversals(&self) -> u64 {
        self.traversals.load(Ordering::Relaxed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chunk(bytes: usize) -> Arc<Vec<u8>> {
        Arc::new(vec![7u8; bytes])
    }

    fn key(i: u64) -> ExpandedKey {
        (1, i, 0, 0)
    }

    /// Chunks too small to be worth holding are not held, however many there
    /// are: the #939 review's file of 1 Mi 64-byte chunks filled the memo with
    /// a million entries and made every later keep scan them.
    #[test]
    fn small_chunks_are_not_kept() {
        let mut store = ExpandedStore::default();
        for i in 0..100_000 {
            store.keep(key(i), &chunk(64));
        }
        assert!(store.by_key.is_empty());
        assert_eq!(store.bytes, 0);
        assert!(store.get(&key(5)).is_none());
    }

    /// Past the budget the least recently used goes, one entry per entry
    /// kept, and a hit moves its chunk to the back of the order. The work is
    /// counted rather than timed: each keep evicts at most what it displaces.
    #[test]
    fn the_least_recently_used_go_first_one_per_keep() {
        let mut store = ExpandedStore::default();
        let size = MIN_KEPT_CHUNK_BYTES;
        let fits = CHUNK_BYTE_BUDGET / (size + ENTRY_OVERHEAD_BYTES);
        assert!(fits < MAX_KEPT_CHUNKS);
        for i in 0..fits as u64 {
            store.keep(key(i), &chunk(size));
        }
        assert_eq!(store.by_key.len(), fits);
        assert_eq!(store.evicted, 0);

        // Touch the oldest, then keep one more: the second oldest goes.
        assert!(store.get(&key(0)).is_some());
        store.keep(key(fits as u64), &chunk(size));
        assert_eq!(store.evicted, 1);
        assert!(store.get(&key(0)).is_some(), "a hit is the most recent");
        assert!(store.get(&key(1)).is_none(), "the least recent went");

        // Many more: one eviction per keep, never a rescan, and the books
        // agree with what is held.
        let extra = 10 * fits as u64;
        for i in 0..extra {
            store.keep(key(1_000_000 + i), &chunk(size));
        }
        assert_eq!(store.evicted, 1 + extra);
        assert_eq!(store.by_key.len(), fits);
        assert_eq!(store.by_use.len(), fits);
        assert_eq!(store.bytes, fits * (size + ENTRY_OVERHEAD_BYTES));
        assert!(store.bytes <= CHUNK_BYTE_BUDGET);
    }

    /// Re-keeping a chunk replaces it rather than counting it twice.
    #[test]
    fn keeping_a_chunk_again_replaces_it() {
        let mut store = ExpandedStore::default();
        store.keep(key(1), &chunk(MIN_KEPT_CHUNK_BYTES));
        store.keep(key(1), &chunk(MIN_KEPT_CHUNK_BYTES));
        assert_eq!(store.by_key.len(), 1);
        assert_eq!(store.by_use.len(), 1);
        assert_eq!(store.bytes, MIN_KEPT_CHUNK_BYTES + ENTRY_OVERHEAD_BYTES);
    }

    // Moved from `tests/hdf5_traversal_cache.rs` (#1076): the traversal counter
    // (`Hdf5Probe::traversals`), `Hdf5Probe::new`, the bare `probe` and the
    // listing are crate-private. The HDF5 traversal memo (#414): repeated work is
    // done once, and doing it once does not change any answer. The memo has to
    // actually eliminate the re-walks, asserted here by counting structure walks
    // rather than timing, which would drown the signal in I/O noise.
    // `a_warm_reader_decodes_what_a_cold_one_does`, which needs only the public
    // reader, stays in that file.
    mod traversal_memo {
        use crate::hdf5::Hdf5Probe;
        use crate::{NetcdfBacking, NetcdfReader};

        /// Every NetCDF-4 / HDF5 fixture in the crate, across the object-header
        /// versions, link layouts, and chunk indexes the reader decodes.
        const FIXTURES: &[(&str, &[u8])] = &[
            (
                "hdf5_v1_symboltable.h5",
                include_bytes!("../../tests/fixtures/hdf5_v1_symboltable.h5"),
            ),
            (
                "hdf5_v2_linkinfo.h5",
                include_bytes!("../../tests/fixtures/hdf5_v2_linkinfo.h5"),
            ),
            (
                "hdf5_btreev2_multilevel.h5",
                include_bytes!("../../tests/fixtures/hdf5_btreev2_multilevel.h5"),
            ),
            (
                "hdf5_child_indirect.h5",
                include_bytes!("../../tests/fixtures/hdf5_child_indirect.h5"),
            ),
            (
                "hdf5_v4_chunk_index.h5",
                include_bytes!("../../tests/fixtures/hdf5_v4_chunk_index.h5"),
            ),
            (
                "hdf5_v2_btree_index.h5",
                include_bytes!("../../tests/fixtures/hdf5_v2_btree_index.h5"),
            ),
            (
                "hdf5_ea_chunk_index.h5",
                include_bytes!("../../tests/fixtures/hdf5_ea_chunk_index.h5"),
            ),
            (
                "hdf5_ea_filtered.h5",
                include_bytes!("../../tests/fixtures/hdf5_ea_filtered.h5"),
            ),
            (
                "hdf5_implicit_index.h5",
                include_bytes!("../../tests/fixtures/hdf5_implicit_index.h5"),
            ),
            (
                "netcdf4_dimscale.nc",
                include_bytes!("../../tests/fixtures/netcdf4_dimscale.nc"),
            ),
            (
                "netcdf4_grouped.nc",
                include_bytes!("../../tests/fixtures/netcdf4_grouped.nc"),
            ),
            (
                "missing_value_nc4.nc",
                include_bytes!("../../tests/fixtures/missing_value_nc4.nc"),
            ),
            (
                "goes16_abi_cmip.nc",
                include_bytes!("../../tests/fixtures/goes16_abi_cmip.nc"),
            ),
        ];

        fn reader(bytes: &[u8]) -> NetcdfReader {
            NetcdfReader::from_bytes(bytes.to_vec()).expect("fixture parses")
        }

        fn probe_of(reader: &NetcdfReader) -> &Hdf5Probe {
            match reader.backing() {
                NetcdfBacking::Hdf5(p) => p,
                other => panic!("expected an HDF5 backing, got {}", other.label()),
            }
        }

        /// How many datasets the file holds, in decode-index order.
        fn dataset_count(reader: &NetcdfReader) -> usize {
            (0..)
                .take_while(|&i| {
                    reader.variable_shape(i).is_ok() || reader.decode_variable_raw(i).is_ok()
                })
                .count()
        }

        /// The acceptance criterion: after the first decode, decoding again walks
        /// nothing.
        ///
        /// The first call is what warms the memo, and it warms most of it — locating a
        /// dataset means classifying every child of every group, which parses every
        /// object header in the file on the way past. So a second decode of the same
        /// variable, and every shape and metadata call that shares that traversal, is
        /// free.
        ///
        /// The one thing the first decode cannot have read is another dataset's chunk
        /// index: nothing has pointed at it yet. That is new information, not repeated
        /// work, so the first pass over the remaining variables may still walk — and a
        /// *second* pass over all of them must not.
        #[test]
        fn a_warm_reader_walks_nothing() {
            for (name, bytes) in FIXTURES {
                let reader = reader(bytes);
                let probe = probe_of(&reader);
                assert_eq!(
                    probe.traversals(),
                    0,
                    "{name}: opening a file should not walk it (the probe reads only the superblock)"
                );

                // First decode: pays for the whole-file object-header walk.
                let _ = reader.decode_variable_raw(0);
                let first = probe.traversals();
                assert!(
                    first > 0,
                    "{name}: the first decode must actually walk the file, else this test proves nothing"
                );

                let _ = reader.decode_variable_raw(0);
                assert_eq!(
                    probe.traversals(),
                    first,
                    "{name}: decoding the same variable twice walked the file twice"
                );

                let count = dataset_count(&reader);
                assert!(count > 0, "{name}: fixture has no datasets");

                let sweep = |_pass: u8| {
                    for i in 0..count {
                        let _ = reader.decode_variable_raw(i);
                        let _ = reader.variable_shape(i);
                    }
                    let _ = reader.hdf5_metadata();
                    probe.traversals()
                };
                let after_first_sweep = sweep(1);
                assert_eq!(
                    sweep(2),
                    after_first_sweep,
                    "{name}: a second full pass over all {count} variables, their shapes, and the \
                 metadata should walk nothing"
                );
            }
        }

        /// Chunked datasets specifically: re-decoding must not re-collect the chunk
        /// index. The counter covers chunk-index collections as well as object headers,
        /// so a regression that re-walked only the chunk B-tree would still be caught.
        #[test]
        fn re_decoding_a_chunked_dataset_does_not_recollect_its_chunk_index() {
            // One fixture per chunk-index form the reader decodes.
            for name in [
                "hdf5_v1_symboltable.h5",
                "hdf5_v4_chunk_index.h5",
                "hdf5_v2_btree_index.h5",
                "hdf5_ea_chunk_index.h5",
                "hdf5_ea_filtered.h5",
                "hdf5_implicit_index.h5",
            ] {
                let (_, bytes) = FIXTURES.iter().find(|(n, _)| *n == name).expect("listed");
                let reader = reader(bytes);
                let probe = probe_of(&reader);

                let first = reader.decode_variable_raw(0);
                let warm = probe.traversals();
                let second = reader.decode_variable_raw(0);

                assert_eq!(
                    probe.traversals(),
                    warm,
                    "{name}: the second decode of the same dataset walked the file again"
                );
                assert_eq!(
                    format!("{first:?}"),
                    format!("{second:?}"),
                    "{name}: the memoized decode disagreed with the first"
                );
            }
        }

        /// A probe's memo belongs to the probe, not to the type: cloning one hands back
        /// a cold cache rather than another file's remembered offsets. Equality and
        /// `Debug` ignore it, so the probe still compares and prints as the three
        /// superblock fields it always did.
        #[test]
        fn the_memo_is_not_part_of_the_probes_identity() {
            let (_, bytes) = FIXTURES[0];
            let reader = reader(bytes);
            let probe = probe_of(&reader);
            let _ = reader.decode_variable_raw(0);
            assert!(probe.traversals() > 0);

            let cloned = probe.clone();
            assert_eq!(cloned.traversals(), 0, "a clone starts cold");
            assert_eq!(&cloned, probe, "the memo does not affect equality");
            assert_eq!(
                format!("{cloned:?}"),
                format!("{probe:?}"),
                "the memo does not appear in Debug"
            );
            assert!(
                !format!("{probe:?}").contains("cache"),
                "Debug should print the superblock fields only"
            );
        }

        /// A probe paired with a *different* file must not be answered from the first
        /// file's memo.
        ///
        /// The traversal functions are public and take `(bytes, .., probe)`
        /// separately, so nothing stops a caller from reusing a probe across files. It
        /// was always a misuse — the probe carries its own file's offset sizes and,
        /// for a version-2 or -3 superblock, its root address — but before the memo
        /// it merely walked the wrong layout, which usually fails loudly. Served
        /// from a memo keyed by file offset it would instead return the first file's
        /// structure for the second: a wrong answer wearing the right shape.
        ///
        /// The memo binds to its source's identity and steps aside for any other, so
        /// the second file is never answered from the first's memo. Asserted against
        /// a cold clone's answer, the walk without any memo.
        ///
        /// This covers the pairs that differ in length. The equal-length pair — which
        /// this test used to skip, because length was the whole guard — is
        /// `two_files_of_equal_length_are_still_two_files`.
        #[test]
        fn a_probe_does_not_answer_for_another_file() {
            let (first_name, first) = FIXTURES[0];
            let own = reader(first);
            let probe = probe_of(&own);
            let _ = own.decode_variable_raw(0);
            let warm = probe.traversals();
            assert!(warm > 0, "{first_name}: memo did not warm");

            for (name, other) in FIXTURES.iter().skip(1) {
                // Ground truth is what this probe would answer with a cold memo — the
                // same superblock fields, no remembered offsets. A clone is exactly
                // that. It is the behavior before the memo existed, and it is usually an
                // error, since the probe carries the *first* file's offset sizes and
                // root address. Either way it must not be the first file's structure.
                let cold = probe.clone();
                let truth = crate::hdf5::group::list_all_children(other, &cold);
                let via_warm_probe = crate::hdf5::group::list_all_children(other, probe);
                assert_eq!(
                    format!("{via_warm_probe:?}"),
                    format!("{truth:?}"),
                    "{name}: a warm probe answered differently from a cold one with the \
                 same superblock fields"
                );

                let own_structure = crate::hdf5::group::list_all_children(first, probe);
                assert_ne!(
                    format!("{via_warm_probe:?}"),
                    format!("{own_structure:?}"),
                    "{name}: served {first_name}'s remembered structure for a different file"
                );
            }

            // Walking the foreign slices costs real walks, and the counter says so.
            // What must not have happened is any disturbance to the memo belonging to
            // this probe's own file: decoding it again is still free.
            let before = probe.traversals();
            let _ = own.decode_variable_raw(0);
            assert_eq!(
                probe.traversals(),
                before,
                "{first_name}: serving other files evicted the probe's own memo"
            );
            assert!(
                before > warm,
                "{first_name}: the foreign walks should have been counted as real work"
            );
        }

        /// Two files of exactly equal length are still two files (#681).
        ///
        /// The memo used to bind to its slice *length*, which is not an identity: a
        /// probe warmed on one file passed the guard for any other of the same size and
        /// served it the first file's root address, child list, object headers and
        /// chunk records. A wrong answer wearing the right shape, and the test above
        /// could not see it — it skipped equal-length pairs, because under a length
        /// guard there was nothing else it could do.
        ///
        /// No two committed fixtures happen to be the same size, so the pair is built:
        /// two fixtures whose structures differ, each padded with trailing zeros to a
        /// common length. HDF5 addresses every object from the start of the file and
        /// nothing reads past what the superblock points at, so the padding is inert —
        /// asserted below, because the fixture proves nothing if it is not.
        #[test]
        fn two_files_of_equal_length_are_still_two_files() {
            const A: &[u8] = include_bytes!("../../tests/fixtures/hdf5_v4_chunk_index.h5");
            const B: &[u8] = include_bytes!("../../tests/fixtures/hdf5_implicit_index.h5");

            let n = A.len().max(B.len());
            let (a, b) = (padded_to(A, n), padded_to(B, n));
            assert_eq!(
                a.len(),
                b.len(),
                "the pair has to be equal-length, or it does not reproduce #681"
            );

            // The padding changes nothing about what either file says.
            assert_eq!(variable_names(A), variable_names(&a), "padding moved A");
            assert_eq!(variable_names(B), variable_names(&b), "padding moved B");

            let (truth_a, truth_b) = (variable_names(&a), variable_names(&b));
            assert_ne!(
                truth_a, truth_b,
                "the two fixtures must disagree, or nothing here is being tested"
            );
            assert_same_superblock(&a, &b);

            // One probe, two equal-length files, read in sequence — which is exactly
            // what the public traversal API lets a caller do.
            let shared = crate::hdf5::probe(&a).expect("A is HDF5");
            assert_eq!(
                names_via(&a, &shared),
                truth_a,
                "the file the probe was built from"
            );
            assert_eq!(
                names_via(&b, &shared),
                truth_b,
                "a warm probe served the first file's metadata for an equal-length second one"
            );

            // Stepping aside for B must not have cost A its memo, or the fix would be
            // "turn the cache off" rather than "key it on the right thing".
            let before = shared.traversals();
            assert_eq!(names_via(&a, &shared), truth_a);
            assert_eq!(
                shared.traversals(),
                before,
                "re-reading the probe's own file walked the structure again"
            );
        }

        /// `bytes` with trailing zeros out to `n`.
        fn padded_to(bytes: &[u8], n: usize) -> Vec<u8> {
            let mut padded = bytes.to_vec();
            padded.resize(n, 0);
            padded
        }

        /// Every variable name the file reports, resolved through a probe of its own —
        /// the ground truth an aliased answer has to be compared against.
        fn variable_names(bytes: &[u8]) -> Vec<String> {
            let own = crate::hdf5::probe(bytes).expect("fixture is HDF5");
            names_via(bytes, &own)
        }

        /// Every variable name `bytes` reports when read through `probe`.
        fn names_via(bytes: &[u8], probe: &Hdf5Probe) -> Vec<String> {
            crate::hdf5::dimensions::resolve(bytes, probe)
                .expect("metadata resolves")
                .variables
                .iter()
                .map(|v| v.name.clone())
                .collect()
        }

        /// The buffer a probe was warmed on, refilled in place with a different file.
        ///
        /// The harder half of #681, and the one no amount of allocator luck is needed
        /// to reach: `copy_from_slice` moves neither the address nor the length, so an
        /// identity built from those two alone would go on answering for the file that
        /// is no longer there. Recycling one buffer across files is an ordinary thing
        /// for a reader to do.
        #[test]
        fn refilling_the_buffer_under_a_probe_does_not_serve_the_old_file() {
            const A: &[u8] = include_bytes!("../../tests/fixtures/hdf5_v4_chunk_index.h5");
            const B: &[u8] = include_bytes!("../../tests/fixtures/hdf5_implicit_index.h5");

            let n = A.len().max(B.len());
            let (filled_a, filled_b) = (padded_to(A, n), padded_to(B, n));
            let (truth_a, truth_b) = (variable_names(&filled_a), variable_names(&filled_b));
            assert_ne!(truth_a, truth_b);
            assert_same_superblock(&filled_a, &filled_b);

            let mut buf = filled_a.clone();
            let shared = crate::hdf5::probe(&buf).expect("A is HDF5");
            assert_eq!(
                names_via(&buf, &shared),
                truth_a,
                "the file it was built from"
            );

            // Same allocation, same length, different file.
            buf.copy_from_slice(&filled_b);
            assert_eq!(
                names_via(&buf, &shared),
                truth_b,
                "a probe served the structure of the file its buffer used to hold"
            );
        }

        /// Both files must report the same superblock offset and length sizes.
        ///
        /// A shared probe carries the *first* file's sizes, so without this a
        /// disagreement between the two could be explained by those fields rather than
        /// by the memo, and swapping a fixture later would break these tests for a
        /// reason that has nothing to do with #681.
        fn assert_same_superblock(a: &[u8], b: &[u8]) {
            let (pa, pb) = (
                crate::hdf5::probe(a).expect("A is HDF5"),
                crate::hdf5::probe(b).expect("B is HDF5"),
            );
            assert_eq!(
                (pa.superblock_version, pa.offset_size, pa.length_size),
                (pb.superblock_version, pb.offset_size, pb.length_size),
                "the pair has to share superblock sizes for a shared probe to be a fair test"
            );
        }
    }
}

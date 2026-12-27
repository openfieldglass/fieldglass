//! Shared HDF5 fractal-heap + version-2 B-tree readers, plus the little-endian
//! byte cursor they're built on. These back both the dense-link path (group
//! traversal, #38) and the dense-attribute path (#40): in each case a B-tree v2
//! indexes records that carry a fractal-heap ID, and the heap dereferences that
//! ID to the actual message bytes.
//!
//! Both single-level (depth 0) and multi-level (depth > 0) B-trees are walked:
//! once a dense attribute / link index outgrows one leaf the root becomes an
//! internal node, and the records are gathered from every leaf in key order.
//! For the fractal heap, a single root direct block, a root *indirect* block,
//! and the *child* indirect blocks its doubling table spills into are all
//! walked: once dense storage outgrows the direct-block rows (those whose block
//! size is at most the max direct size), the rows beyond hold pointers to child
//! indirect blocks, which recurse through the same structure to their own direct
//! blocks. The heap's direct blocks may also be I/O-filtered (deflate / shuffle):
//! each filtered block is decompressed before its objects are read. Huge / tiny
//! objects still return a clear error rather than risk a silent misread.
//!
//! Reference: HDF5 file format specification version 3, "Fractal Heap" and
//! "Version 2 B-trees".

use super::filter::FilterPipeline;
use super::object_header::{
    checksum_lookup3, is_undefined_address, read_uint_le, read_usize_le, verify_lookup3,
};
use super::source::{
    ClaimedRanges, Fields, FileCursor, MAX_METADATA_BYTES, charge_metadata, limit_of, past_limit,
    read_in_file, within_file,
};
use fieldglass_core::FieldglassError;
use fieldglass_core::array::ArrayError;
use fieldglass_core::bytes::{ByteSource, checked_usize};

/// What a second claim of a fractal heap or B-tree v2 header means: two
/// objects share one dense attribute or link store (ADR-0016 decision 2).
const DENSE_STORE: &str = "dense attribute or link store";

/// The role a B-tree v2 is read in, which its header's claim carries (#1005).
///
/// A store is shared only when it is named again in the same role. A tree
/// named as an object's attribute index and as a heap's huge-object index is
/// corrupt: libhdf5 opens a v2 B-tree for one type and checks it, and 2.0.0
/// crashes on `hdf5_btree_in_two_roles.h5` rather than read it. The claim's
/// label is the role, so
/// [`ClaimedRanges::claim_store`] reports only a same-role repeat as shared.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BTreeRole {
    /// A heap's huge-object index (type 1, or type 2 in a filtered heap).
    HugeObjects,
    /// A dense attribute store's index (type 8 or 9).
    Attributes,
    /// A dense link store's index (type 5 or 6).
    Links,
    /// A chunked dataset's chunk index (type 10 or 11).
    Chunks,
}

impl BTreeRole {
    /// The header's claim label: what an overlap error names, and the kind a
    /// repeat must match to be a shared store.
    pub(crate) const fn header_label(self) -> &'static str {
        match self {
            Self::HugeObjects => "B-tree v2 header of a huge-object index",
            Self::Attributes => "B-tree v2 header of an attribute index",
            Self::Links => "B-tree v2 header of a link index",
            Self::Chunks => "B-tree v2 header of a chunk index",
        }
    }
}

const SIG_BTREE_V2_HDR: &[u8; 4] = b"BTHD";
const SIG_BTREE_V2_INTERNAL: &[u8; 4] = b"BTIN";
const SIG_BTREE_V2_LEAF: &[u8; 4] = b"BTLF";
const SIG_FRACTAL_HEAP: &[u8; 4] = b"FRHP";
const SIG_FRACTAL_DIRECT: &[u8; 4] = b"FHDB";
const SIG_FRACTAL_INDIRECT: &[u8; 4] = b"FHIB";

/// Guards a malformed row count in a root indirect block.
const MAX_HEAP_ROWS: usize = 64;

/// Guards a malformed doubling-table width (columns per row). A limit of
/// this reader: the format states the width in two bytes, so libhdf5 writes
/// powers of two up to 32,768, and one past this is a [`past_limit`]
/// refusal (#2489).
const MAX_HEAP_TABLE_WIDTH: usize = 1024;

/// Bounds child-indirect recursion against a crafted header. The doubling-table
/// block size of a child indirect block is strictly smaller than the parent row
/// that holds it, so real heaps nest only a handful of levels deep. A heap
/// large enough to nest deeper is valid, so passing it is a [`past_limit`]
/// refusal (#2489).
const MAX_HEAP_INDIRECT_DEPTH: usize = 24;

/// Upper bound on doubling-table entries traversed across a whole heap — the
/// total-work guard for the indirect-block recursion. The depth cap alone is not
/// a work bound: a crafted heap whose high rows are all child-indirect pointers
/// (with a large table width) fans out by tens of thousands per level, and the
/// only per-block check is a signature plus a back-pointer an attacker can
/// satisfy at a single reused address, so without a running tally the walk could
/// blow up exponentially. A well-formed heap traverses only a handful of blocks.
/// A valid heap can hold more entries than this, so passing it is a
/// [`past_limit`] refusal (#2489).
const MAX_HEAP_TABLE_ENTRIES: usize = 1 << 20;

/// Upper bound on one I/O-filtered direct block, as stored and decompressed,
/// and on one unfiltered checksummed block, which is read whole to check its
/// checksum (#2518). Real heap direct blocks are KBs (libhdf5's default max
/// is 64 KiB); this cap keeps a crafted block size from driving a large read
/// or a large allocation during inflate.
///
/// A policy cap: libhdf5 lets a heap declare direct blocks of up to 2 GiB
/// (`H5HF_MAX_DIRECT_SIZE_LIMIT`), so a valid file could pass it, and passing
/// it is a [`past_limit`] refusal (#997). The size is the file's own, so the
/// refusal says the file may be fine or damaged (#2472).
const MAX_FILTERED_DIRECT_BLOCK_SIZE: u64 = 1 << 26;

/// Upper bound on the bytes one fractal heap holds in memory: its filtered
/// direct blocks, decoded, and its checksummed ones, read whole (#2584). Each
/// block is held to [`MAX_FILTERED_DIRECT_BLOCK_SIZE`] alone and the table to
/// [`MAX_HEAP_TABLE_ENTRIES`], so without a sum a file of about 64 MiB of
/// deflated zero blocks could hold 64 GiB as its blocks were read.
///
/// The largest heap in the committed corpus holds 560 KiB
/// (`hdf5_child_indirect.h5`), and a heap of a million links, as many as
/// [`MAX_BTREE_V2_RECORDS`] lets one group index, takes some tens of MiB.
/// A limit of this reader, not of the format: a heap of more than 4,096
/// direct blocks of libhdf5's default 64 KiB is valid, so a heap past it is
/// a [`past_limit`] refusal (#2489).
///
/// The shared-message (SOHM) heaps one traversal reads are charged to one
/// total between them ([`HeldBytes::shared`]), and a refusal of that total
/// names them, [`SHARED_HEAPS_HELD_BYTES`].
const MAX_HEAP_HELD_BYTES: u64 = 1 << 28;

/// What [`MAX_HEAP_HELD_BYTES`] counts for one heap, as [`past_limit`]
/// names it.
const HEAP_HELD_BYTES: &str = "bytes of decoded or checksummed blocks in one HDF5 fractal heap";

/// What [`MAX_HEAP_HELD_BYTES`] counts for the shared-message heaps one
/// traversal reads together, any of which may hold less alone.
pub(crate) const SHARED_HEAPS_HELD_BYTES: &str =
    "bytes of decoded or checksummed blocks in the HDF5 shared-message heaps one listing reads";

/// The bytes one heap, or the heaps a traversal keeps together, hold,
/// counted toward [`MAX_HEAP_HELD_BYTES`].
///
/// Every direct block a heap keeps in memory is charged here before it is
/// read, and a block that would carry the total past the limit is refused
/// without being read or decoded. The charge goes with the read, not with
/// the parse: a heap that reads its blocks when an object is first taken
/// from one (#2546) charges each then, to the same total.
#[derive(Clone, Copy, Debug)]
pub(crate) struct HeldBytes {
    bytes: u64,
    /// What a refusal names as counted.
    what: &'static str,
}

impl Default for HeldBytes {
    /// Nothing held yet, by one heap.
    fn default() -> Self {
        Self {
            bytes: 0,
            what: HEAP_HELD_BYTES,
        }
    }
}

impl HeldBytes {
    /// `bytes` already held by the shared-message heaps of one traversal.
    pub(crate) fn shared(bytes: u64) -> Self {
        Self {
            bytes,
            what: SHARED_HEAPS_HELD_BYTES,
        }
    }

    /// The bytes held so far.
    pub(crate) fn bytes(self) -> u64 {
        self.bytes
    }

    /// Charge a block of `len` bytes, or refuse it past the limit.
    fn charge(&mut self, len: u64) -> Result<(), FieldglassError> {
        let total = self.bytes.saturating_add(len);
        if total > MAX_HEAP_HELD_BYTES {
            return Err(past_limit(self.what, MAX_HEAP_HELD_BYTES));
        }
        self.bytes = total;
        Ok(())
    }
}

/// What [`charge_metadata`] counts for one heap object, managed or huge,
/// stored and decoded, against `MAX_METADATA_BYTES` (#997).
///
/// In a NetCDF-4 file a heap object is one dense attribute or link message.
/// A huge one is read from the file whole at the length its ID or index
/// record states, and a managed one at up to its direct block's size, so over
/// a source read by range each was bounded only by the size the host
/// declares.
const HEAP_OBJECT_BYTES: &str = "bytes in one HDF5 heap object";

/// Refuse a heap object of `len` bytes past `MAX_METADATA_BYTES`.
fn check_heap_object(len: u64) -> Result<(), FieldglassError> {
    charge_metadata(&mut 0, len, HEAP_OBJECT_BYTES)
}

/// Refuse a filtered direct block of `len` bytes past `limit`: decompressed,
/// [`MAX_FILTERED_DIRECT_BLOCK_SIZE`]; stored, what the heap's pipeline could
/// grow a block of that size to ([`FilterPipeline::stored_limit`], #1016).
fn check_filtered_block(len: u64, limit: u64) -> Result<(), FieldglassError> {
    if len > limit {
        return Err(past_limit(
            "bytes in one filtered HDF5 heap block",
            MAX_FILTERED_DIRECT_BLOCK_SIZE,
        ));
    }
    Ok(())
}

/// Upper bound on B-tree v2 records gathered across all leaves — guards a
/// malformed record or node count. A limit of this reader, not of the
/// format, which counts records in eight bytes: passing it across the leaves
/// is a [`past_limit`] refusal, [`BTREE_V2_RECORDS`] (#2489). A node stating
/// more records than its size holds is damage.
const MAX_BTREE_V2_RECORDS: usize = 1 << 20;
/// What [`MAX_BTREE_V2_RECORDS`] counts, as [`past_limit`] names it.
const BTREE_V2_RECORDS: &str = "records in one HDF5 version-2 B-tree";

/// Upper bound on B-tree v2 depth — guards a malformed header and bounds the
/// node-walk recursion. Real indexes are only a few levels deep. The format
/// states the depth in two bytes, so a deeper tree is valid: passing it is a
/// [`past_limit`] refusal (#2489).
const MAX_BTREE_V2_DEPTH: u16 = 32;

/// Upper bound on a B-tree v2 node size — guards a malformed header. Real node
/// sizes are a few KB; this cap keeps the per-level record counts (and the
/// sizing recurrence) in a sane range rather than near `u32::MAX`. The
/// format states the size in four bytes, so a larger node is valid: passing
/// it is a [`past_limit`] refusal (#2489).
const MAX_BTREE_V2_NODE_SIZE: usize = 1 << 20;

/// Fixed overhead of any B-tree v2 node image: signature(4) + version(1) +
/// type(1) at the front and a Jenkins checksum(4) at the back.
const BTREE_V2_NODE_OVERHEAD: usize = 6 + 4;

/// Read every record of a version-2 B-tree, descending through internal nodes
/// when the tree has more than one level, and return the B-tree `type` with the
/// records in key order. Callers slice the fractal-heap ID out of each record at
/// the offset their record type dictates (link-name records put it after a
/// 4-byte hash; attribute-name records put it first).
///
/// `record_layout` is the caller's word on what a record of each type it reads
/// must measure, checked against the header before any node is read: the
/// format fixes the layout per type, and a 65,535-byte record would otherwise
/// be copied out of every leaf (#895). Each node's bytes are claimed once, so
/// a tree whose pointers name one node twice, or overlapping nodes, is refused
/// rather than walked again.
pub(crate) fn btree_v2_records<S: ByteSource + ?Sized>(
    source: &S,
    addr: u64,
    osize: u8,
    lsize: u8,
    role: BTreeRole,
    record_layout: &dyn Fn(u8, usize) -> Result<(), FieldglassError>,
) -> Result<(u8, Vec<Vec<u8>>), FieldglassError> {
    let mut claimed = ClaimedRanges::default();
    btree_v2_records_in(
        source,
        addr,
        (osize, lsize),
        role,
        record_layout,
        &mut claimed,
    )
}

/// [`btree_v2_records`], claiming the header and every node in `claimed`, the
/// file ranges a whole listing has read (#921). Objects whose dense storage
/// names one B-tree, or B-trees that share a node, are refused at the second
/// claim rather than walked once per object.
///
/// The header is claimed for `role`, and only once `record_layout` has
/// accepted its type (#1005). A tree read again in the same role is a store
/// two objects share. One whose type the role cannot read, or one claimed
/// before in another role, is corrupt.
pub(crate) fn btree_v2_records_in<S: ByteSource + ?Sized>(
    source: &S,
    addr: u64,
    (osize, lsize): (u8, u8),
    role: BTreeRole,
    record_layout: &dyn Fn(u8, usize) -> Result<(), FieldglassError>,
    claimed: &mut ClaimedRanges,
) -> Result<(u8, Vec<Vec<u8>>), FieldglassError> {
    // Signature, version, type, node size (4), record size (2), depth (2),
    // split and merge percents, the root's address and record count (2), the
    // tree's record count, and the checksum.
    let header_len = 22 + u64::from(osize) + u64::from(lsize);
    let mut hdr = FileCursor::at(source, addr)?;
    // The checksum covers every field below, so it is checked before any of
    // them is held to a limit: a flipped bit in the node size or depth is
    // damage, not a tree past this reader's limits (#2489). Peeking fills
    // the window the fields are then read from, so it costs no read of its
    // own; the result waits for the signature and version, whose errors
    // say more.
    let checksum = {
        let image = hdr.peek_up_to(header_len as usize)?;
        verify_lookup3(image, header_len as usize - 4, "B-tree v2 header")
    };
    hdr.tag(SIG_BTREE_V2_HDR)?;
    // HDF5 file format specification 3.0, III.A.2 "Version 2 B-trees": the
    // header, internal and leaf nodes each define only version 0.
    hdr.version("version 2 B-tree header", 0, 0)?;
    checksum?;
    let btree_type = hdr.byte()?;
    let node_size = hdr.usize(4)?;
    let record_size = hdr.u16()? as usize;
    let depth = hdr.u16()?;
    hdr.skip(2)?; // split + merge percent
    let root_addr = hdr.uint(osize as usize)?;
    let root_nrec = hdr.u16()? as usize;
    let _total = hdr.uint(lsize as usize)?;

    if record_size == 0 {
        return Err(FieldglassError::Parse("zero B-tree v2 record size".into()));
    }
    // The type, then the claim: a tree whose type this role cannot read is
    // corrupt whoever else names it, so it is never reported as shared.
    record_layout(btree_type, record_size)?;
    claimed.claim_store(addr, header_len, role.header_label(), DENSE_STORE)?;
    // An empty tree has no root node, so no node is read and none is past a
    // limit.
    if is_undefined_address(root_addr, osize) {
        return Ok((btree_type, Vec::new()));
    }
    // A root node that runs past the end of the file is damage, whatever
    // its size; only one that lies in the file can be past this reader's
    // limit (#1017, #2489). libhdf5 refuses it too ("addr overflow").
    within_file(source, root_addr, node_size as u64, "B-tree v2 root node")?;
    if node_size > MAX_BTREE_V2_NODE_SIZE {
        return Err(past_limit(
            "bytes in one HDF5 version-2 B-tree node",
            MAX_BTREE_V2_NODE_SIZE as u64,
        ));
    }
    if depth > MAX_BTREE_V2_DEPTH {
        return Err(past_limit(
            "levels in one HDF5 version-2 B-tree",
            u64::from(MAX_BTREE_V2_DEPTH),
        ));
    }
    // The width of a node pointer's "number of records" fields is derived from
    // how many records each level can hold, so precompute the per-level geometry
    // before walking. `levels[u]` describes a node sitting `u` levels above the
    // leaves (level 0).
    let levels = BTreeV2Levels::compute(node_size, record_size, osize as usize, depth)?;

    let mut records = Vec::new();
    walk_btree_v2_node(
        source,
        root_addr,
        depth,
        root_nrec,
        record_size,
        osize as usize,
        &levels,
        (node_size as u64, claimed),
        &mut records,
    )?;
    Ok((btree_type, records))
}

/// Per-level sizing for a version-2 B-tree, mirroring libhdf5's `node_info`
/// table. A node pointer stores its child's record count in `count_bytes`
/// bytes at every level, and, when the child is itself internal (level
/// `u >= 1`), its whole-subtree record count in `cum_bytes[u]` bytes.
///
/// The record-count width is one for the whole tree, sized for the leaf
/// maximum, which is the largest of any level (#2545). libhdf5 writes and
/// reads it that way: `H5B2__hdr_init` sets `max_nrec_size` from
/// `node_info[0].max_nrec` ("uses leaf # of records because its the
/// largest"), and `H5B2_INT_POINTER_SIZE` and the internal-node encode and
/// decode use that one value at every depth. The specification's "Number of
/// Records in Child Node" text can be read per child level, but it also says
/// the width covers "the child nodes below this level", and a tree written
/// per level is one libhdf5 cannot read. The two readings agree unless a
/// leaf holds 256 or more records, which libhdf5's own fixed node sizes
/// never reach.
struct BTreeV2Levels {
    /// Bytes used to encode a child node's record count, at every level.
    count_bytes: usize,
    /// Bytes used to encode the total record count beneath a level-`u` child
    /// (only read when that child is internal, i.e. `u >= 1`).
    cum_bytes: Vec<usize>,
    /// Maximum records a level-`u` node can hold, used to reject malformed
    /// node-pointer record counts.
    max_nrec: Vec<usize>,
}

impl BTreeV2Levels {
    fn compute(
        node_size: usize,
        record_size: usize,
        osize: usize,
        depth: u16,
    ) -> Result<Self, FieldglassError> {
        let usable = node_size
            .checked_sub(BTREE_V2_NODE_OVERHEAD)
            .filter(|&u| u >= record_size)
            .ok_or_else(|| FieldglassError::Parse("B-tree v2 node too small".into()))?;

        // Level 0 — leaves hold as many fixed-size records as the node fits.
        let mut max_nrec = vec![usable / record_size];
        let mut cum_max = vec![max_nrec[0] as u64];
        // One record-count width for every level, from the leaf maximum
        // (libhdf5 `max_nrec_size`; see the type's doc).
        let count_bytes = count_field_bytes(max_nrec[0] as u64);
        let mut cum_bytes = vec![0usize]; // unused for leaves

        for u in 1..=depth as usize {
            // A pointer to the level below: address + its record-count field, plus
            // its subtree-total field once that child is itself internal.
            let child = u - 1;
            let ptr = osize + count_bytes + if child >= 1 { cum_bytes[child] } else { 0 };
            let denom = record_size + ptr;
            // n records need n*(record+ptr) + ptr bytes (n+1 pointers); solve for n.
            let n = usable
                .checked_sub(ptr)
                .map(|room| room / denom)
                .filter(|&n| n > 0)
                .ok_or_else(|| {
                    FieldglassError::Parse("B-tree v2 internal node holds no records".into())
                })?;
            // Saturate: a subtree total that approaches `u64::MAX` only widens
            // the (skipped) total field to its 8-byte ceiling, so over-estimating
            // is harmless, where an unchecked multiply would overflow-panic on a
            // crafted deep header.
            let cum = (n as u64).saturating_add((n as u64 + 1).saturating_mul(cum_max[child]));
            max_nrec.push(n);
            cum_bytes.push(count_field_bytes(cum));
            cum_max.push(cum);
        }

        Ok(Self {
            count_bytes,
            cum_bytes,
            max_nrec,
        })
    }
}

/// Least number of bytes needed to encode values up to `max` (libhdf5's
/// `H5B2_SIZEOF_RECORDS_PER_NODE`): `floor(log2(max)) / 8 + 1`, at least one.
fn count_field_bytes(max: u64) -> usize {
    if max == 0 {
        1
    } else {
        (max.ilog2() as usize) / 8 + 1
    }
}

/// Collect the records under one B-tree v2 node at `level` (0 = leaf). Internal
/// nodes store all `nrec` records first, then `nrec + 1` node pointers; the
/// records interleave between the subtrees in key order.
#[allow(clippy::too_many_arguments)]
fn walk_btree_v2_node<S: ByteSource + ?Sized>(
    source: &S,
    addr: u64,
    level: u16,
    nrec: usize,
    record_size: usize,
    osize: usize,
    levels: &BTreeV2Levels,
    (node_size, claimed): (u64, &mut ClaimedRanges),
    out: &mut Vec<Vec<u8>>,
) -> Result<(), FieldglassError> {
    // This guard is also the total-work bound, not just per-node validation:
    // a node fans out to `nrec + 1` children, so producing more than one child
    // requires `nrec >= 1`, and those records are pushed into `out` below. The
    // `out.len() + nrec` cap therefore limits how many fan-out nodes can be
    // visited, while `level` strictly decreasing (depth ≤ MAX_BTREE_V2_DEPTH)
    // bounds the depth of any `nrec == 0` chain — together ruling out the
    // exponential blow-up a back-edge could otherwise cause. Keep the record
    // push *after* the recursion so this stays true.
    // `levels` was computed for depths `0..=depth`, so a `level` past its end
    // is a malformed header, not an index to take on trust: `max_nrec[level]`
    // would panic where every other malformed field here reports.
    let max_nrec = levels
        .max_nrec
        .get(level as usize)
        .copied()
        .ok_or_else(|| {
            FieldglassError::Parse(format!(
                "B-tree v2 node level {level} exceeds the tree depth"
            ))
        })?;
    if nrec > max_nrec {
        return Err(FieldglassError::Parse(
            "B-tree v2 node record count out of range".into(),
        ));
    }
    if out.len() + nrec > MAX_BTREE_V2_RECORDS {
        return Err(past_limit(BTREE_V2_RECORDS, MAX_BTREE_V2_RECORDS as u64));
    }
    claimed.claim(addr, node_size, "B-tree v2 node")?;
    let mut cur = FileCursor::at(source, addr)?;

    // Node pointers to the level below: address, record count, and — when that
    // child is internal — its subtree total (read past, not needed here).
    let child = level.saturating_sub(1);
    let count_bytes = levels.count_bytes;
    let cum_bytes = if child >= 1 {
        levels.cum_bytes[child as usize]
    } else {
        0
    };
    // The checksum follows the node's `nrec` records and, in an internal
    // node, its `nrec + 1` pointers; the rest of the node is unused (libhdf5
    // `H5B2__cache_leaf_verify_chksum`, `H5B2__cache_int_verify_chksum`). It
    // covers every record and pointer, so it is checked before any of them
    // is used (#2518). `nrec` is within what the node holds, so this is at
    // most the node size, and the peek fills the window the fields are read
    // from: no read of its own.
    let pointers = if level == 0 {
        0
    } else {
        (nrec + 1) * (osize + count_bytes + cum_bytes)
    };
    let checksum_at = 6 + nrec * record_size + pointers;
    let (sig, what) = if level == 0 {
        (SIG_BTREE_V2_LEAF, "version 2 B-tree leaf node")
    } else {
        (SIG_BTREE_V2_INTERNAL, "version 2 B-tree internal node")
    };
    let checksum = {
        let image = cur.peek_up_to(checksum_at + 4)?;
        verify_lookup3(image, checksum_at, what)
    };
    cur.tag(sig)?;
    cur.version(what, 0, 0)?;
    checksum?;
    cur.skip(1)?; // type

    if level == 0 {
        for _ in 0..nrec {
            out.push(cur.take(record_size)?.to_vec());
        }
        return Ok(());
    }

    let mut records = Vec::with_capacity(nrec);
    for _ in 0..nrec {
        records.push(cur.take(record_size)?.to_vec());
    }
    let mut children = Vec::with_capacity(nrec + 1);
    for _ in 0..=nrec {
        let child_addr = cur.uint(osize)?;
        let child_nrec = cur.usize(count_bytes)?;
        if cum_bytes > 0 {
            cur.skip(cum_bytes)?;
        }
        children.push((child_addr, child_nrec));
    }

    for (i, &(child_addr, child_nrec)) in children.iter().enumerate() {
        walk_btree_v2_node(
            source,
            child_addr,
            child,
            child_nrec,
            record_size,
            osize,
            levels,
            (node_size, &mut *claimed),
            out,
        )?;
        if let Some(rec) = records.get(i) {
            out.push(rec.clone());
        }
    }
    Ok(())
}

/// One managed direct block, placed in the heap's linear address space. A heap
/// offset is resolved by finding the block whose `[logical, logical + size)`
/// range contains it; the object then lives at `offset - logical` bytes into the
/// block image (the heap offset counts the block's prefix bytes, matching the
/// file layout), whether the block is in the file verbatim or was decompressed.
struct DirectBlock {
    /// Start of this block in the heap's linear address space.
    logical: u64,
    /// Block size in bytes (prefix included).
    size: u64,
    /// File address of the block's `FHDB` signature, or of its stored bytes
    /// in a filtered heap.
    addr: u64,
    /// Whether the block has been read and checked, and what that gave.
    state: BlockState,
}

/// A direct block before and after it is first read (#2546).
///
/// The parse places each block: it lies in the file, is within this
/// reader's limits and, when it will be held, names bytes no other block
/// does. It is read and checked when an object is first taken from it, and
/// what that gives is kept, so each block is read and checked at most once
/// and a block no object is taken from is not read at all. libhdf5 does the
/// same: `H5HF__man_dblock_protect` loads a direct block through the
/// metadata cache when an object in it is first wanted, and verifies its
/// checksum then (`H5HF__cache_dblock_verify_chksum`).
enum BlockState {
    /// Placed and not yet read. A filtered heap's block keeps the stored
    /// size and filter mask its parent states beside its address.
    Unread {
        filtered_size: u64,
        filter_mask: u32,
    },
    /// Checked; objects are sliced straight out of the file at `addr`
    /// (zero-copy until the object itself is taken). An unfiltered heap
    /// without checksums.
    InFile,
    /// The block image held in memory (size == the block's logical size):
    /// decompressed, for an I/O-filtered heap whose on-disk bytes are not the
    /// object bytes, or read whole and checked, for a checksummed one
    /// (#2518).
    Held(Vec<u8>),
    /// The refusal the block's bytes gave when it was read, given again to
    /// every later object in it rather than read the block once an object.
    Refused(Refusal),
}

/// A refusal that came from a structure's own bytes, kept to give again:
/// damage, a version this build does not read, or one of this reader's
/// limits. A failed read of the source (I/O, a short read, keys not fetched,
/// a cancel) is not kept, so the next use tries the bytes again.
/// [`FieldglassError`] is not `Clone`, so the refusal keeps what makes it.
pub(crate) enum Refusal {
    Parse(String),
    Unsupported(String),
    Array(ArrayError),
}

impl Refusal {
    /// The refusal `err` is, if it is one to keep.
    pub(crate) fn of(err: &FieldglassError) -> Option<Self> {
        match err {
            FieldglassError::Parse(m) => Some(Self::Parse(m.clone())),
            FieldglassError::UnsupportedSection(m) => Some(Self::Unsupported(m.clone())),
            FieldglassError::Array(e) => Some(Self::Array(e.clone())),
            _ => None,
        }
    }

    /// The refusal, again.
    pub(crate) fn error(&self) -> FieldglassError {
        match self {
            Self::Parse(m) => FieldglassError::Parse(m.clone()),
            Self::Unsupported(m) => FieldglassError::UnsupportedSection(m.clone()),
            Self::Array(e) => FieldglassError::Array(e.clone()),
        }
    }
}

/// The I/O-filter state of a filtered fractal heap: the pipeline applied to
/// every direct block, the length-field width used by the per-block filtered
/// sizes, and the root direct block's filtered size + mask (carried in the
/// header for the single-block case; per-block copies live in the indirect
/// block for the doubling-table case).
struct HeapFilter {
    pipeline: FilterPipeline,
    lsize: usize,
    root_filtered_size: u64,
    root_filter_mask: u32,
}

/// The subset of a fractal heap needed to dereference its objects: managed,
/// huge and tiny (#899).
pub(crate) struct FractalHeap {
    /// Total length of a heap ID for this heap.
    pub(crate) heap_id_len: usize,
    /// Byte width of the offset field inside a managed heap ID.
    offset_bytes: usize,
    /// Byte width of the length field inside a managed heap ID.
    length_bytes: usize,
    /// The heap's direct blocks, ordered by their place in the address space.
    blocks: Vec<DirectBlock>,
    /// The heap's I/O filters, which also apply to its huge objects.
    filter: Option<HeapFilter>,
    /// How a huge object's heap ID locates it.
    huge: HugeIds,
    /// Superblock sizes of offsets and lengths, which a huge ID is made of.
    osize: usize,
    lsize: usize,
    /// The heap header's address, which each direct block points back to.
    heap_addr: u64,
    /// The header's flags say every direct block carries a checksum.
    checksummed: bool,
    /// The bytes of the blocks this heap holds, charged as each is read.
    held: HeldBytes,
}

/// The objects one listing has read from a heap, so none is read twice
/// (#899 review, #900, #901).
///
/// Each attribute or link record names its object by a heap ID, and nothing in
/// the format stops many records naming one object, or objects that overlap.
/// A huge object's length is bounded only by the file, so 15,000 records
/// naming one 1 MB attribute made a 1.9 MB file use 34 GB. Every object a
/// valid heap holds has storage of its own, so a listing claims each managed
/// object's range of the heap's address space and each huge object's range of
/// the file, and refuses a second claim on either.
///
/// A huge object is claimed among the file ranges of the whole listing (#921),
/// not of this heap: two heaps' huge IDs can name one range of the file as
/// easily as two records of one heap can.
#[derive(Debug)]
pub(crate) struct HeapReads<'a> {
    managed: ClaimedRanges,
    huge: &'a mut ClaimedRanges,
}

impl<'a> HeapReads<'a> {
    /// One heap's reads, claiming its huge objects in `file`, the file ranges
    /// the listing has read.
    pub(crate) fn new(file: &'a mut ClaimedRanges) -> Self {
        Self {
            managed: ClaimedRanges::default(),
            huge: file,
        }
    }

    /// The file ranges the listing has read, as [`Self::new`] was given
    /// them, for what else the listing keeps there (#2290).
    pub(crate) fn listing(&mut self) -> &mut ClaimedRanges {
        self.huge
    }
}

/// How this heap's huge-object IDs are encoded ("Fractal Heap ID for Huge
/// Objects"). An object larger than the heap's maximum managed size is stored
/// in the file directly. When the ID has room for its address and length (and,
/// filtered, its mask and de-filtered size) they are in the ID; otherwise the
/// ID holds a key into a version-2 B-tree of the heap's huge objects (type 1,
/// or type 2 when the heap is filtered), read once when the heap is parsed.
enum HugeIds {
    /// The address and length (and mask and size) are in the ID itself.
    Direct,
    /// The ID holds a `key_bytes`-wide key into these records.
    Indirect {
        key_bytes: usize,
        records: Vec<HugeRecord>,
    },
}

/// One huge object as its B-tree records it.
struct HugeRecord {
    id: u64,
    address: u64,
    length: u64,
    filter_mask: u32,
    memory_size: u64,
}

impl FractalHeap {
    /// Parse the heap whose header is at `addr`, claiming the header and its
    /// huge-object B-tree in `file`, the file ranges the listing has read
    /// (#921): objects whose dense storage names one heap would otherwise
    /// each read all of it.
    ///
    /// The doubling table is walked and each direct block placed, which
    /// claims in `file` every block the heap will hold, but no direct block
    /// is read: each is read and checked when an object is first taken from
    /// it (#2546, [`BlockState`]).
    pub(crate) fn parse<S: ByteSource + ?Sized>(
        source: &S,
        addr: u64,
        osize: u8,
        lsize: u8,
        file: &mut ClaimedRanges,
    ) -> Result<Self, FieldglassError> {
        let o = osize as usize;
        let l = lsize as usize;
        let mut cur = FileCursor::at(source, addr)?;
        // The checksum covers every field below, so it is checked before any
        // of them is held to a limit: a flipped bit in the table width is
        // damage, not a heap past this reader's limits (#2489). The header's
        // length is fixed by the offset and length sizes, plus the filter
        // fields when the heap is filtered, whose length is at bytes 7 and 8.
        // Peeking fills the window the fields are then read from; the result
        // waits for the signature and version, whose errors say more.
        let unfiltered = 22 + 12 * l + 3 * o;
        let checksum = {
            let image = cur.peek_up_to(unfiltered + 4)?;
            let stated = image.get(7..9).map(|b| [b[0], b[1]]);
            match stated.map(u16::from_le_bytes).map(usize::from) {
                Some(0) | None => verify_lookup3(image, unfiltered, "fractal heap header"),
                Some(filter_len) => {
                    let len = unfiltered + l + 4 + filter_len;
                    // A peek past the first window reads the header again,
                    // as it does at 8-byte sizes, and the fields below come
                    // from that read. The length it was sized by must be the
                    // one it holds, or the checksum would cover a header of
                    // another length than the one parsed (#2494).
                    let image = cur.peek_up_to(len + 4)?;
                    if image.get(7..9) == stated.as_ref().map(|b| &b[..]) {
                        verify_lookup3(image, len, "fractal heap header")
                    } else {
                        Err(FieldglassError::Parse(format!(
                            "the fractal heap header at {addr} changed between two reads \
                             of it: its I/O filter length differs"
                        )))
                    }
                }
            }
        };
        cur.tag(SIG_FRACTAL_HEAP)?;
        // HDF5 file format specification 3.0, III.G "Fractal Heap": the
        // header, direct and indirect blocks each define only version 0.
        cur.version("fractal heap header", 0, 0)?;
        checksum?;
        let heap_id_len = cur.u16()? as usize;
        let io_filter_len = cur.u16()? as usize;
        // Bit 1: every direct block carries a checksum (bit 0, wrapped huge
        // IDs, changes nothing a read does).
        let checksummed = cur.byte()? & 0x02 != 0;
        cur.skip(4)?; // maximum size of managed objects
        // The statistics block between here and "table width": next huge ID
        // (L), the huge-object B-tree address (O), managed free space (L), the
        // free-space manager address (O), managed space, allocated space,
        // iterator offset and object count (4 L), then size and count of huge
        // objects (2 L) and of tiny ones (2 L).
        cur.skip(l)?; // next huge object ID
        let huge_btree_addr = cur.uint(o)?;
        cur.skip(l + o + 4 * l)?;
        cur.skip(l)?; // size of huge objects
        let huge_count = cur.uint(l)?;
        cur.skip(2 * l)?; // size and count of tiny objects
        let table_width = cur.u16()? as usize;
        let starting_block_size = cur.uint(l)?;
        let max_direct_block_size = cur.uint(l)?;
        let max_heap_bits = cur.u16()? as usize;
        cur.skip(2)?; // starting # rows in root indirect block
        let root_block_addr = cur.uint(o)?;
        let cur_rows = cur.u16()? as usize;

        // When the heap is I/O-filtered, three fields follow the row count: the
        // filtered (on-disk) size of the root direct block, its filter mask, and
        // the filter-pipeline description (same encoding as the Filter Pipeline
        // object-header message). The first two only apply to the single-block
        // case; the doubling table carries a filtered size + mask per direct
        // block in its indirect block instead.
        let filter = if io_filter_len != 0 {
            let root_filtered_size = cur.uint(l)?;
            let root_filter_mask = cur.uint(4)? as u32;
            let pipeline = FilterPipeline::decode(cur.take(io_filter_len)?)?;
            Some(HeapFilter {
                pipeline,
                lsize: l,
                root_filtered_size,
                root_filter_mask,
            })
        } else {
            None
        };
        // The header ends with the checksum checked above.
        debug_assert_eq!(
            cur.position() - addr,
            (unfiltered
                + if io_filter_len == 0 {
                    0
                } else {
                    l + 4 + io_filter_len
                }) as u64
        );
        file.claim_store(
            addr,
            cur.position() - addr + 4,
            "fractal-heap header",
            DENSE_STORE,
        )?;

        let offset_bytes = max_heap_bits.div_ceil(8);
        // A managed heap ID is flags(1) + offset(offset_bytes) + length(>=1).
        if heap_id_len < offset_bytes + 2 {
            return Err(FieldglassError::Parse(
                "fractal heap ID too small for its offset + length fields".into(),
            ));
        }
        let length_bytes = heap_id_len - 1 - offset_bytes;
        let blocks_of = DirectBlocks {
            heap_addr: addr,
            osize: o,
            offset_bytes,
            filter: filter.as_ref(),
            checksummed,
        };

        let blocks = if is_undefined_address(root_block_addr, osize) {
            // No root block: libhdf5 allocates it on the first *managed*
            // insert, so a heap whose objects are all huge (an attribute over
            // 64 KB, say) has none (#907). Its huge and tiny objects still
            // dereference; a managed ID finds no block.
            Vec::new()
        } else if cur_rows == 0 {
            // A single root direct block of the starting size.
            let stored = filter
                .as_ref()
                .map_or((0, 0), |hf| (hf.root_filtered_size, hf.root_filter_mask));
            vec![blocks_of.place(
                source,
                &mut *file,
                (root_block_addr, 0, starting_block_size),
                stored,
            )?]
        } else {
            // Walk the doubling table from its root indirect block, descending
            // into child indirect blocks where the rows outgrow direct storage.
            let dtable = DoublingTable::new(
                o,
                offset_bytes,
                table_width,
                starting_block_size,
                max_direct_block_size,
            )?;
            let mut blocks = Vec::new();
            let mut entries_read = 0usize;
            walk_indirect(
                source,
                &dtable,
                blocks_of,
                root_block_addr,
                0,
                cur_rows,
                0,
                &mut entries_read,
                (&mut blocks, &mut *file),
            )?;
            if blocks.is_empty() {
                return Err(FieldglassError::Parse(
                    "fractal-heap indirect blocks hold no direct blocks".into(),
                ));
            }
            blocks
        };

        // A huge ID holds its address and length when it has room for them
        // (and, filtered, the mask and de-filtered size); otherwise a key of
        // `id_len - 1` bytes, at most a 64-bit ID (libhdf5 `H5HF__huge_init`).
        let direct_room = if filter.is_some() {
            o + l + 4 + l
        } else {
            o + l
        };
        let huge = if heap_id_len > direct_room {
            HugeIds::Direct
        } else {
            let key_bytes = (heap_id_len - 1).min(8);
            let records = if huge_count == 0 || is_undefined_address(huge_btree_addr, osize) {
                Vec::new()
            } else {
                read_huge_records(
                    source,
                    huge_btree_addr,
                    (osize, lsize),
                    filter.is_some(),
                    file,
                )?
            };
            HugeIds::Indirect { key_bytes, records }
        };

        Ok(Self {
            heap_id_len,
            offset_bytes,
            length_bytes,
            blocks,
            filter,
            huge,
            osize: o,
            lsize: l,
            heap_addr: addr,
            checksummed,
            held: HeldBytes::default(),
        })
    }

    /// Dereference any heap ID, managed, huge or tiny, to its object bytes.
    /// Bits 4-5 of the ID's first byte are its type (#899): a dense attribute
    /// larger than the heap's maximum managed size, about 4 KB for attribute
    /// heaps, is a huge object, and refusing it failed every attribute on the
    /// object and the file with them.
    ///
    /// `reads` is the listing's record of what it has read already; an object
    /// that overlaps one is refused (see [`HeapReads`]).
    ///
    /// A managed object's direct block is read and checked on the first
    /// object taken from it, and kept (#2546). A block the heap holds is
    /// charged then to the heap's own total of the bytes it holds
    /// ([`MAX_HEAP_HELD_BYTES`]).
    pub(crate) fn object<S: ByteSource + ?Sized>(
        &mut self,
        source: &S,
        id: &[u8],
        reads: &mut HeapReads,
    ) -> Result<Vec<u8>, FieldglassError> {
        let mut held = self.held;
        let object = self.object_charged(source, id, reads, &mut held);
        self.held = held;
        object
    }

    /// [`Self::object`], charging a block the heap reads to hold to `held`,
    /// a total it shares with other heaps kept beside it (#2584), in place
    /// of the heap's own. A block that fails to read or check is not held,
    /// and leaves `held` as it was.
    pub(crate) fn object_charged<S: ByteSource + ?Sized>(
        &mut self,
        source: &S,
        id: &[u8],
        reads: &mut HeapReads,
        held: &mut HeldBytes,
    ) -> Result<Vec<u8>, FieldglassError> {
        let id = id
            .get(..self.heap_id_len)
            .ok_or_else(|| FieldglassError::Parse("truncated heap ID".into()))?;
        // Bits 6-7 are the ID's version. HDF5 file format specification 4.0,
        // III.G "Fractal Heap": version 0 is the only one defined, so a
        // higher one may be a newer edition.
        if id[0] >> 6 != 0 {
            return Err(super::version_out_of_range(
                "fractal heap ID",
                id[0] >> 6,
                0,
                0,
            ));
        }
        match (id[0] >> 4) & 0x03 {
            0 => self.managed_object(source, id, reads, held),
            1 => self.huge_object(source, id, reads),
            2 => tiny_object(id),
            other => Err(FieldglassError::Parse(format!(
                "fractal-heap ID type {other} is reserved"
            ))),
        }
    }

    /// [`object`](Self::object), or `None` for one past the heap-object cap.
    ///
    /// In a NetCDF-4 file a heap object is one dense attribute or link
    /// message, and a valid file may hold one past the cap. A listing skips
    /// that one item and keeps the rest, as it skips an attribute it cannot
    /// parse, rather than refusing the file over it (#997). Only a
    /// well-formed object past its own cap is skipped: the object is checked
    /// to lie in the file and to overlap nothing already read before the cap
    /// is, so a corrupt record, a heap block past its cap or a second record
    /// naming the same object still ends the listing.
    pub(crate) fn object_within_cap<S: ByteSource + ?Sized>(
        &mut self,
        source: &S,
        id: &[u8],
        reads: &mut HeapReads,
    ) -> Result<Option<Vec<u8>>, FieldglassError> {
        Ok(self.object_or_cap(source, id, reads)?.ok())
    }

    /// [`object_within_cap`](Self::object_within_cap), with the cap an object
    /// past it met, as the `what` and `limit` of its `ListingMayBeTooLarge`, in
    /// place of `None`: for a listing that reports the item it skips (#1569).
    pub(crate) fn object_or_cap<S: ByteSource + ?Sized>(
        &mut self,
        source: &S,
        id: &[u8],
        reads: &mut HeapReads,
    ) -> Result<Result<Vec<u8>, (&'static str, u64)>, FieldglassError> {
        match self.object(source, id, reads) {
            Ok(object) => Ok(Ok(object)),
            Err(e) => match limit_of(&e) {
                Some(cap @ (HEAP_OBJECT_BYTES, _)) => Ok(Err(cap)),
                _ => Err(e),
            },
        }
    }

    /// A huge object: located from its ID directly, or through the huge-object
    /// B-tree, then read from the file and, in a filtered heap, reversed.
    fn huge_object<S: ByteSource + ?Sized>(
        &self,
        source: &S,
        id: &[u8],
        reads: &mut HeapReads,
    ) -> Result<Vec<u8>, FieldglassError> {
        let (o, l) = (self.osize, self.lsize);
        let filtered = self.filter.is_some();
        let (address, length, filter_mask, memory_size) = match &self.huge {
            HugeIds::Direct => {
                let address = read_uint_le(id, 1, o)?;
                let length = read_uint_le(id, 1 + o, l)?;
                if filtered {
                    let mask = read_uint_le(id, 1 + o + l, 4)? as u32;
                    let size = read_uint_le(id, 1 + o + l + 4, l)?;
                    (address, length, mask, size)
                } else {
                    (address, length, 0, length)
                }
            }
            HugeIds::Indirect { key_bytes, records } => {
                let key = read_uint_le(id, 1, *key_bytes)?;
                let r = records
                    .binary_search_by_key(&key, |r| r.id)
                    .ok()
                    .and_then(|i| records.get(i))
                    .ok_or_else(|| {
                        FieldglassError::Parse(format!(
                            "fractal-heap huge object {key} is not in the heap's huge-object index"
                        ))
                    })?;
                (r.address, r.length, r.filter_mask, r.memory_size)
            }
        };
        // The record is checked as well formed first: in the file, and naming
        // no range another record has. A corrupt one is a parse error whatever
        // its size, so only a well-formed object can reach the cap and be
        // skipped by a listing (#997).
        within_file(source, address, length, "huge heap object")?;
        reads.huge.claim(address, length, "huge heap object")?;
        // Then both sizes, before either is read or inflated, and before the
        // stored one is narrowed, so a length past the cap is too large on
        // every target. In a filtered heap the stored length may pass the cap
        // by what the pipeline adds to an object at it (#1016).
        check_heap_object(memory_size)?;
        match &self.filter {
            Some(hf) => {
                let limit = hf
                    .pipeline
                    .stored_limit(filter_mask, memory_size, MAX_METADATA_BYTES);
                if length > limit {
                    return Err(past_limit(HEAP_OBJECT_BYTES, MAX_METADATA_BYTES));
                }
            }
            None => check_heap_object(length)?,
        }
        let length = checked_usize(length, "huge heap object length")?;
        let stored = read_in_file(source, address, length, || {
            FieldglassError::Parse("huge heap object runs past end of file".into())
        })?;
        match &self.filter {
            None => Ok(stored.into_owned()),
            Some(hf) => {
                // In range: checked against the 16 MiB cap above.
                let expected = memory_size as usize;
                let image = hf
                    .pipeline
                    .reverse(stored.into_owned(), filter_mask, 1, expected)?;
                if image.len() != expected {
                    return Err(FieldglassError::Parse(
                        "filtered huge heap object decoded to the wrong size".into(),
                    ));
                }
                Ok(image)
            }
        }
    }

    /// Dereference a managed heap ID to its object bytes. The heap ID is
    /// `flags(1) + offset(offset_bytes) + length(length_bytes)`; the caller,
    /// [`object`](Self::object), has checked its type and length.
    fn managed_object<S: ByteSource + ?Sized>(
        &mut self,
        source: &S,
        id: &[u8],
        reads: &mut HeapReads,
        held: &mut HeldBytes,
    ) -> Result<Vec<u8>, FieldglassError> {
        let offset = read_uint_le(id, 1, self.offset_bytes)?;
        let length = read_usize_le(id, 1 + self.offset_bytes, self.length_bytes)?;
        let blocks_of = DirectBlocks {
            heap_addr: self.heap_addr,
            osize: self.osize,
            offset_bytes: self.offset_bytes,
            filter: self.filter.as_ref(),
            checksummed: self.checksummed,
        };
        let block = self
            .blocks
            .iter_mut()
            .find(|b| offset >= b.logical && offset - b.logical < b.size)
            .ok_or_else(|| FieldglassError::Parse("heap offset outside any direct block".into()))?;
        let within = offset - block.logical;
        // A managed object lies inside one direct block (#900): the filtered
        // path below already holds it to the decoded image, and an unfiltered
        // one was bounded only by the end of the file. The block's own size is
        // a real bound: an in-file block is checked to fit the file when the
        // heap is parsed.
        if within.saturating_add(length as u64) > block.size {
            return Err(FieldglassError::Parse(
                "heap object runs past end of direct block".into(),
            ));
        }
        // A direct block may be as large as the heap says (libhdf5 allows
        // 2 GiB), and an in-file one is bounded only by the size the source
        // declares, so the object is held to the cap too. After the claim, as
        // for a huge object, so an overlap is corrupt whatever the size.
        reads
            .managed
            .claim(offset, length as u64, "managed heap object")?;
        check_heap_object(length as u64)?;
        // Read and checked now, on the first object taken from it, and
        // after the object's own checks, so an object refused by them costs
        // its block no read (#2546).
        match blocks_of.load(source, held, block)? {
            Loaded::InFile(addr) => {
                let obj_addr = checked_add(addr, within)?;
                Ok(read_in_file(source, obj_addr, length, || {
                    FieldglassError::Parse("heap object runs past end of file".into())
                })?
                .into_owned())
            }
            Loaded::Held(image) => {
                // `within < size == image.len()`, so the start is in range —
                // and bounded by an in-memory length, so it fits `usize` on a
                // 32-bit target too. The object's length must still fit the
                // decompressed block.
                let start = within as usize;
                let end = start
                    .checked_add(length)
                    .filter(|&e| e <= image.len())
                    .ok_or_else(|| {
                        FieldglassError::Parse("heap object runs past end of direct block".into())
                    })?;
                Ok(image[start..end].to_vec())
            }
        }
    }
}

/// An unfiltered direct block read in place must lie inside the file, so its
/// size bounds the objects in it (#900).
fn block_fits_file<S: ByteSource + ?Sized>(
    source: &S,
    addr: u64,
    size: u64,
) -> Result<(), FieldglassError> {
    within_file(source, addr, size, "fractal-heap direct block")
}

/// A tiny object: its bytes are in the heap ID itself ("Fractal Heap ID for
/// Tiny Objects"). The length less one is the first byte's low four bits, or,
/// in the extended form a heap ID longer than 18 bytes uses, those bits and
/// the next byte as a 12-bit number.
fn tiny_object(id: &[u8]) -> Result<Vec<u8>, FieldglassError> {
    let (length, start) = if id.len() <= 18 {
        (usize::from(id[0] & 0x0F) + 1, 1)
    } else {
        let high = usize::from(id[0] & 0x0F);
        let low = usize::from(
            *id.get(1)
                .ok_or_else(|| FieldglassError::Parse("truncated tiny heap ID".into()))?,
        );
        ((high << 8 | low) + 1, 2)
    };
    id.get(start..start + length)
        .map(<[u8]>::to_vec)
        .ok_or_else(|| FieldglassError::Parse("tiny heap object runs past its heap ID".into()))
}

/// The records of a heap's huge-object B-tree, sorted by ID: type 1 (address,
/// length, ID) or, in a filtered heap, type 2 (address, length, filter mask,
/// de-filtered size, ID).
fn read_huge_records<S: ByteSource + ?Sized>(
    source: &S,
    addr: u64,
    (osize, lsize): (u8, u8),
    filtered: bool,
    file: &mut ClaimedRanges,
) -> Result<Vec<HugeRecord>, FieldglassError> {
    let (o, l) = (osize as usize, lsize as usize);
    let (want_type, want_size) = if filtered {
        (2u8, o + l + 4 + l + l)
    } else {
        (1u8, o + l + l)
    };
    let layout = |t: u8, size: usize| {
        if (t, size) == (want_type, want_size) {
            Ok(())
        } else {
            Err(FieldglassError::Parse(format!(
                "huge-object B-tree is type {t} with {size}-byte records; this heap needs type \
                 {want_type} with {want_size}"
            )))
        }
    };
    let (_, raw) = btree_v2_records_in(
        source,
        addr,
        (osize, lsize),
        BTreeRole::HugeObjects,
        &layout,
        file,
    )?;
    let mut records = raw
        .iter()
        .map(|r| {
            let address = read_uint_le(r, 0, o)?;
            let length = read_uint_le(r, o, l)?;
            let (filter_mask, memory_size, id_at) = if filtered {
                (
                    read_uint_le(r, o + l, 4)? as u32,
                    read_uint_le(r, o + l + 4, l)?,
                    o + l + 4 + l,
                )
            } else {
                (0, length, o + l)
            };
            Ok(HugeRecord {
                id: read_uint_le(r, id_at, l)?,
                address,
                length,
                filter_mask,
                memory_size,
            })
        })
        .collect::<Result<Vec<_>, FieldglassError>>()?;
    records.sort_unstable_by_key(|r| r.id);
    Ok(records)
}

/// How one heap's direct blocks are read: what checking a block needs beyond
/// its place in the heap.
#[derive(Clone, Copy)]
struct DirectBlocks<'a> {
    /// The heap header's address, which each block points back to.
    heap_addr: u64,
    /// "Size of offsets".
    osize: usize,
    /// Byte width of a block's offset in the heap's address space.
    offset_bytes: usize,
    /// The heap's I/O filters, when it has any.
    filter: Option<&'a HeapFilter>,
    /// The header's flags say every direct block carries a checksum.
    checksummed: bool,
}

impl DirectBlocks<'_> {
    /// Where a direct block keeps its checksum: after the signature, version,
    /// heap header address and block offset.
    fn checksum_at(&self) -> usize {
        5 + self.osize + self.offset_bytes
    }

    /// Place the direct block at `addr`, which the doubling table names at
    /// `logical` with `size` bytes, without reading it (#2546). `stored` is
    /// its filtered size and mask, which a filtered heap states beside its
    /// address.
    ///
    /// What needs no read of the block is checked here: it lies in the file
    /// and within this reader's limits, and a block the heap will hold,
    /// filtered or checksummed, is claimed in `file`, so the blocks a heap
    /// holds are distinct bytes of the file and two entries naming one block
    /// are refused before either is read (#2403, #2518).
    fn place<S: ByteSource + ?Sized>(
        &self,
        source: &S,
        file: &mut ClaimedRanges,
        (addr, logical, size): (u64, u64, u64),
        (filtered_size, filter_mask): (u64, u32),
    ) -> Result<DirectBlock, FieldglassError> {
        if let Some(hf) = self.filter {
            place_filtered_direct_block(file, source, addr, filtered_size, filter_mask, hf, size)?;
        } else {
            // In the file before past a limit, as a filtered block is (#1017).
            block_fits_file(source, addr, size)?;
            if self.checksummed {
                if size > MAX_FILTERED_DIRECT_BLOCK_SIZE {
                    return Err(past_limit(
                        "bytes in one checksummed HDF5 heap block",
                        MAX_FILTERED_DIRECT_BLOCK_SIZE,
                    ));
                }
                file.claim(addr, size, "fractal-heap direct block")?;
            }
        }
        Ok(DirectBlock {
            logical,
            size,
            addr,
            state: BlockState::Unread {
                filtered_size,
                filter_mask,
            },
        })
    }

    /// Read and check `block` if it has not been yet, and say where its
    /// objects are.
    ///
    /// A checksummed block is read whole and checked before any object is
    /// taken from it, then kept, so its objects cost no read of their own
    /// (#2518); a filtered block is read and decoded, then kept. Either is
    /// charged to `held` before it is read, and the charge stands only if
    /// it is kept (#2584). An unfiltered block without a checksum stays in
    /// the file: its signature, back-pointer and offset are checked, and
    /// each object is read from there.
    ///
    /// A refusal from the block's own bytes is kept and given again; a
    /// failed read of the source leaves the block to be tried again.
    fn load<'b, S: ByteSource + ?Sized>(
        &self,
        source: &S,
        held: &mut HeldBytes,
        block: &'b mut DirectBlock,
    ) -> Result<Loaded<'b>, FieldglassError> {
        if let BlockState::Unread {
            filtered_size,
            filter_mask,
        } = block.state
        {
            let mut charged = *held;
            match self.check(source, &mut charged, block, (filtered_size, filter_mask)) {
                Ok(state) => {
                    *held = charged;
                    block.state = state;
                }
                Err(err) => {
                    if let Some(refusal) = Refusal::of(&err) {
                        block.state = BlockState::Refused(refusal);
                    }
                    return Err(err);
                }
            }
        }
        match &block.state {
            BlockState::InFile => Ok(Loaded::InFile(block.addr)),
            BlockState::Held(image) => Ok(Loaded::Held(image)),
            BlockState::Refused(refusal) => Err(refusal.error()),
            BlockState::Unread { .. } => Err(FieldglassError::Parse(
                "fractal-heap direct block was not read".into(),
            )),
        }
    }

    /// Read and check the unread `block`: what [`Self::load`] keeps of it.
    fn check<S: ByteSource + ?Sized>(
        &self,
        source: &S,
        held: &mut HeldBytes,
        block: &DirectBlock,
        stored: (u64, u32),
    ) -> Result<BlockState, FieldglassError> {
        let (addr, logical, size) = (block.addr, block.logical, block.size);
        if let Some(hf) = self.filter {
            return Ok(BlockState::Held(decode_filtered_direct_block(
                source,
                held,
                addr,
                stored,
                &hf.pipeline,
                self,
                logical,
                size,
            )?));
        }
        if !self.checksummed {
            validate_direct_block(source, addr, self, logical, Ok(()))?;
            return Ok(BlockState::InFile);
        }
        held.charge(size)?;
        // In range: checked against the 64 MiB cap when it was placed.
        let mut image = read_in_file(source, addr, size as usize, || {
            FieldglassError::Parse("fractal-heap direct block runs past end of file".into())
        })?
        .into_owned();
        let checksum = verify_direct_block_checksum(&mut image, self.checksum_at());
        validate_direct_block(&image, 0, self, logical, checksum)?;
        Ok(BlockState::Held(image))
    }
}

/// Where a read direct block's objects are: in the file from the block's
/// address, or in the image the heap holds.
enum Loaded<'b> {
    InFile(u64),
    Held(&'b [u8]),
}

/// Verify a direct block's checksum, which covers the whole block with its
/// own four bytes at `at` read as zero (libhdf5
/// `H5HF__cache_dblock_verify_chksum`). `image` is left as it was.
fn verify_direct_block_checksum(image: &mut [u8], at: usize) -> Result<(), FieldglassError> {
    let stored = read_uint_le(image, at, 4)? as u32;
    image[at..at + 4].fill(0);
    let computed = checksum_lookup3(image);
    image[at..at + 4].copy_from_slice(&stored.to_le_bytes());
    if stored != computed {
        return Err(FieldglassError::Parse(format!(
            "fractal heap direct block checksum mismatch (stored {stored:#010x}, computed \
             {computed:#010x})"
        )));
    }
    Ok(())
}

/// Confirm a direct block: the address lands on an `FHDB` signature whose
/// back-pointer is the owning heap header, and whose Block Offset is the place
/// in the heap's address space the doubling table names it at. A cheap guard
/// against mis-parsing the variable-width header, and the check an indirect
/// block already gets: without it every entry of a table could name one
/// filtered direct block and decode it once per entry (#888).
///
/// `checksum` is the block's checksum result, or `Ok` for a heap that keeps
/// none. It waits for the signature and version, whose errors say more, and
/// comes before the fields it covers (#2518).
fn validate_direct_block<S: ByteSource + ?Sized>(
    source: &S,
    block_addr: u64,
    blocks_of: &DirectBlocks,
    block_offset: u64,
    checksum: Result<(), FieldglassError>,
) -> Result<(), FieldglassError> {
    let mut block = FileCursor::at(source, block_addr)?;
    block.tag(SIG_FRACTAL_DIRECT)?;
    block.version("fractal heap direct block", 0, 0)?;
    checksum?;
    if block.uint(blocks_of.osize)? != blocks_of.heap_addr {
        return Err(FieldglassError::Parse(
            "fractal-heap direct block back-pointer mismatch".into(),
        ));
    }
    if block.uint(blocks_of.offset_bytes)? != block_offset {
        return Err(FieldglassError::Parse(
            "fractal-heap direct block offset mismatch".into(),
        ));
    }
    Ok(())
}

/// Place one I/O-filtered direct block of `logical_size` bytes, stored in
/// `filtered_size` at `block_addr`, without reading it (#2546).
///
/// The stored block is claimed in `file`, the file ranges the listing has
/// read, here, before it is read or decoded (#2403). A valid heap stores
/// each block once, so a second heap, or a second entry, naming it is
/// refused before any decode rather than after: a listing leaves out the
/// object whose heap that is and goes on, and would otherwise decode the
/// block once per object.
fn place_filtered_direct_block<S: ByteSource + ?Sized>(
    file: &mut ClaimedRanges,
    source: &S,
    block_addr: u64,
    filtered_size: u64,
    filter_mask: u32,
    hf: &HeapFilter,
    logical_size: u64,
) -> Result<(), FieldglassError> {
    check_filtered_block(logical_size, MAX_FILTERED_DIRECT_BLOCK_SIZE)?;
    // The stored block lies in the file before its size meets the cap, so
    // one past the end of a buffer is corrupt, not too large (#1017), as an
    // unfiltered block is checked by `block_fits_file`.
    within_file(source, block_addr, filtered_size, "filtered direct block")?;
    file.claim(block_addr, filtered_size, "filtered direct block")?;
    // The stored size may pass the decoded cap by what the pipeline adds to
    // a block of the logical size: fletcher32's checksum, deflate's framing
    // (#1016). Both sizes stay `u64` to the cap, so a 32-bit target refuses a
    // size past it as too large, as a 64-bit one does, not as one that does
    // not fit `usize` (#997).
    check_filtered_block(
        filtered_size,
        hf.pipeline
            .stored_limit(filter_mask, logical_size, MAX_FILTERED_DIRECT_BLOCK_SIZE),
    )
}

/// Read and decompress one I/O-filtered direct block, placed by
/// [`place_filtered_direct_block`]. `filtered_size` is the block's on-disk
/// byte count; reversing the pipeline (the heap's blocks are opaque byte
/// streams, so element size is 1) yields the full block image, which must
/// equal the block's `logical_size` and carry the `FHDB` signature and a
/// back-pointer to the owning heap header — both checked here so a mis-decode
/// surfaces as a clean error rather than feeding bad object bytes downstream.
/// A checksummed heap's checksum covers the decoded image, not the stored
/// bytes, as libhdf5 computes it.
///
/// Its decoded size is charged to `held`, the bytes the heap holds, before
/// the stored block is read (#2584).
#[allow(clippy::too_many_arguments)]
fn decode_filtered_direct_block<S: ByteSource + ?Sized>(
    source: &S,
    held: &mut HeldBytes,
    block_addr: u64,
    (filtered_size, filter_mask): (u64, u32),
    pipeline: &FilterPipeline,
    blocks_of: &DirectBlocks,
    block_offset: u64,
    logical_size: u64,
) -> Result<Vec<u8>, FieldglassError> {
    held.charge(logical_size)?;
    // In range: both sizes were checked against the 64 MiB cap when the
    // block was placed.
    let filtered_size = usize::try_from(filtered_size)
        .map_err(|_| FieldglassError::Parse("implausible filtered direct block size".into()))?;
    let stored = read_in_file(source, block_addr, filtered_size, || {
        FieldglassError::Parse("filtered direct block runs past end of file".into())
    })?;
    let expected = usize::try_from(logical_size)
        .map_err(|_| FieldglassError::Parse("implausible filtered direct block size".into()))?;
    let mut image = pipeline.reverse(stored.into_owned(), filter_mask, 1, expected)?;
    if image.len() as u64 != logical_size {
        return Err(FieldglassError::Parse(
            "filtered direct block decoded to the wrong size".into(),
        ));
    }
    // The decompressed image is a normal direct block at offset 0, so the same
    // signature + heap back-pointer check the unfiltered path runs applies.
    let checksum = if blocks_of.checksummed {
        verify_direct_block_checksum(&mut image, blocks_of.checksum_at())
    } else {
        Ok(())
    };
    validate_direct_block(&image, 0, blocks_of, block_offset, checksum)?;
    Ok(image)
}

/// Block size for row `r` of the doubling table: rows 0 and 1 share the starting
/// size, and it doubles every row after that.
fn row_block_size(starting: u64, row: usize) -> u64 {
    if row <= 1 {
        starting
    } else {
        starting.saturating_mul(1u64 << (row - 1).min(63))
    }
}

/// The doubling-table geometry shared by every indirect block in one heap. It
/// fixes which rows hold direct blocks versus child indirect blocks, and how
/// many rows a child indirect block of a given size has.
struct DoublingTable {
    /// "Size of offsets" — the byte width of a block address.
    osize: usize,
    /// Byte width of the per-block "offset in the heap address space" field.
    offset_bytes: usize,
    /// Columns per row of the doubling table.
    table_width: usize,
    /// Block size of rows 0 and 1; every later row doubles it.
    starting_block_size: u64,
    /// Rows below this index hold direct blocks; rows at or beyond hold child
    /// indirect block pointers. `(log2(max_direct) - log2(starting)) + 2`,
    /// matching the format's `max_dblock_rows`.
    max_direct_rows: usize,
    /// `log2(starting) + log2(width)`: a child indirect block representing a
    /// doubling-table block of size `S` has `log2(S) - first_row_bits + 1` rows.
    first_row_bits: u32,
}

impl DoublingTable {
    fn new(
        osize: usize,
        offset_bytes: usize,
        table_width: usize,
        starting_block_size: u64,
        max_direct_block_size: u64,
    ) -> Result<Self, FieldglassError> {
        if table_width == 0 {
            return Err(FieldglassError::Parse(
                "implausible heap table width".into(),
            ));
        }
        // A width that is a power of two is valid at any size; one past this
        // reader's limit is refused as that (#2489), and one that is not a
        // power of two below.
        if table_width > MAX_HEAP_TABLE_WIDTH && table_width.is_power_of_two() {
            return Err(past_limit(
                "columns in one HDF5 fractal heap's doubling table",
                MAX_HEAP_TABLE_WIDTH as u64,
            ));
        }
        // The format requires these three to be powers of two; the bit math below
        // (and the row-size doubling) depends on it, so reject anything else
        // rather than compute a bogus geometry.
        if !starting_block_size.is_power_of_two()
            || !max_direct_block_size.is_power_of_two()
            || !table_width.is_power_of_two()
        {
            return Err(FieldglassError::Parse(
                "fractal-heap block sizes and table width must be powers of two".into(),
            ));
        }
        if max_direct_block_size < starting_block_size {
            return Err(FieldglassError::Parse(
                "fractal-heap max direct block smaller than starting block".into(),
            ));
        }
        let start_bits = starting_block_size.ilog2();
        let max_direct_rows = (max_direct_block_size.ilog2() - start_bits) as usize + 2;
        let first_row_bits = start_bits + (table_width as u64).ilog2();
        Ok(Self {
            osize,
            offset_bytes,
            table_width,
            starting_block_size,
            max_direct_rows,
            first_row_bits,
        })
    }

    /// Number of rows in an indirect block that represents a doubling-table block
    /// of `size` bytes: `log2(size) - first_row_bits + 1` (libhdf5's
    /// `H5HF_dtable_size_to_rows`). `size` is a power-of-two row block size.
    fn indirect_block_rows(&self, size: u64) -> Result<usize, FieldglassError> {
        let rows = (size.ilog2() as i64) - (self.first_row_bits as i64) + 1;
        usize::try_from(rows)
            .ok()
            .filter(|&n| (1..=MAX_HEAP_ROWS).contains(&n))
            .ok_or_else(|| {
                FieldglassError::Parse("implausible child indirect block row count".into())
            })
    }
}

/// Collect the direct blocks under one indirect block (the root or a child),
/// recursing into the child indirect blocks that the rows beyond `max_direct_rows`
/// point to. An indirect block stores its `K` direct-block addresses (the first
/// `min(nrows, max_direct_rows)` rows) ahead of its `N` child-indirect addresses
/// (the rows beyond), so a single row-major pass reads them in file order.
///
/// When `filter` is set the heap is I/O-filtered: each *direct*-block entry
/// carries its filtered (on-disk) size and filter mask right after its address
/// (for every slot, allocated or not), and the block bytes are decompressed
/// before use. Child-indirect entries are unfiltered and carry no such prefix.
#[allow(clippy::too_many_arguments)]
fn walk_indirect<S: ByteSource + ?Sized>(
    source: &S,
    dtable: &DoublingTable,
    blocks_of: DirectBlocks,
    indirect_addr: u64,
    block_offset: u64,
    nrows: usize,
    depth: usize,
    entries_read: &mut usize,
    (blocks, file): (&mut Vec<DirectBlock>, &mut ClaimedRanges),
) -> Result<(), FieldglassError> {
    if depth > MAX_HEAP_INDIRECT_DEPTH {
        return Err(past_limit(
            "levels of indirect blocks in one HDF5 fractal heap",
            MAX_HEAP_INDIRECT_DEPTH as u64,
        ));
    }
    if nrows == 0 || nrows > MAX_HEAP_ROWS {
        return Err(FieldglassError::Parse(
            "implausible fractal-heap row count".into(),
        ));
    }

    let osize = dtable.osize;
    let filter = blocks_of.filter;
    let heap_addr = blocks_of.heap_addr;
    let mut cur = FileCursor::at(source, indirect_addr)?;
    // The checksum follows the entries: `width` per row, a direct block's
    // address (and, filtered, its stored size and mask) in the first
    // `max_direct_rows` rows and a child indirect block's address in the rest
    // (libhdf5 `H5HF_MAN_INDIRECT_SIZE`). It covers them all, so it is checked
    // before any is followed (#2518). `nrows` is at most 64 and the width at
    // most 1,024, so this is bounded; the peek fills the window the entries
    // are read from, so it costs no read of its own.
    let direct_rows = nrows.min(dtable.max_direct_rows);
    let direct_entry = osize + filter.map_or(0, |hf| hf.lsize + 4);
    let checksum_at = 5
        + osize
        + dtable.offset_bytes
        + dtable.table_width * (direct_rows * direct_entry + (nrows - direct_rows) * osize);
    let checksum = {
        let image = cur.peek_up_to(checksum_at + 4)?;
        verify_lookup3(image, checksum_at, "fractal heap indirect block")
    };
    cur.tag(SIG_FRACTAL_INDIRECT)?;
    cur.version("fractal heap indirect block", 0, 0)?;
    checksum?;
    if cur.uint(osize)? != heap_addr {
        return Err(FieldglassError::Parse(
            "fractal-heap indirect block back-pointer mismatch".into(),
        ));
    }
    // This block's own offset in the heap address space must match the offset the
    // parent's doubling-table walk arrived at; a mismatch is a corruption signal.
    if cur.uint(dtable.offset_bytes)? != block_offset {
        return Err(FieldglassError::Parse(
            "fractal-heap indirect block offset mismatch".into(),
        ));
    }

    let mut logical = block_offset;
    for row in 0..nrows {
        let size = row_block_size(dtable.starting_block_size, row);
        let is_direct = row < dtable.max_direct_rows;
        for _ in 0..dtable.table_width {
            // Tally every entry visited, direct or not: this is the total-work
            // bound that stops a crafted all-indirect heap from fanning out
            // unboundedly (the depth cap only limits a single path's length).
            *entries_read += 1;
            if *entries_read > MAX_HEAP_TABLE_ENTRIES {
                return Err(past_limit(
                    "doubling-table entries in one HDF5 fractal heap",
                    MAX_HEAP_TABLE_ENTRIES as u64,
                ));
            }
            let entry_addr = cur.uint(osize)?;
            // In a filtered heap each *direct*-block entry carries its on-disk
            // size + filter mask next to its address, for every slot (allocated
            // or not), so these fields are read before the undefined-address
            // check. Child-indirect entries are unfiltered and have no prefix.
            let (filtered_size, filter_mask) = match (is_direct, filter) {
                (true, Some(hf)) => (cur.uint(hf.lsize)?, cur.uint(4)? as u32),
                _ => (0, 0),
            };
            // An undefined address marks an unallocated table slot — skip it, but
            // still advance `logical` so later blocks keep their place in the
            // heap's linear address space.
            if !is_undefined_address(entry_addr, osize as u8) {
                if is_direct {
                    blocks.push(blocks_of.place(
                        source,
                        &mut *file,
                        (entry_addr, logical, size),
                        (filtered_size, filter_mask),
                    )?);
                } else {
                    // A child indirect block governs exactly this row's block
                    // size of the heap address space, starting at `logical`.
                    let child_rows = dtable.indirect_block_rows(size)?;
                    walk_indirect(
                        source,
                        dtable,
                        blocks_of,
                        entry_addr,
                        logical,
                        child_rows,
                        depth + 1,
                        entries_read,
                        (&mut *blocks, &mut *file),
                    )?;
                }
            }
            logical = checked_add(logical, size)?;
        }
    }
    Ok(())
}

pub(crate) fn checked_add(a: u64, b: u64) -> Result<u64, FieldglassError> {
    a.checked_add(b)
        .ok_or_else(|| FieldglassError::Parse("address arithmetic overflow".into()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use fieldglass_core::array::ArrayError;
    use fieldglass_core::bytes::ByteRange;
    use fieldglass_core::testing::{Declared, Recording};
    use std::borrow::Cow;

    /// Write `data` at `at`, then re-checksum the B-tree v2 or fractal-heap
    /// header the test images keep at offset 0, if there is one, so a test
    /// that builds or patches a header field states a valid header, as a
    /// writer would. Offset and length sizes are 8, as in every test here.
    fn put(buf: &mut Vec<u8>, at: usize, data: &[u8]) {
        if buf.len() < at + data.len() {
            buf.resize(at + data.len(), 0);
        }
        buf[at..at + data.len()].copy_from_slice(data);
        seal(buf);
    }

    /// Re-checksum the header at offset 0 of `buf` (see [`put`]), and then
    /// every node of its B-tree or every block of its heap that the header
    /// reaches, as a writer would (#2518).
    fn seal(buf: &mut Vec<u8>) {
        let (len, heap) = match buf.get(..4) {
            Some(sig) if sig == SIG_BTREE_V2_HDR => (18 + 8 + 8, false),
            Some(sig) if sig == SIG_FRACTAL_HEAP => {
                let filter = usize::from(u16::from_le_bytes([buf[7], buf[8]]));
                let len = 22 + 12 * 8 + 3 * 8 + if filter == 0 { 0 } else { 8 + 4 + filter };
                (len, true)
            }
            _ => return,
        };
        if buf.len() < len + 4 {
            buf.resize(len + 4, 0);
        }
        if heap {
            seal_heap_blocks(buf);
        } else {
            seal_btree_nodes(buf);
        }
        seal_at(buf, 0, len);
    }

    /// Store at `start + len` the lookup3 checksum of the `len` bytes at
    /// `start`, if the buffer holds them.
    fn seal_at(buf: &mut [u8], start: usize, len: usize) {
        if let Some(region) = buf.get(start..).and_then(|b| b.get(..len + 4)) {
            let sum = checksum_lookup3(&region[..len]);
            buf[start + len..start + len + 4].copy_from_slice(&sum.to_le_bytes());
        }
    }

    fn has_sig(buf: &[u8], at: usize, sig: &[u8; 4]) -> bool {
        buf.get(at..).and_then(|b| b.get(..4)) == Some(sig.as_slice())
    }

    fn le(buf: &[u8], at: usize, width: usize) -> Option<u64> {
        read_uint_le(buf, at, width).ok()
    }

    /// Seal the nodes of the B-tree whose header is at 0, leaves first.
    fn seal_btree_nodes(buf: &mut [u8]) {
        let field = |at, width| le(buf, at, width).map(|v| v as usize);
        let (Some(node_size), Some(rs), Some(depth), Some(root), Some(nrec)) = (
            field(6, 4),
            field(10, 2),
            field(12, 2),
            le(buf, 16, 8),
            field(24, 2),
        ) else {
            return;
        };
        let Ok(levels) = BTreeV2Levels::compute(node_size, rs.max(1), 8, depth as u16) else {
            return;
        };
        let mut budget = 64;
        seal_btree_node(buf, &levels, root, depth, nrec, rs, &mut budget);
    }

    fn seal_btree_node(
        buf: &mut [u8],
        levels: &BTreeV2Levels,
        addr: u64,
        level: usize,
        nrec: usize,
        rs: usize,
        budget: &mut usize,
    ) {
        let Ok(at) = usize::try_from(addr) else {
            return;
        };
        let sig = if level == 0 {
            SIG_BTREE_V2_LEAF
        } else {
            SIG_BTREE_V2_INTERNAL
        };
        if *budget == 0
            || !has_sig(buf, at, sig)
            || levels.max_nrec.get(level).is_none_or(|&m| nrec > m)
        {
            return;
        }
        *budget -= 1;
        let mut len = 6 + nrec * rs;
        if level > 0 {
            let child = level - 1;
            let count = levels.count_bytes;
            let cum = if child >= 1 {
                levels.cum_bytes[child]
            } else {
                0
            };
            for _ in 0..=nrec {
                let (Some(child_addr), Some(child_nrec)) =
                    (le(buf, at + len, 8), le(buf, at + len + 8, count))
                else {
                    return;
                };
                seal_btree_node(
                    buf,
                    levels,
                    child_addr,
                    child,
                    child_nrec as usize,
                    rs,
                    budget,
                );
                len += 8 + count + cum;
            }
        }
        seal_at(buf, at, len);
    }

    /// Seal the indirect blocks and, when the heap's flags say so, the
    /// unfiltered direct blocks of the heap whose header is at 0.
    fn seal_heap_blocks(buf: &mut [u8]) {
        let field = |at, width| le(buf, at, width);
        let (Some(filter), Some(flags), Some(width), Some(start), Some(max_direct)) = (
            field(7, 2),
            field(9, 1),
            field(110, 2),
            field(112, 8),
            field(120, 8),
        ) else {
            return;
        };
        let (Some(bits), Some(root), Some(rows)) = (field(128, 2), field(132, 8), field(140, 2))
        else {
            return;
        };
        let offset_bytes = (bits as usize).div_ceil(8);
        let Ok(dtable) = DoublingTable::new(8, offset_bytes, width as usize, start, max_direct)
        else {
            return;
        };
        let checksummed = flags & 0x02 != 0 && filter == 0;
        if rows == 0 {
            if checksummed {
                seal_direct_block(buf, root, start, offset_bytes);
            }
            return;
        }
        let mut budget = 64;
        seal_indirect_block(
            buf,
            &dtable,
            (root, rows as usize),
            (filter != 0, checksummed),
            &mut budget,
        );
    }

    fn seal_direct_block(buf: &mut [u8], addr: u64, size: u64, offset_bytes: usize) {
        let (Ok(at), Ok(size)) = (usize::try_from(addr), usize::try_from(size)) else {
            return;
        };
        let Some(image) = buf.get_mut(at..).and_then(|b| b.get_mut(..size)) else {
            return;
        };
        if !has_sig(image, 0, SIG_FRACTAL_DIRECT) {
            return;
        }
        let sum_at = 5 + 8 + offset_bytes;
        image[sum_at..sum_at + 4].fill(0);
        let sum = checksum_lookup3(image);
        image[sum_at..sum_at + 4].copy_from_slice(&sum.to_le_bytes());
    }

    fn seal_indirect_block(
        buf: &mut [u8],
        dtable: &DoublingTable,
        (addr, rows): (u64, usize),
        (filtered, checksummed): (bool, bool),
        budget: &mut usize,
    ) {
        let Ok(at) = usize::try_from(addr) else {
            return;
        };
        if *budget == 0 || !has_sig(buf, at, SIG_FRACTAL_INDIRECT) {
            return;
        }
        *budget -= 1;
        let mut len = 5 + 8 + dtable.offset_bytes;
        for row in 0..rows {
            let size = row_block_size(dtable.starting_block_size, row);
            let direct = row < dtable.max_direct_rows;
            for _ in 0..dtable.table_width {
                let Some(entry) = le(buf, at + len, 8) else {
                    return;
                };
                len += 8;
                if direct && filtered {
                    len += 8 + 4;
                }
                if is_undefined_address(entry, 8) {
                    continue;
                }
                if !direct {
                    if let Ok(child_rows) = dtable.indirect_block_rows(size) {
                        let kind = (filtered, checksummed);
                        seal_indirect_block(buf, dtable, (entry, child_rows), kind, budget);
                    }
                } else if checksummed {
                    seal_direct_block(buf, entry, size, dtable.offset_bytes);
                }
            }
        }
        seal_at(buf, at, len);
    }

    // Node size every test B-tree advertises; with the small record sizes used
    // here every count/total field is one byte wide (see `level_geometry`).
    const NODE_SIZE: usize = 512;

    /// Write a B-tree v2 header at offset 0 pointing at `root_addr`.
    fn btree_v2_header(
        buf: &mut Vec<u8>,
        btree_type: u8,
        record_size: usize,
        depth: u16,
        root_addr: u64,
        root_nrec: usize,
    ) {
        // Header: sig(4) version(1) type(1) node_size(4) record_size(2) depth(2)
        //         split/merge(2) root_addr(8) root_nrec(2) total(8) checksum(4).
        put(buf, 0, SIG_BTREE_V2_HDR);
        put(buf, 5, &[btree_type]);
        put(buf, 6, &(NODE_SIZE as u32).to_le_bytes());
        put(buf, 10, &(record_size as u16).to_le_bytes());
        put(buf, 12, &depth.to_le_bytes());
        put(buf, 16, &root_addr.to_le_bytes());
        put(buf, 24, &(root_nrec as u16).to_le_bytes());
    }

    /// A depth-0 B-tree v2 (header + a single leaf) carrying `records`.
    fn btree_v2(btree_type: u8, record_size: usize, records: &[Vec<u8>]) -> Vec<u8> {
        let leaf_addr = 0x100usize;
        // The leaf's whole node lies in the buffer, as in a file.
        let mut buf = vec![0u8; leaf_addr + NODE_SIZE];
        btree_v2_header(
            &mut buf,
            btree_type,
            record_size,
            0,
            leaf_addr as u64,
            records.len(),
        );
        write_leaf(&mut buf, leaf_addr, record_size, records);
        buf
    }

    /// Leaf node image: sig(4) version(1) type(1) then the fixed-size records.
    fn write_leaf(buf: &mut Vec<u8>, addr: usize, record_size: usize, records: &[Vec<u8>]) {
        put(buf, addr, SIG_BTREE_V2_LEAF);
        let mut p = addr + 6;
        for r in records {
            put(buf, p, r);
            p += record_size;
        }
    }

    /// Internal node image: sig(4) version(1) type(1), then all records, then
    /// `children.len()` node pointers (address + 1-byte record count + an
    /// optional 1-byte subtree total when `cum` is set).
    fn write_internal(
        buf: &mut Vec<u8>,
        addr: usize,
        record_size: usize,
        records: &[Vec<u8>],
        children: &[(u64, u8, u8)], // (address, record count, subtree total)
        cum: bool,
    ) {
        put(buf, addr, SIG_BTREE_V2_INTERNAL);
        let mut p = addr + 6;
        for r in records {
            put(buf, p, r);
            p += record_size;
        }
        for &(child_addr, child_nrec, child_total) in children {
            put(buf, p, &child_addr.to_le_bytes());
            p += 8;
            buf[p] = child_nrec;
            p += 1;
            if cum {
                buf[p] = child_total;
                p += 1;
            }
        }
    }

    /// The per-level geometry the reader derives, exposed so tests can assert it
    /// matches a hand computation and reuse it when laying out nodes.
    fn level_geometry(record_size: usize, depth: u16) -> BTreeV2Levels {
        BTreeV2Levels::compute(NODE_SIZE, record_size, 8, depth).unwrap()
    }

    #[test]
    fn reads_leaf_records() {
        let records = vec![vec![1u8; 11], vec![2u8; 11]];
        let buf = btree_v2(5, 11, &records);
        let (btype, got) =
            btree_v2_records(&buf, 0, 8, 8, BTreeRole::Links, &|_, _| Ok(())).unwrap();
        assert_eq!(btype, 5);
        assert_eq!(got, records);
    }

    #[test]
    fn count_field_byte_widths() {
        // floor(log2(max)) / 8 + 1, matching libhdf5's record-count sizing.
        assert_eq!(count_field_bytes(0), 1);
        assert_eq!(count_field_bytes(29), 1);
        assert_eq!(count_field_bytes(255), 1);
        assert_eq!(count_field_bytes(256), 2);
        assert_eq!(count_field_bytes(65_535), 2);
        assert_eq!(count_field_bytes(65_536), 3);
    }

    #[test]
    fn level_geometry_matches_hand_computation() {
        // node_size 512, record_size 200: every node holds two records and every
        // count/total field fits in one byte. Mirrors the depth-2 walk below.
        let g = level_geometry(200, 2);
        assert_eq!(g.max_nrec, vec![2, 2, 2]);
        assert_eq!(g.count_bytes, 1);
        // Leaf level carries no subtree-total field; internal levels need one.
        assert_eq!(g.cum_bytes[1], 1);
        assert_eq!(g.cum_bytes[2], 1);
    }

    #[test]
    fn record_count_width_is_the_leaf_width_at_every_level() {
        // Node size 4096 and link-name records of 11 bytes, worked through
        // libhdf5's `H5B2__hdr_init` (#2545). A leaf holds (4096 - 10) / 11 =
        // 371 records, so `max_nrec_size` is 2 bytes, and every level's pointer
        // is `H5B2_INT_POINTER_SIZE` = address 8 + that 2 + the child's
        // subtree-total width. Level 1: (4086 - 10) / (11 + 10) = 194 records,
        // which alone would fit a 1-byte count; its subtree total is
        // 195 * 371 + 194 = 72,539 (3 bytes). Level 2: (4086 - 13) / (11 + 13)
        // = 169 records, subtree total 170 * 72,539 + 169 = 12,331,799 (3
        // bytes). Sized per level, a level-2 pointer would carry a 1-byte
        // count for its level-1 child (194 fits one byte), so it would be 12
        // bytes, level 2 would hold 177, and the node's checksum would sit
        // one byte earlier per pointer.
        let g = BTreeV2Levels::compute(4096, 11, 8, 2).unwrap();
        assert_eq!(g.count_bytes, 2);
        assert_eq!(g.max_nrec, vec![371, 194, 169]);
        assert_eq!(g.cum_bytes, vec![0, 3, 3]);
    }

    #[test]
    fn walks_depth_one_btree() {
        // Root internal node with one record between two leaves. In-order result
        // is leaf0's record, the root record, then leaf1's record.
        let rs = 11;
        // Nodes a node size apart: each claims its whole declared size.
        let (leaf0, leaf1) = (0x40 + NODE_SIZE, 0x40 + 2 * NODE_SIZE);
        let mut buf = vec![0u8; 0x40 + 3 * NODE_SIZE];
        btree_v2_header(&mut buf, 8, rs, 1, 0x40, 1);
        write_internal(
            &mut buf,
            0x40,
            rs,
            &[vec![0xBB; rs]],
            &[(leaf0 as u64, 1, 0), (leaf1 as u64, 1, 0)],
            false, // children are leaves: no subtree-total field
        );
        write_leaf(&mut buf, leaf0, rs, &[vec![0xAA; rs]]);
        write_leaf(&mut buf, leaf1, rs, &[vec![0xCC; rs]]);

        let (_, got) = btree_v2_records(&buf, 0, 8, 8, BTreeRole::Links, &|_, _| Ok(())).unwrap();
        assert_eq!(got, vec![vec![0xAA; rs], vec![0xBB; rs], vec![0xCC; rs]]);
    }

    /// Two node pointers naming one leaf: the leaf is read once and the tree
    /// refused (#895). Every pointer naming the node below used to copy its
    /// records once per pointer, 4.56 GB from a 4.1 MB file.
    #[test]
    fn two_pointers_to_one_node_are_refused() {
        let rs = 11;
        let leaf = 0x40 + NODE_SIZE;
        let mut buf = vec![0u8; 0x40 + 2 * NODE_SIZE];
        btree_v2_header(&mut buf, 8, rs, 1, 0x40, 1);
        write_internal(
            &mut buf,
            0x40,
            rs,
            &[vec![0xBB; rs]],
            &[(leaf as u64, 1, 0), (leaf as u64, 1, 0)],
            false,
        );
        write_leaf(&mut buf, leaf, rs, &[vec![0xAA; rs]]);
        let source = fieldglass_core::testing::Recording::new(buf.as_slice());
        let err = btree_v2_records(&source, 0, 8, 8, BTreeRole::Links, &|_, _| Ok(()))
            .expect_err("shared node");
        assert!(
            err.to_string().contains("overlaps one already read"),
            "{err}"
        );
        let reads = source
            .reads()
            .iter()
            .filter(|r| r.start == leaf as u64)
            .count();
        assert_eq!(reads, 1, "the leaf is read once");
    }

    /// The caller's record layout is checked against the header before any
    /// node is read.
    #[test]
    fn a_record_size_the_layout_refuses_reads_no_node() {
        let buf = btree_v2(5, 64, &[vec![0x11; 64]]);
        let source = fieldglass_core::testing::Recording::new(buf.as_slice());
        let layout = |t: u8, size: usize| {
            if (t, size) == (5, 11) {
                Ok(())
            } else {
                Err(FieldglassError::Parse(format!(
                    "type {t} record of {size} bytes"
                )))
            }
        };
        let err = btree_v2_records(&source, 0, 8, 8, BTreeRole::Links, &layout)
            .expect_err("64 is not 11");
        assert!(
            err.to_string().contains("type 5 record of 64 bytes"),
            "{err}"
        );
        let past_header = source.reads().iter().filter(|r| r.start >= 0x40).count();
        assert_eq!(past_header, 0, "no node is read");
    }

    /// One tree read twice in one listing: in the same role it is a store two
    /// objects share; in a role whose type check refuses it, or in another
    /// role at all, it is corrupt (#1005). The type is checked before the
    /// claim, so a refused type is never reported as shared.
    #[test]
    fn a_tree_read_again_is_shared_only_in_the_same_role() {
        let buf = btree_v2(1, 24, &[vec![0x11; 24]]);
        let any = |_: u8, _: usize| Ok(());
        let attributes = |t: u8, _: usize| {
            if t == 8 {
                Ok(())
            } else {
                Err(FieldglassError::Parse(format!(
                    "B-tree v2 type {t} is not one the format uses for attributes (8 or 9)"
                )))
            }
        };
        let read = |role,
                    layout: &dyn Fn(u8, usize) -> Result<(), FieldglassError>,
                    c: &mut ClaimedRanges| {
            btree_v2_records_in(&buf, 0, (8, 8), role, layout, c)
        };

        let mut claimed = ClaimedRanges::default();
        read(BTreeRole::HugeObjects, &any, &mut claimed).expect("first read");
        let err = read(BTreeRole::HugeObjects, &any, &mut claimed).unwrap_err();
        assert!(
            matches!(
                err,
                FieldglassError::Array(ArrayError::SharedStorage { what: DENSE_STORE })
            ),
            "{err:?}"
        );
        // A role that refuses the type: refused on the type, not the claim.
        let err = read(BTreeRole::Attributes, &attributes, &mut claimed).unwrap_err();
        assert!(
            err.to_string()
                .contains("type 1 is not one the format uses for attributes"),
            "{err:?}"
        );
        // A role whose check passes it: the claim's role refuses it.
        let err = read(BTreeRole::Links, &any, &mut claimed).unwrap_err();
        assert!(
            matches!(&err, FieldglassError::Parse(m) if m.contains("link index")),
            "{err:?}"
        );
    }

    #[test]
    fn walks_depth_two_btree() {
        // Three levels, two records per node, exercising the subtree-total field
        // on the internal-to-internal pointers. Records are tagged with their
        // in-order rank so the flattened output must come back 0,1,2,…,8.
        let rs = 200;
        let rec = |n: u8| vec![n; rs];
        let (lo, mid_l, mid_r, root) = (0x1000usize, 0x400usize, 0x800usize, 0x40usize);
        let leaves = [lo, lo + 0x200, lo + 0x400]; // under mid_l
        let leaves_r = [lo + 0x600, lo + 0x800, lo + 0xA00]; // under mid_r
        let mut buf = vec![0u8; 0x2000];
        btree_v2_header(&mut buf, 8, rs, 2, root as u64, 1);
        // Root: record #5 between the two internal children.
        write_internal(
            &mut buf,
            root,
            rs,
            &[rec(5)],
            // Child record counts must match each subtree node; totals (5 and 3
            // records) are read past but not used.
            &[(mid_l as u64, 2, 5), (mid_r as u64, 1, 3)],
            true,
        );
        // Left internal: records #1, #3 between three leaves (#0, #2, #4).
        write_internal(
            &mut buf,
            mid_l,
            rs,
            &[rec(1), rec(3)],
            &[
                (leaves[0] as u64, 1, 0),
                (leaves[1] as u64, 1, 0),
                (leaves[2] as u64, 1, 0),
            ],
            false,
        );
        // Right internal: records #7 between two leaves (#6, #8).
        write_internal(
            &mut buf,
            mid_r,
            rs,
            &[rec(7)],
            &[(leaves_r[0] as u64, 1, 0), (leaves_r[1] as u64, 1, 0)],
            false,
        );
        write_leaf(&mut buf, leaves[0], rs, &[rec(0)]);
        write_leaf(&mut buf, leaves[1], rs, &[rec(2)]);
        write_leaf(&mut buf, leaves[2], rs, &[rec(4)]);
        write_leaf(&mut buf, leaves_r[0], rs, &[rec(6)]);
        write_leaf(&mut buf, leaves_r[1], rs, &[rec(8)]);

        let (_, got) = btree_v2_records(&buf, 0, 8, 8, BTreeRole::Links, &|_, _| Ok(())).unwrap();
        assert_eq!(got, (0u8..9).map(rec).collect::<Vec<_>>());
    }

    /// Whether `got` is the [`past_limit`] refusal for `what` at `limit`.
    fn is_limit<T>(got: &Result<T, FieldglassError>, what: &str, limit: u64) -> bool {
        matches!(
            got,
            Err(FieldglassError::Array(ArrayError::ListingMayBeTooLarge { what: w, limit: l, .. }))
                if *w == what && *l == limit
        )
    }

    /// A depth past the 32 levels this reader walks is its limit, not damage:
    /// the format states the depth in two bytes (#2489). 32 itself is walked.
    #[test]
    fn a_depth_past_this_readers_limit_is_a_limit() {
        const WHAT: &str = "levels in one HDF5 version-2 B-tree";
        for depth in [33u16, 1000] {
            let mut buf = btree_v2(5, 11, &[]);
            put(&mut buf, 12, &depth.to_le_bytes());
            let got = btree_v2_records(&buf, 0, 8, 8, BTreeRole::Links, &|_, _| Ok(()));
            assert!(is_limit(&got, WHAT, 32), "{depth}: {:?}", got.err());
        }
        let mut buf = btree_v2(5, 11, &[]);
        put(&mut buf, 12, &32u16.to_le_bytes());
        let got = btree_v2_records(&buf, 0, 8, 8, BTreeRole::Links, &|_, _| Ok(()));
        assert!(!is_limit(&got, WHAT, 32), "{:?}", got.err());
    }

    /// Records past the 1,048,576 this reader gathers from one tree are its
    /// limit (#2489): twelve leaves of 95,000 records each under one root, in
    /// nodes of 1 MiB. Eleven leaves are read; the twelfth would pass it.
    #[test]
    fn records_past_this_readers_limit_are_a_limit() {
        const MIB: usize = 1 << 20;
        const PER_LEAF: usize = 95_000;
        const LEAVES: usize = 12;
        // Eleven full leaves and the root's eleven records leave this many
        // for the last leaf before the tree holds exactly the limit.
        const LAST: usize = MAX_BTREE_V2_RECORDS - (LEAVES - 1) * (PER_LEAF + 1);
        fn tree(last: usize) -> Vec<u8> {
            let rs = 11;
            let mut buf = vec![0u8; (2 + LEAVES) * MIB];
            btree_v2_header(&mut buf, 5, rs, 1, MIB as u64, LEAVES - 1);
            put(&mut buf, 6, &(MIB as u32).to_le_bytes());
            put(&mut buf, MIB, SIG_BTREE_V2_INTERNAL);
            // Root records, then one pointer per leaf: an address and a
            // three-byte record count.
            let mut p = MIB + 6 + (LEAVES - 1) * rs;
            for i in 0..LEAVES {
                let leaf = (2 + i) * MIB;
                let records = if i + 1 == LEAVES { last } else { PER_LEAF };
                put(&mut buf, p, &(leaf as u64).to_le_bytes());
                put(&mut buf, p + 8, &(records as u32).to_le_bytes()[..3]);
                p += 11;
                put(&mut buf, leaf, SIG_BTREE_V2_LEAF);
            }
            buf
        }
        let (_, got) = btree_v2_records(&tree(LAST), 0, 8, 8, BTreeRole::Links, &|_, _| Ok(()))
            .expect("a tree of exactly the limit is read");
        assert_eq!(got.len(), MAX_BTREE_V2_RECORDS);
        let got = btree_v2_records(&tree(LAST + 1), 0, 8, 8, BTreeRole::Links, &|_, _| Ok(()));
        assert!(
            is_limit(&got, "records in one HDF5 version-2 B-tree", 1 << 20),
            "{:?}",
            got.err()
        );
    }

    #[test]
    fn leaf_records_past_eof_error_without_panic() {
        let mut buf = btree_v2(5, 11, &[]);
        // Claim 1000 records but supply none.
        put(&mut buf, 24, &1000u16.to_le_bytes());
        assert!(btree_v2_records(&buf, 0, 8, 8, BTreeRole::Links, &|_, _| Ok(())).is_err());
    }

    /// A node size past the 1 MiB this reader holds is its limit, not
    /// damage: the format states it in four bytes (#2489). 1 MiB itself is
    /// read. A root node that runs past the end of the file is damage,
    /// whatever its size, as libhdf5 has it ("addr overflow").
    #[test]
    fn a_node_size_past_this_readers_limit_is_a_limit() {
        const WHAT: &str = "bytes in one HDF5 version-2 B-tree node";
        let tree = |size: u32, room: usize| {
            let mut buf = btree_v2(5, 11, &[]);
            put(&mut buf, 6, &size.to_le_bytes());
            buf.resize(0x100 + room, 0);
            btree_v2_records(&buf, 0, 8, 8, BTreeRole::Links, &|_, _| Ok(()))
        };
        let past = (1u32 << 20) + 1;
        let got = tree(past, past as usize);
        assert!(is_limit(&got, WHAT, 1 << 20), "{:?}", got.err());
        let got = tree(1 << 20, 1 << 20);
        assert!(got.is_ok(), "{:?}", got.err());
        for (size, room) in [(past, past as usize - 1), (u32::MAX, 0x100)] {
            let err = tree(size, room).unwrap_err();
            assert_eq!(
                err.to_string(),
                "parse error: B-tree v2 root node runs past end of file",
                "{size}"
            );
        }
    }

    /// A B-tree v2 header whose node size or depth reads past a limit but
    /// whose checksum does not match is damage, as libhdf5 has it
    /// ("incorrect metadata checksum"), not a tree past this reader's
    /// limits: the checksum is checked before the limits (#2489). The same
    /// header re-checksummed is the limit.
    #[test]
    fn a_header_past_a_limit_that_fails_its_checksum_is_damage() {
        let past = (1u32 << 20) + 1;
        for (at, field) in [
            (6, past.to_le_bytes().to_vec()),
            (12, 33u16.to_le_bytes().to_vec()),
        ] {
            let mut buf = btree_v2(5, 11, &[]);
            buf.resize(0x100 + past as usize, 0);
            let sealed = {
                let mut b = buf.clone();
                put(&mut b, at, &field);
                b
            };
            let got = btree_v2_records(&sealed, 0, 8, 8, BTreeRole::Links, &|_, _| Ok(()));
            assert!(
                matches!(&got, Err(e) if limit_of(e).is_some()),
                "{at}: {:?}",
                got.err()
            );
            buf[at..at + field.len()].copy_from_slice(&field);
            let err =
                btree_v2_records(&buf, 0, 8, 8, BTreeRole::Links, &|_, _| Ok(())).unwrap_err();
            assert!(
                matches!(&err, FieldglassError::Parse(m) if m.starts_with("B-tree v2 header checksum mismatch")),
                "{at}: {err:?}"
            );
        }
        let mut heap = frhp_indirect();
        let sealed = {
            let mut b = heap.clone();
            put(&mut b, 110, &2048u16.to_le_bytes());
            b
        };
        let got = FractalHeap::parse(&sealed, HEAP_ADDR, 8, 8, &mut ClaimedRanges::default());
        assert!(
            is_limit(
                &got,
                "columns in one HDF5 fractal heap's doubling table",
                1024
            ),
            "{:?}",
            got.err()
        );
        heap[110..112].copy_from_slice(&2048u16.to_le_bytes());
        let err = FractalHeap::parse(&heap, HEAP_ADDR, 8, 8, &mut ClaimedRanges::default())
            .err()
            .expect("a stale checksum is refused");
        assert!(
            matches!(&err, FieldglassError::Parse(m) if m.starts_with("fractal heap header checksum mismatch")),
            "{err:?}"
        );
    }

    /// An empty B-tree v2, with no root node, holds no records, whatever node
    /// size it states: no node is read, so none is past a limit.
    #[test]
    fn an_empty_tree_past_the_node_limit_is_empty() {
        let mut buf = btree_v2(5, 11, &[]);
        put(&mut buf, 16, &u64::MAX.to_le_bytes());
        put(&mut buf, 6, &((1u32 << 20) + 1).to_le_bytes());
        let (_, records) =
            btree_v2_records(&buf, 0, 8, 8, BTreeRole::Links, &|_, _| Ok(())).expect("empty");
        assert!(records.is_empty());
    }

    #[test]
    fn deep_geometry_saturates_without_overflow_panic() {
        // A large (but in-range) node with single-byte records and the deepest
        // allowed tree makes the subtree-total counts explode past u64; the
        // recurrence must saturate rather than overflow-panic in debug builds.
        let g = BTreeV2Levels::compute(MAX_BTREE_V2_NODE_SIZE, 1, 8, MAX_BTREE_V2_DEPTH).unwrap();
        // The deepest level's total field saturates to the 8-byte ceiling.
        assert_eq!(*g.cum_bytes.last().unwrap(), 8);
    }

    #[test]
    fn doubling_table_row_sizes() {
        // Rows 0 and 1 share the starting size; it doubles thereafter.
        assert_eq!(row_block_size(64, 0), 64);
        assert_eq!(row_block_size(64, 1), 64);
        assert_eq!(row_block_size(64, 2), 128);
        assert_eq!(row_block_size(64, 3), 256);
        assert_eq!(row_block_size(512, 5), 512 * 16);
    }

    // Heap geometry shared by the indirect-root fixture below (offset/length
    // sizes of 8, a 16-bit heap address space, table width 2, 64-byte blocks).
    const HEAP_ADDR: u64 = 0;
    const INDIRECT_ADDR: u64 = 0x100;
    const BLOCK0_ADDR: u64 = 0x200;
    const BLOCK1_ADDR: u64 = 0x300;
    const BLOCK_PREFIX: usize = 4 + 1 + 8 + 2; // FHDB sig + ver + heap addr + block offset

    /// A minimal fractal heap whose root is an *indirect* block: one row of two
    /// 64-byte direct blocks (`cur_rows = 1`, `table_width = 2`). Heap IDs are
    /// `flags(1) + offset(2) + length(2)`.
    fn frhp_indirect() -> Vec<u8> {
        let mut buf = vec![0u8; 0x400];
        // --- FRHP header ---
        put(&mut buf, 0, SIG_FRACTAL_HEAP);
        put(&mut buf, 5, &5u16.to_le_bytes()); // heap_id_len
        // io_filter_len(7)=0, flags(9)=0, max_managed(10..14)=0,
        // stats block 14..110 (l*10 + o*2 = 96), all zero.
        put(&mut buf, 110, &2u16.to_le_bytes()); // table_width
        put(&mut buf, 112, &64u64.to_le_bytes()); // starting_block_size
        put(&mut buf, 120, &65536u64.to_le_bytes()); // max_direct_block_size
        put(&mut buf, 128, &16u16.to_le_bytes()); // max_heap_size bits -> offset_bytes = 2
        // starting_rows(130)=0
        put(&mut buf, 132, &INDIRECT_ADDR.to_le_bytes()); // root_block_addr
        put(&mut buf, 140, &1u16.to_le_bytes()); // cur_rows

        // --- FHIB root indirect block: 2 direct-block addresses ---
        put(&mut buf, 0x100, SIG_FRACTAL_INDIRECT);
        put(&mut buf, 0x100 + 5, &HEAP_ADDR.to_le_bytes()); // heap header back-pointer
        // block offset (offset_bytes = 2) at 0x100+13 stays 0.
        put(&mut buf, 0x100 + 15, &BLOCK0_ADDR.to_le_bytes());
        put(&mut buf, 0x100 + 15 + 8, &BLOCK1_ADDR.to_le_bytes());

        // --- two FHDB direct blocks, each pointing back at the heap header
        // and stating its own heap offset (0 and 64) ---
        for (addr, offset) in [(BLOCK0_ADDR, 0u16), (BLOCK1_ADDR, 64)] {
            let a = addr as usize;
            put(&mut buf, a, SIG_FRACTAL_DIRECT);
            put(&mut buf, a + 5, &HEAP_ADDR.to_le_bytes());
            put(&mut buf, a + 13, &offset.to_le_bytes());
        }
        buf
    }

    /// Two table entries naming one direct block: the block states one heap
    /// offset, so an object taken through the entry at the other is refused
    /// rather than read from the block at a second place (#888). The block
    /// is checked when an object is first taken through each entry (#2546),
    /// so the entry that agrees with the block still reads.
    #[test]
    fn a_direct_block_named_at_a_second_offset_is_refused() {
        let mut buf = frhp_indirect();
        put(&mut buf, 0x100 + 15 + 8, &BLOCK0_ADDR.to_le_bytes());
        let mut heap = FractalHeap::parse(&buf, HEAP_ADDR, 8, 8, &mut ClaimedRanges::default())
            .expect("no direct block is read by the parse");
        let mut file = ClaimedRanges::default();
        let mut reads = HeapReads::new(&mut file);
        let err = heap
            .object(&buf, &managed_id(64 + BLOCK_PREFIX as u64, 4), &mut reads)
            .expect_err("the second entry is at offset 64, the block says 0");
        assert!(
            err.to_string().contains("direct block offset mismatch"),
            "{err}"
        );
        heap.object(&buf, &managed_id(BLOCK_PREFIX as u64, 4), &mut reads)
            .expect("the entry at offset 0 agrees with the block");
    }

    /// A managed object must end inside its direct block (#900): an
    /// unfiltered block was read from the object's start for its full stated
    /// length, bounded only by the end of the file. Nothing past the block is
    /// read.
    #[test]
    fn a_managed_object_past_its_block_is_refused() {
        let buf = frhp_indirect();
        let source = fieldglass_core::testing::Recording::new(buf.as_slice());
        let mut heap =
            FractalHeap::parse(&source, HEAP_ADDR, 8, 8, &mut ClaimedRanges::default()).unwrap();
        let mut id = vec![0u8];
        id.extend_from_slice(&(64u16 + BLOCK_PREFIX as u16).to_le_bytes());
        id.extend_from_slice(&100u16.to_le_bytes()); // past the 64-byte block
        let err = heap
            .object(
                &source,
                &id,
                &mut HeapReads::new(&mut ClaimedRanges::default()),
            )
            .unwrap_err();
        assert!(
            err.to_string().contains("past end of direct block"),
            "{err}"
        );
        let past = source
            .reads()
            .iter()
            .filter(|r| r.start + r.len > BLOCK1_ADDR + 64)
            .count();
        assert_eq!(past, 0, "nothing past the block is read");
    }

    /// A fractal-heap ID's version is two bits, and only 0 is defined (III.G),
    /// so 1 to 3 may be a newer edition: `unsupported`, not damage (#1061).
    #[test]
    fn a_heap_id_version_above_zero_is_unsupported() {
        let buf = frhp_indirect();
        let mut heap =
            FractalHeap::parse(&buf, HEAP_ADDR, 8, 8, &mut ClaimedRanges::default()).unwrap();
        for version in 1u8..=3 {
            let mut id = vec![version << 6];
            id.extend_from_slice(&(64u16 + 15).to_le_bytes());
            id.extend_from_slice(&4u16.to_le_bytes());
            let err = heap
                .object(
                    &buf,
                    &id,
                    &mut HeapReads::new(&mut ClaimedRanges::default()),
                )
                .unwrap_err();
            assert!(
                matches!(&err, FieldglassError::UnsupportedSection(m) if m.contains("newer edition")),
                "version {version}: {err:?}"
            );
        }
    }

    /// One listing reads each object once: a second ID for the same managed
    /// object, or one overlapping it, is refused (#899 review, #901).
    #[test]
    fn one_listing_reads_each_object_once() {
        let buf = frhp_indirect();
        let mut heap =
            FractalHeap::parse(&buf, HEAP_ADDR, 8, 8, &mut ClaimedRanges::default()).unwrap();
        let id = |offset: u16, len: u16| {
            let mut id = vec![0u8];
            id.extend_from_slice(&offset.to_le_bytes());
            id.extend_from_slice(&len.to_le_bytes());
            id
        };
        let mut file = ClaimedRanges::default();
        let mut reads = HeapReads::new(&mut file);
        heap.object(&buf, &id(64 + 15, 4), &mut reads).unwrap();
        assert!(
            heap.object(&buf, &id(64 + 15, 4), &mut reads).is_err(),
            "the same ID"
        );
        assert!(
            heap.object(&buf, &id(64 + 17, 4), &mut reads).is_err(),
            "an overlap"
        );
        heap.object(&buf, &id(64 + 19, 4), &mut reads).unwrap(); // adjacent is fine
        // A fresh listing may read it again.
        heap.object(
            &buf,
            &id(64 + 15, 4),
            &mut HeapReads::new(&mut ClaimedRanges::default()),
        )
        .unwrap();

        // Huge objects are claimed by their range of the file.
        let mut buf = frhp_indirect();
        put(&mut buf, 5, &17u16.to_le_bytes());
        let mut heap =
            FractalHeap::parse(&buf, HEAP_ADDR, 8, 8, &mut ClaimedRanges::default()).unwrap();
        let huge = |addr: u64, len: u64| {
            let mut id = vec![0x10];
            id.extend_from_slice(&addr.to_le_bytes());
            id.extend_from_slice(&len.to_le_bytes());
            id
        };
        let mut file = ClaimedRanges::default();
        let mut reads = HeapReads::new(&mut file);
        heap.object(&buf, &huge(0x3E0, 16), &mut reads).unwrap();
        assert!(
            heap.object(&buf, &huge(0x3E8, 16), &mut reads).is_err(),
            "an overlap"
        );
    }

    /// A direct block read in place must fit the file, so its size is a real
    /// bound on the objects in it (#900).
    #[test]
    fn a_direct_block_past_the_end_of_the_file_is_refused() {
        let mut buf = frhp_indirect();
        buf.truncate(BLOCK1_ADDR as usize + 32); // the second block is 64 bytes
        let err = FractalHeap::parse(&buf, HEAP_ADDR, 8, 8, &mut ClaimedRanges::default())
            .err()
            .expect("refused");
        assert!(err.to_string().contains("runs past end of file"), "{err}");
    }

    /// A heap with no root block, as libhdf5 leaves one that holds only huge
    /// objects, parses with no direct blocks (#907): a managed ID finds none,
    /// and a tiny one still reads from its ID.
    #[test]
    fn a_heap_with_no_root_block_has_no_managed_objects() {
        let mut buf = frhp_indirect();
        put_undef(&mut buf, 132, 8); // root block address
        put(&mut buf, 140, &0u16.to_le_bytes()); // and no rows, as libhdf5 writes it
        let mut heap = FractalHeap::parse(&buf, HEAP_ADDR, 8, 8, &mut ClaimedRanges::default())
            .expect("parses");
        let err = heap
            .object(
                &buf,
                &[0, 79, 0, 4, 0],
                &mut HeapReads::new(&mut ClaimedRanges::default()),
            )
            .unwrap_err();
        assert!(
            err.to_string().contains("outside any direct block"),
            "{err}"
        );
        assert_eq!(
            heap.object(
                &buf,
                &[0x21, 7, 8, 0, 0],
                &mut HeapReads::new(&mut ClaimedRanges::default())
            )
            .unwrap(),
            [7, 8]
        );
    }

    /// A tiny object's bytes are in its heap ID: length less one in the first
    /// byte's low nibble, or, in an ID over 18 bytes, that nibble and the next
    /// byte (#899).
    #[test]
    fn a_tiny_object_is_read_from_its_heap_id() {
        let buf = frhp_indirect(); // heap ID length 5
        let mut heap =
            FractalHeap::parse(&buf, HEAP_ADDR, 8, 8, &mut ClaimedRanges::default()).unwrap();
        assert_eq!(
            heap.object(
                &buf,
                &[0x22, 7, 8, 9, 0],
                &mut HeapReads::new(&mut ClaimedRanges::default())
            )
            .unwrap(),
            [7, 8, 9]
        );
        assert!(
            heap.object(
                &buf,
                &[0x24, 7, 8, 9, 0],
                &mut HeapReads::new(&mut ClaimedRanges::default())
            )
            .is_err(),
            "five bytes in a 5-byte ID"
        );

        let mut buf = frhp_indirect();
        put(&mut buf, 5, &20u16.to_le_bytes()); // an extended-form ID
        let mut heap =
            FractalHeap::parse(&buf, HEAP_ADDR, 8, 8, &mut ClaimedRanges::default()).unwrap();
        let mut id = vec![0x20, 2]; // length 0x002 + 1 = 3
        id.extend_from_slice(&[4, 5, 6]);
        id.resize(20, 0);
        assert_eq!(
            heap.object(
                &buf,
                &id,
                &mut HeapReads::new(&mut ClaimedRanges::default())
            )
            .unwrap(),
            [4, 5, 6]
        );
    }

    /// A huge ID with room for an address and a length holds them directly
    /// (#899): libhdf5 writes this form when the heap ID is long enough.
    #[test]
    fn a_directly_accessed_huge_object_is_read_from_the_file() {
        let mut buf = frhp_indirect();
        put(&mut buf, 5, &17u16.to_le_bytes()); // flags + address + length
        put(&mut buf, 0x3F0, b"HUGE!");
        let mut heap =
            FractalHeap::parse(&buf, HEAP_ADDR, 8, 8, &mut ClaimedRanges::default()).unwrap();
        let mut id = vec![0x10];
        id.extend_from_slice(&0x3F0u64.to_le_bytes());
        id.extend_from_slice(&5u64.to_le_bytes());
        assert_eq!(
            heap.object(
                &buf,
                &id,
                &mut HeapReads::new(&mut ClaimedRanges::default())
            )
            .unwrap(),
            b"HUGE!"
        );
        id[9..17].copy_from_slice(&0x1000u64.to_le_bytes());
        assert!(
            heap.object(
                &buf,
                &id,
                &mut HeapReads::new(&mut ClaimedRanges::default())
            )
            .is_err(),
            "past the end of the file"
        );
    }

    /// An indirect huge ID whose key is not in the heap's huge-object index is
    /// an error, not a panic.
    #[test]
    fn an_indirect_huge_id_with_no_record_is_refused() {
        let buf = frhp_indirect(); // 5-byte IDs: a 4-byte key, no index
        let mut heap =
            FractalHeap::parse(&buf, HEAP_ADDR, 8, 8, &mut ClaimedRanges::default()).unwrap();
        let err = heap
            .object(
                &buf,
                &[0x10, 1, 0, 0, 0],
                &mut HeapReads::new(&mut ClaimedRanges::default()),
            )
            .unwrap_err();
        assert!(err.to_string().contains("huge object 1 is not in"), "{err}");
    }

    #[test]
    fn indirect_root_dereferences_object_in_second_block() {
        let mut buf = frhp_indirect();
        // Place a 4-byte object in the second direct block (logical offset 64).
        let payload = [0xDEu8, 0xAD, 0xBE, 0xEF];
        let in_block = BLOCK_PREFIX; // first object slot after the block prefix
        put(&mut buf, BLOCK1_ADDR as usize + in_block, &payload);

        let mut heap =
            FractalHeap::parse(&buf, HEAP_ADDR, 8, 8, &mut ClaimedRanges::default()).unwrap();
        // Heap offset = second block's logical start (64) + position within it.
        let offset = 64u64 + in_block as u64;
        let mut id = vec![0u8]; // flags: managed
        id.extend_from_slice(&(offset as u16).to_le_bytes()); // offset (2)
        id.extend_from_slice(&(payload.len() as u16).to_le_bytes()); // length (2)

        assert_eq!(
            heap.object(
                &buf,
                &id,
                &mut HeapReads::new(&mut ClaimedRanges::default())
            )
            .unwrap(),
            payload
        );
    }

    /// Write an "undefined" (all-`0xFF`) address into an `osize`-wide slot — the
    /// marker for an unallocated doubling-table entry.
    fn put_undef(buf: &mut Vec<u8>, at: usize, osize: usize) {
        put(buf, at, &vec![0xFFu8; osize]);
    }

    // Geometry for the two-level fixture below: starting 64, width 2, max direct
    // 128 → max_direct_rows = (log2 128 − log2 64) + 2 = 3. So rows 0–2 hold
    // direct blocks and row 3 (size 256) holds child indirect blocks.
    const CI_ROOT_IB: u64 = 0x100;
    const CI_ROOT_DB: u64 = 0x200; // a populated root-level direct block (row 0, col 0)
    const CI_CHILD_IB: u64 = 0x300; // child indirect block (row 3, col 0)
    const CI_CHILD_DB: u64 = 0x400; // a direct block under the child (its row 1, col 0)

    /// A fractal heap whose root indirect block has both direct-block rows and a
    /// row of child indirect blocks. One root direct block (logical 0) and one
    /// direct block under a child indirect block (logical 640) are populated; the
    /// rest of the doubling-table slots are undefined. Heap IDs are
    /// `flags(1) + offset(2) + length(2)`.
    fn frhp_child_indirect() -> Vec<u8> {
        let mut buf = vec![0u8; 0x500];
        // --- FRHP header ---
        put(&mut buf, 0, SIG_FRACTAL_HEAP);
        put(&mut buf, 5, &5u16.to_le_bytes()); // heap_id_len
        put(&mut buf, 110, &2u16.to_le_bytes()); // table_width
        put(&mut buf, 112, &64u64.to_le_bytes()); // starting_block_size
        put(&mut buf, 120, &128u64.to_le_bytes()); // max_direct_block_size
        put(&mut buf, 128, &16u16.to_le_bytes()); // max_heap_size bits -> offset_bytes = 2
        put(&mut buf, 132, &CI_ROOT_IB.to_le_bytes()); // root_block_addr
        put(&mut buf, 140, &4u16.to_le_bytes()); // cur_rows (rows 0–3)

        // --- root FHIB: 6 direct entries (rows 0–2) then 2 indirect (row 3) ---
        put(&mut buf, CI_ROOT_IB as usize, SIG_FRACTAL_INDIRECT);
        put(&mut buf, CI_ROOT_IB as usize + 5, &HEAP_ADDR.to_le_bytes());
        // block offset (offset_bytes = 2) at +13 stays 0 (the root starts at 0).
        let root_entries = CI_ROOT_IB as usize + 15;
        for i in 0..8 {
            put_undef(&mut buf, root_entries + i * 8, 8);
        }
        put(&mut buf, root_entries, &CI_ROOT_DB.to_le_bytes()); // row 0, col 0 → direct
        put(&mut buf, root_entries + 6 * 8, &CI_CHILD_IB.to_le_bytes()); // row 3, col 0 → indirect

        // --- child FHIB (size 256 → 2 rows, both direct): 4 direct entries ---
        put(&mut buf, CI_CHILD_IB as usize, SIG_FRACTAL_INDIRECT);
        put(&mut buf, CI_CHILD_IB as usize + 5, &HEAP_ADDR.to_le_bytes());
        put(&mut buf, CI_CHILD_IB as usize + 13, &512u16.to_le_bytes()); // its heap offset
        let child_entries = CI_CHILD_IB as usize + 15;
        for i in 0..4 {
            put_undef(&mut buf, child_entries + i * 8, 8);
        }
        put(&mut buf, child_entries + 2 * 8, &CI_CHILD_DB.to_le_bytes()); // its row 1, col 0

        // --- the two populated FHDB direct blocks, at heap offsets 0 and 640 ---
        for (addr, offset) in [(CI_ROOT_DB, 0u16), (CI_CHILD_DB, 640)] {
            let a = addr as usize;
            put(&mut buf, a, SIG_FRACTAL_DIRECT);
            put(&mut buf, a + 5, &HEAP_ADDR.to_le_bytes());
            put(&mut buf, a + 13, &offset.to_le_bytes());
        }
        buf
    }

    #[test]
    fn child_indirect_dereferences_objects_in_both_levels() {
        let mut buf = frhp_child_indirect();
        let root_obj = [0x11u8, 0x22, 0x33, 0x44];
        let child_obj = [0xCAu8, 0xFE, 0xBA, 0xBE];
        put(&mut buf, CI_ROOT_DB as usize + BLOCK_PREFIX, &root_obj);
        put(&mut buf, CI_CHILD_DB as usize + BLOCK_PREFIX, &child_obj);

        let mut heap =
            FractalHeap::parse(&buf, HEAP_ADDR, 8, 8, &mut ClaimedRanges::default()).unwrap();
        let id = |logical: u64| {
            let offset = logical + BLOCK_PREFIX as u64;
            let mut id = vec![0u8]; // flags: managed
            id.extend_from_slice(&(offset as u16).to_le_bytes());
            id.extend_from_slice(&4u16.to_le_bytes());
            id
        };
        // The root direct block sits at logical 0; the child indirect block
        // governs logical 512.., and its row-1 direct block at logical 640.
        assert_eq!(
            heap.object(
                &buf,
                &id(0),
                &mut HeapReads::new(&mut ClaimedRanges::default())
            )
            .unwrap(),
            root_obj
        );
        assert_eq!(
            heap.object(
                &buf,
                &id(640),
                &mut HeapReads::new(&mut ClaimedRanges::default())
            )
            .unwrap(),
            child_obj
        );
    }

    #[test]
    fn doubling_table_geometry_matches_hand_computation() {
        // starting 64, width 2, max direct 128: first_row_bits = 6 + 1 = 7, and
        // an indirect block's row count follows log2(size) − 7 + 1.
        let dt = DoublingTable::new(8, 2, 2, 64, 128).unwrap();
        assert_eq!(dt.max_direct_rows, 3);
        assert_eq!(dt.first_row_bits, 7);
        assert_eq!(dt.indirect_block_rows(128).unwrap(), 1);
        assert_eq!(dt.indirect_block_rows(256).unwrap(), 2);
        assert_eq!(dt.indirect_block_rows(512).unwrap(), 3);
    }

    /// A table width past the 1,024 this reader walks is its limit when it
    /// is a power of two (the two-byte field holds up to 32,768), and damage when it
    /// is not, or is zero (#2489).
    #[test]
    fn a_table_width_past_this_readers_limit_is_a_limit() {
        let table = |width| DoublingTable::new(8, 2, width, 64, 128).map(drop);
        let what = "columns in one HDF5 fractal heap's doubling table";
        assert!(table(1024).is_ok());
        for width in [2048, 32_768] {
            assert!(is_limit(&table(width), what, 1024), "{width}");
        }
        for width in [0, 1536] {
            assert!(
                matches!(table(width), Err(FieldglassError::Parse(_))),
                "{width}"
            );
        }
    }

    /// Walk the root indirect block of [`frhp_child_indirect`] as if it were
    /// at `depth`, with `entries` already counted.
    fn walk_child_indirect(depth: usize, mut entries: usize) -> Result<(), FieldglassError> {
        let buf = frhp_child_indirect();
        let dtable = DoublingTable::new(8, 2, 2, 64, 128).unwrap();
        let mut blocks = Vec::new();
        let mut claimed = ClaimedRanges::default();
        let blocks_of = DirectBlocks {
            heap_addr: HEAP_ADDR,
            osize: 8,
            offset_bytes: 2,
            filter: None,
            checksummed: false,
        };
        walk_indirect(
            &buf,
            &dtable,
            blocks_of,
            CI_ROOT_IB,
            0,
            4,
            depth,
            &mut entries,
            (&mut blocks, &mut claimed),
        )
    }

    /// Indirect blocks nested past the 24 levels this reader walks are its
    /// limit, not damage (#2489). The root's child is one level down.
    #[test]
    fn indirect_blocks_nested_past_this_readers_limit_are_a_limit() {
        let what = "levels of indirect blocks in one HDF5 fractal heap";
        walk_child_indirect(23, 0).expect("the child is at level 24");
        assert!(is_limit(&walk_child_indirect(24, 0), what, 24));
    }

    /// Doubling-table entries past the 1,048,576 this reader visits in one
    /// heap are its limit, not damage (#2489). The heap has 12 entries.
    #[test]
    fn table_entries_past_this_readers_limit_are_a_limit() {
        let what = "doubling-table entries in one HDF5 fractal heap";
        let max = MAX_HEAP_TABLE_ENTRIES;
        walk_child_indirect(0, max - 12).expect("the 12 entries reach the limit");
        assert!(is_limit(
            &walk_child_indirect(0, max - 11),
            what,
            max as u64
        ));
    }

    #[test]
    fn rejects_non_power_of_two_block_sizes() {
        // A starting block size that is not a power of two would make the bit
        // math bogus, so the doubling table is rejected up front.
        let mut buf = frhp_child_indirect();
        put(&mut buf, 112, &48u64.to_le_bytes()); // starting_block_size = 48
        assert!(matches!(
            FractalHeap::parse(&buf, HEAP_ADDR, 8, 8, &mut ClaimedRanges::default()),
            Err(FieldglassError::Parse(_))
        ));
    }

    #[test]
    fn child_indirect_back_pointer_mismatch_errors_without_panic() {
        let mut buf = frhp_child_indirect();
        // Corrupt the child indirect block's heap header back-pointer.
        put(&mut buf, CI_CHILD_IB as usize + 5, &0xDEADu64.to_le_bytes());
        assert!(matches!(
            FractalHeap::parse(&buf, HEAP_ADDR, 8, 8, &mut ClaimedRanges::default()),
            Err(FieldglassError::Parse(_))
        ));
    }

    #[test]
    fn child_indirect_offset_mismatch_errors_without_panic() {
        let mut buf = frhp_child_indirect();
        // The child block claims a heap offset other than the 512 the parent's
        // doubling-table walk arrived at — a corruption signal.
        put(&mut buf, CI_CHILD_IB as usize + 13, &999u16.to_le_bytes());
        assert!(matches!(
            FractalHeap::parse(&buf, HEAP_ADDR, 8, 8, &mut ClaimedRanges::default()),
            Err(FieldglassError::Parse(_))
        ));
    }

    // --- I/O-filtered fractal heaps ----------------------------------------
    //
    // libhdf5's high-level API never writes a filtered attribute / link heap
    // (no caller sets a pipeline on the heaps Fieldglass reads), so — like the
    // GRIB1 `matrixOfValues` case that eccodes can't encode — these are pinned
    // with hand-built byte layouts rather than a libhdf5-generated fixture. The
    // direct blocks are compressed with the same `miniz_oxide` zlib codec the
    // decode path reverses, so a round-trip is an end-to-end check of the
    // filtered-block plumbing.

    /// A `deflate`-only filter pipeline body (version 2): one filter, id 1,
    /// compression level 6. Matches `filter::FilterPipeline::decode`.
    fn deflate_pipeline_body() -> Vec<u8> {
        vec![
            2, 1, /*id*/ 1, 0, /*flags*/ 0, 0, /*nvalues*/ 1, 0, /*cdata*/ 6,
            0, 0, 0,
        ]
    }

    fn zlib(image: &[u8]) -> Vec<u8> {
        miniz_oxide::deflate::compress_to_vec_zlib(image, 6)
    }

    /// A full `FHDB` direct-block image of `size` bytes at heap offset 0:
    /// signature, version, 8-byte heap back-pointer, 2-byte block offset, then
    /// `payload` placed at the first object slot (just past the prefix).
    fn fhdb_image(size: usize, heap_addr: u64, payload: &[u8]) -> Vec<u8> {
        fhdb_image_at(size, heap_addr, 0, payload)
    }

    /// [`fhdb_image`] for a block at heap offset `offset`.
    fn fhdb_image_at(size: usize, heap_addr: u64, offset: u16, payload: &[u8]) -> Vec<u8> {
        let mut img = vec![0u8; size];
        img[0..4].copy_from_slice(SIG_FRACTAL_DIRECT);
        // version at 4 stays 0
        img[5..13].copy_from_slice(&heap_addr.to_le_bytes());
        img[13..15].copy_from_slice(&offset.to_le_bytes());
        img[BLOCK_PREFIX..BLOCK_PREFIX + payload.len()].copy_from_slice(payload);
        img
    }

    /// A filtered heap with a single root direct block (`cur_rows = 0`). The
    /// header's filter fields carry the root block's on-disk size + mask.
    fn frhp_filtered_single(on_disk: &[u8], filtered_size: usize, mask: u32, pl: &[u8]) -> Vec<u8> {
        let mut buf = vec![0u8; 0x400];
        put(&mut buf, 0, SIG_FRACTAL_HEAP);
        put(&mut buf, 5, &5u16.to_le_bytes()); // heap_id_len
        put(&mut buf, 7, &(pl.len() as u16).to_le_bytes()); // io_filter_len
        put(&mut buf, 110, &2u16.to_le_bytes()); // table_width
        put(&mut buf, 112, &64u64.to_le_bytes()); // starting_block_size
        put(&mut buf, 120, &65536u64.to_le_bytes()); // max_direct_block_size
        put(&mut buf, 128, &16u16.to_le_bytes()); // max_heap_size bits -> offset_bytes = 2
        put(&mut buf, 132, &BLOCK0_ADDR.to_le_bytes()); // root_block_addr
        put(&mut buf, 140, &0u16.to_le_bytes()); // cur_rows = 0
        // Filter fields after the row count: filtered root size, mask, pipeline.
        put(&mut buf, 142, &(filtered_size as u64).to_le_bytes());
        put(&mut buf, 150, &mask.to_le_bytes());
        put(&mut buf, 154, pl);
        put(&mut buf, BLOCK0_ADDR as usize, on_disk);
        buf
    }

    /// Build the `flags(1) + offset(2) + length(2)` managed heap ID for an
    /// object at heap `offset` of `len` bytes.
    fn managed_id(offset: u64, len: usize) -> Vec<u8> {
        let mut id = vec![0u8]; // flags: managed
        id.extend_from_slice(&(offset as u16).to_le_bytes());
        id.extend_from_slice(&(len as u16).to_le_bytes());
        id
    }

    #[test]
    fn filtered_single_root_block_dereferences_object() {
        let payload = [0xDEu8, 0xAD, 0xBE, 0xEF];
        let image = fhdb_image(64, HEAP_ADDR, &payload);
        let on_disk = zlib(&image);
        let buf = frhp_filtered_single(&on_disk, on_disk.len(), 0, &deflate_pipeline_body());

        let mut heap =
            FractalHeap::parse(&buf, HEAP_ADDR, 8, 8, &mut ClaimedRanges::default()).unwrap();
        let id = managed_id(BLOCK_PREFIX as u64, payload.len());
        assert_eq!(
            heap.object(
                &buf,
                &id,
                &mut HeapReads::new(&mut ClaimedRanges::default())
            )
            .unwrap(),
            payload
        );
    }

    #[test]
    fn filtered_indirect_root_block_dereferences_object_in_second_block() {
        let payload = [0x01u8, 0x02, 0x03, 0x04];
        let block0 = zlib(&fhdb_image(64, HEAP_ADDR, &[]));
        let block1 = zlib(&fhdb_image_at(64, HEAP_ADDR, 64, &payload));

        let pl = deflate_pipeline_body();
        let mut buf = vec![0u8; 0x600];
        put(&mut buf, 0, SIG_FRACTAL_HEAP);
        put(&mut buf, 5, &5u16.to_le_bytes()); // heap_id_len
        put(&mut buf, 7, &(pl.len() as u16).to_le_bytes()); // io_filter_len
        put(&mut buf, 110, &2u16.to_le_bytes()); // table_width
        put(&mut buf, 112, &64u64.to_le_bytes()); // starting_block_size
        put(&mut buf, 120, &65536u64.to_le_bytes()); // max_direct_block_size
        put(&mut buf, 128, &16u16.to_le_bytes()); // max_heap_size bits -> offset_bytes = 2
        put(&mut buf, 132, &INDIRECT_ADDR.to_le_bytes()); // root_block_addr
        put(&mut buf, 140, &1u16.to_le_bytes()); // cur_rows = 1
        // Root direct size/mask unused for an indirect root; pipeline at 154.
        put(&mut buf, 154, &pl);

        // FHIB: each direct entry is address(8) + filtered size(8) + mask(4).
        put(&mut buf, 0x100, SIG_FRACTAL_INDIRECT);
        put(&mut buf, 0x100 + 5, &HEAP_ADDR.to_le_bytes());
        let e0 = 0x100 + 15; // after sig(4) ver(1) heap_addr(8) block_offset(2)
        put(&mut buf, e0, &BLOCK0_ADDR.to_le_bytes());
        put(&mut buf, e0 + 8, &(block0.len() as u64).to_le_bytes());
        let e1 = e0 + 20;
        put(&mut buf, e1, &BLOCK1_ADDR.to_le_bytes());
        put(&mut buf, e1 + 8, &(block1.len() as u64).to_le_bytes());

        put(&mut buf, BLOCK0_ADDR as usize, &block0);
        put(&mut buf, BLOCK1_ADDR as usize, &block1);

        let mut heap =
            FractalHeap::parse(&buf, HEAP_ADDR, 8, 8, &mut ClaimedRanges::default()).unwrap();
        // Second block's logical start (64) + position within it.
        let id = managed_id(64 + BLOCK_PREFIX as u64, payload.len());
        assert_eq!(
            heap.object(
                &buf,
                &id,
                &mut HeapReads::new(&mut ClaimedRanges::default())
            )
            .unwrap(),
            payload
        );
    }

    /// Two entries of an indirect block naming one filtered block: the
    /// second is refused before it is decoded again (#2403), as the second
    /// read of an unfiltered block is.
    #[test]
    fn a_filtered_block_named_twice_is_refused_before_its_second_decode() {
        let block0 = zlib(&fhdb_image(64, HEAP_ADDR, &[]));
        let pl = deflate_pipeline_body();
        let mut buf = vec![0u8; 0x600];
        put(&mut buf, 0, SIG_FRACTAL_HEAP);
        put(&mut buf, 5, &5u16.to_le_bytes());
        put(&mut buf, 7, &(pl.len() as u16).to_le_bytes());
        put(&mut buf, 110, &2u16.to_le_bytes());
        put(&mut buf, 112, &64u64.to_le_bytes());
        put(&mut buf, 120, &65536u64.to_le_bytes());
        put(&mut buf, 128, &16u16.to_le_bytes());
        put(&mut buf, 132, &INDIRECT_ADDR.to_le_bytes());
        put(&mut buf, 140, &1u16.to_le_bytes());
        put(&mut buf, 154, &pl);
        put(&mut buf, 0x100, SIG_FRACTAL_INDIRECT);
        put(&mut buf, 0x100 + 5, &HEAP_ADDR.to_le_bytes());
        let e0 = 0x100 + 15;
        for entry in [e0, e0 + 20] {
            put(&mut buf, entry, &BLOCK0_ADDR.to_le_bytes());
            put(&mut buf, entry + 8, &(block0.len() as u64).to_le_bytes());
        }
        put(&mut buf, BLOCK0_ADDR as usize, &block0);

        let Err(err) = FractalHeap::parse(&buf, HEAP_ADDR, 8, 8, &mut ClaimedRanges::default())
        else {
            panic!("one block named twice was read");
        };
        let message = err.to_string();
        assert!(
            message.contains(&format!("filtered direct block at {BLOCK0_ADDR} overlaps")),
            "{message}"
        );
    }

    #[test]
    fn filter_mask_skips_decompression_of_unfiltered_block() {
        // libhdf5 stores a block verbatim (and sets its mask bit) when a filter
        // didn't shrink it; the reader must then skip that filter on read.
        let payload = [0xAAu8, 0xBB];
        let image = fhdb_image(64, HEAP_ADDR, &payload);
        let buf = frhp_filtered_single(&image, image.len(), 0b1, &deflate_pipeline_body());

        let mut heap =
            FractalHeap::parse(&buf, HEAP_ADDR, 8, 8, &mut ClaimedRanges::default()).unwrap();
        let id = managed_id(BLOCK_PREFIX as u64, payload.len());
        assert_eq!(
            heap.object(
                &buf,
                &id,
                &mut HeapReads::new(&mut ClaimedRanges::default())
            )
            .unwrap(),
            payload
        );
    }

    #[test]
    fn rejects_unknown_heap_filter() {
        let on_disk = zlib(&fhdb_image(64, HEAP_ADDR, &[0xFF]));
        let nbit = vec![
            2u8, 1, /*id*/ 5, 0, /*flags*/ 0, 0, /*nvalues*/ 0, 0,
        ];
        let buf = frhp_filtered_single(&on_disk, on_disk.len(), 0, &nbit);
        assert!(parse_then_read(&buf, &managed_id(BLOCK_PREFIX as u64, 1)).is_err());
    }

    #[test]
    fn rejects_filtered_block_back_pointer_mismatch() {
        // Decompresses fine, but the block's heap back-pointer is wrong.
        let on_disk = zlib(&fhdb_image(64, 0x9999, &[0x01]));
        let buf = frhp_filtered_single(&on_disk, on_disk.len(), 0, &deflate_pipeline_body());
        assert!(matches!(
            parse_then_read(&buf, &managed_id(BLOCK_PREFIX as u64, 1)),
            Err(FieldglassError::Parse(_))
        ));
    }

    #[test]
    fn rejects_filtered_block_decoded_to_wrong_size() {
        // A 32-byte image where the logical block size is 64.
        let on_disk = zlib(&fhdb_image(32, HEAP_ADDR, &[0x01]));
        let buf = frhp_filtered_single(&on_disk, on_disk.len(), 0, &deflate_pipeline_body());
        assert!(matches!(
            parse_then_read(&buf, &managed_id(BLOCK_PREFIX as u64, 1)),
            Err(FieldglassError::Parse(_))
        ));
    }

    /// A filtered direct block that inflates far past its logical size is
    /// refused at that size, not after the codec has produced it all (#813).
    #[test]
    fn a_filtered_block_stops_inflating_at_its_logical_size() {
        // 1 MiB of image behind a 64-byte logical block size.
        let mut image = fhdb_image(64, HEAP_ADDR, &[0x01]);
        image.resize(1 << 20, 0);
        let on_disk = zlib(&image);
        let buf = frhp_filtered_single(&on_disk, on_disk.len(), 0, &deflate_pipeline_body());
        match parse_then_read(&buf, &managed_id(BLOCK_PREFIX as u64, 1)) {
            Err(FieldglassError::Parse(m)) => {
                assert!(m.contains("past the chunk's 64-byte length"), "{m}")
            }
            Err(e) => panic!("expected a Parse error, got {e:?}"),
            Ok(_) => panic!("a 1 MiB block behind a 64-byte size was accepted"),
        }
    }

    #[test]
    fn rejects_filtered_block_past_end_of_file() {
        let on_disk = zlib(&fhdb_image(64, HEAP_ADDR, &[0x01]));
        // Claim an on-disk size that runs past the buffer.
        let buf = frhp_filtered_single(&on_disk, 0x10000, 0, &deflate_pipeline_body());
        assert!(matches!(
            FractalHeap::parse(&buf, HEAP_ADDR, 8, 8, &mut ClaimedRanges::default()),
            Err(FieldglassError::Parse(_))
        ));
    }

    /// Whether `err` is the refusal of a listing too large, of `what`.
    fn too_large(err: &FieldglassError, what: &str) -> bool {
        matches!(
            err,
            FieldglassError::Array(ArrayError::ListingMayBeTooLarge { what: w, .. }) if *w == what
        )
    }

    type DeclaredSource<'a> = Recording<Declared<&'a [u8]>>;

    /// A source holding `buf` that declares a terabyte, as a remote object's
    /// stated length can (#997).
    fn declared(buf: &[u8]) -> DeclaredSource<'_> {
        Recording::new(Declared::new(buf, 1 << 40))
    }

    /// The longest single read `source` was asked for.
    fn longest(source: &DeclaredSource<'_>) -> u64 {
        source.reads().iter().map(|r| r.len).max().unwrap_or(0)
    }

    /// A managed object in a 64 MiB direct block, over a source that declares
    /// room for the block, is held to the heap-object cap before it is read
    /// (#997): the block's size was its only bound, and an in-file block is
    /// checked only against the size the source declares.
    #[test]
    fn a_managed_object_past_the_cap_is_refused_before_the_read() {
        let block = 1u64 << 26;
        let mut buf = vec![0u8; 0x400];
        put(&mut buf, 0, SIG_FRACTAL_HEAP);
        put(&mut buf, 5, &9u16.to_le_bytes()); // heap_id_len: flags + 4 + 4
        put(&mut buf, 110, &2u16.to_le_bytes()); // table_width
        put(&mut buf, 112, &block.to_le_bytes()); // starting_block_size
        put(&mut buf, 120, &block.to_le_bytes()); // max_direct_block_size
        put(&mut buf, 128, &32u16.to_le_bytes()); // max_heap_size bits -> offset_bytes = 4
        put(&mut buf, 132, &BLOCK0_ADDR.to_le_bytes()); // root: one direct block
        put(&mut buf, 140, &0u16.to_le_bytes()); // cur_rows = 0
        let b = BLOCK0_ADDR as usize;
        put(&mut buf, b, SIG_FRACTAL_DIRECT);
        put(&mut buf, b + 5, &HEAP_ADDR.to_le_bytes());
        // Block offset (4 bytes) at b + 13 stays 0.
        let source = declared(&buf);
        let mut heap =
            FractalHeap::parse(&source, HEAP_ADDR, 8, 8, &mut ClaimedRanges::default()).unwrap();
        let id = |len: u32| {
            let mut id = vec![0u8];
            id.extend_from_slice(&17u32.to_le_bytes()); // past the block prefix
            id.extend_from_slice(&len.to_le_bytes());
            id
        };
        let mut file = ClaimedRanges::default();
        let err = heap
            .object(&source, &id(32 << 20), &mut HeapReads::new(&mut file))
            .unwrap_err();
        assert!(too_large(&err, HEAP_OBJECT_BYTES), "{err:?}");
        assert!(longest(&source) <= 1 << 16, "read {}", longest(&source));
        // An object of a few bytes in the same block is read.
        let got = heap
            .object(&source, &id(4), &mut HeapReads::new(&mut file))
            .unwrap();
        assert_eq!(got, [0; 4]);
    }

    /// A checksummed direct block is read whole, so one past the 64 MiB this
    /// reader holds of one block is its limit, refused before the read, over
    /// a source that declares room for it (#2518). A block of exactly 64 MiB
    /// is read.
    #[test]
    fn a_checksummed_block_past_the_cap_is_refused_before_the_read() {
        let heap = |block: u64| {
            let mut buf = vec![0u8; 0x400];
            put(&mut buf, 0, SIG_FRACTAL_HEAP);
            put(&mut buf, 5, &9u16.to_le_bytes()); // heap_id_len: flags + 4 + 4
            put(&mut buf, 9, &[0x02]); // direct blocks are checksummed
            put(&mut buf, 110, &2u16.to_le_bytes()); // table_width
            put(&mut buf, 112, &block.to_le_bytes()); // starting_block_size
            put(&mut buf, 120, &block.to_le_bytes()); // max_direct_block_size
            put(&mut buf, 128, &32u16.to_le_bytes()); // offset_bytes = 4
            put(&mut buf, 132, &BLOCK0_ADDR.to_le_bytes()); // root: one direct block
            buf
        };
        let buf = heap(1 << 27);
        let source = declared(&buf);
        let err = FractalHeap::parse(&source, HEAP_ADDR, 8, 8, &mut ClaimedRanges::default())
            .err()
            .expect("past the cap");
        assert!(
            too_large(&err, "bytes in one checksummed HDF5 heap block"),
            "{err:?}"
        );
        assert!(longest(&source) <= 1 << 16, "read {}", longest(&source));
        let buf = heap(1 << 26);
        let source = Recording::new(Declared::new(buf.as_slice(), 1 << 40).with_ceiling(1 << 26));
        // Flags, then a 4-byte offset and length: the first object after
        // the block's prefix and checksum.
        let mut id = vec![0u8];
        id.extend_from_slice(&21u32.to_le_bytes());
        id.extend_from_slice(&4u32.to_le_bytes());
        let err = parse_then_read(&source, &id).expect_err("the block of zeros is no direct block");
        assert!(
            matches!(&err, FieldglassError::Parse(m) if m.starts_with("expected signature")),
            "{err:?}"
        );
        assert_eq!(longest(&source), 1 << 26, "the block is read whole");

        // An object past the heap-object cap is skipped before its block is
        // read (#2546): its block is read only for an object it gives.
        let source = Recording::new(Declared::new(buf.as_slice(), 1 << 40).with_ceiling(1 << 26));
        let mut heap = FractalHeap::parse(&source, HEAP_ADDR, 8, 8, &mut ClaimedRanges::default())
            .expect("the parse reads no block");
        let mut id = vec![0u8];
        id.extend_from_slice(&21u32.to_le_bytes());
        id.extend_from_slice(&(32u32 << 20).to_le_bytes());
        let got = heap.object_or_cap(
            &source,
            &id,
            &mut HeapReads::new(&mut ClaimedRanges::default()),
        );
        assert!(
            matches!(got, Ok(Err((HEAP_OBJECT_BYTES, _)))),
            "{:?}",
            got.map(|r| r.map(|o| o.len()))
        );
        assert!(longest(&source) <= 1 << 16, "read {}", longest(&source));
    }

    /// A huge object whose ID states its length directly is held to the cap
    /// before it is read (#997); the index-record form is checked through the
    /// reader in `declared_tests`.
    #[test]
    fn a_direct_huge_object_past_the_cap_is_refused_before_the_read() {
        let mut buf = frhp_indirect();
        put(&mut buf, 5, &17u16.to_le_bytes()); // flags + address + length
        let source = declared(&buf);
        let mut heap =
            FractalHeap::parse(&source, HEAP_ADDR, 8, 8, &mut ClaimedRanges::default()).unwrap();
        let mut id = vec![0x10];
        id.extend_from_slice(&(1u64 << 30).to_le_bytes());
        id.extend_from_slice(&(1u64 << 31).to_le_bytes());
        let err = heap
            .object(
                &source,
                &id,
                &mut HeapReads::new(&mut ClaimedRanges::default()),
            )
            .unwrap_err();
        assert!(too_large(&err, HEAP_OBJECT_BYTES), "{err:?}");
        assert!(longest(&source) <= 1 << 16, "read {}", longest(&source));
    }

    /// A filtered direct block whose stored size claims a gigabyte, over a
    /// source that declares room for it, is refused before it is read; and
    /// one whose decoded size passes the block cap is refused as too large,
    /// not as corrupt: libhdf5 allows direct blocks of up to 2 GiB (#997).
    #[test]
    fn a_filtered_block_past_its_cap_is_too_large_not_corrupt() {
        let on_disk = zlib(&fhdb_image(64, HEAP_ADDR, &[0x01]));
        let what = "bytes in one filtered HDF5 heap block";
        let buf = frhp_filtered_single(&on_disk, 1 << 30, 0, &deflate_pipeline_body());
        let source = declared(&buf);
        let err = FractalHeap::parse(&source, HEAP_ADDR, 8, 8, &mut ClaimedRanges::default())
            .err()
            .expect("a gigabyte stored block");
        assert!(too_large(&err, what), "{err:?}");
        assert!(longest(&source) <= 1 << 16, "read {}", longest(&source));

        let mut buf = frhp_filtered_single(&on_disk, on_disk.len(), 0, &deflate_pipeline_body());
        put(&mut buf, 112, &(1u64 << 27).to_le_bytes()); // starting_block_size
        put(&mut buf, 120, &(1u64 << 27).to_le_bytes()); // max_direct_block_size
        let err = FractalHeap::parse(&buf, HEAP_ADDR, 8, 8, &mut ClaimedRanges::default())
            .err()
            .expect("a 128 MiB block");
        assert!(too_large(&err, what), "{err:?}");
    }

    /// The same gigabyte stored size in a buffer runs past the end of the
    /// file, so the block is corrupt, not too large (#1017), as an unfiltered
    /// block past the end of the file is.
    #[test]
    fn a_filtered_block_past_the_end_of_a_buffer_is_corrupt() {
        let on_disk = zlib(&fhdb_image(64, HEAP_ADDR, &[0x01]));
        let buf = frhp_filtered_single(&on_disk, 1 << 30, 0, &deflate_pipeline_body());
        match FractalHeap::parse(&buf, HEAP_ADDR, 8, 8, &mut ClaimedRanges::default()) {
            Err(FieldglassError::Parse(m)) => {
                assert_eq!(m, "filtered direct block runs past end of file")
            }
            Err(e) => panic!("expected a Parse error, got {e:?}"),
            Ok(_) => panic!("a gigabyte block in a 1 KiB buffer was accepted"),
        }
    }

    /// A fletcher32-only pipeline body (version 2): one filter, id 3.
    fn fletcher32_pipeline_body() -> Vec<u8> {
        vec![
            2, 1, /*id*/ 3, 0, /*flags*/ 0, 0, /*nvalues*/ 0, 0,
        ]
    }

    /// A filtered direct block of exactly the 64 MiB cap is stored 4 bytes
    /// past it under fletcher32, and is read; one byte more is too large
    /// (#1016). Over a declared source holding none of it, the read the
    /// reader asks for is the whole stored block.
    #[test]
    fn a_fletcher32_block_at_its_cap_is_read() {
        let cap = MAX_FILTERED_DIRECT_BLOCK_SIZE;
        let at_the_cap = |stored: u64| {
            let mut buf =
                frhp_filtered_single(&[], stored as usize, 0, &fletcher32_pipeline_body());
            put(&mut buf, 112, &cap.to_le_bytes()); // starting_block_size
            put(&mut buf, 120, &cap.to_le_bytes()); // max_direct_block_size
            buf
        };
        let buf = at_the_cap(cap + 4);
        let source = declared(&buf);
        let err = parse_then_read(&source, &managed_id(BLOCK_PREFIX as u64, 1))
            .expect_err("the declared source holds no block");
        assert!(
            !too_large(&err, "bytes in one filtered HDF5 heap block"),
            "{err:?}"
        );
        assert_eq!(longest(&source), cap + 4);

        let buf = at_the_cap(cap + 5);
        let source = declared(&buf);
        let err = FractalHeap::parse(&source, HEAP_ADDR, 8, 8, &mut ClaimedRanges::default())
            .err()
            .expect("past what fletcher32 adds");
        assert!(
            too_large(&err, "bytes in one filtered HDF5 heap block"),
            "{err:?}"
        );
        assert!(longest(&source) <= 1 << 16, "read {}", longest(&source));
    }

    /// A huge object in a filtered heap that decodes to exactly the 16 MiB
    /// heap-object cap is stored 4 bytes past it under fletcher32, and is
    /// read; one byte more is too large, and skipped by a listing (#1016).
    #[test]
    fn a_fletcher32_huge_object_at_the_cap_is_read() {
        let cap = super::super::source::MAX_METADATA_BYTES;
        // The root block skips the filter (mask bit 0), so it is stored as is.
        let image = fhdb_image(64, HEAP_ADDR, &[]);
        let mut buf = frhp_filtered_single(&image, image.len(), 1, &fletcher32_pipeline_body());
        // flags(1) + address(8) + length(8) + mask(4) + decoded size(8): room
        // for a huge object's direct ID.
        put(&mut buf, 5, &29u16.to_le_bytes());
        let source = declared(&buf);
        let mut heap =
            FractalHeap::parse(&source, HEAP_ADDR, 8, 8, &mut ClaimedRanges::default()).unwrap();
        let id = |stored: u64| {
            let mut id = vec![0x10];
            id.extend_from_slice(&(1u64 << 30).to_le_bytes());
            id.extend_from_slice(&stored.to_le_bytes());
            id.extend_from_slice(&0u32.to_le_bytes());
            id.extend_from_slice(&cap.to_le_bytes());
            id
        };
        let mut read = |stored: u64| {
            heap.object(
                &source,
                &id(stored),
                &mut HeapReads::new(&mut ClaimedRanges::default()),
            )
        };
        let err = read(cap + 4).expect_err("the declared source holds no object");
        assert!(!too_large(&err, HEAP_OBJECT_BYTES), "{err:?}");
        assert_eq!(longest(&source), cap + 4);

        let err = read(cap + 5).expect_err("past what fletcher32 adds");
        assert!(too_large(&err, HEAP_OBJECT_BYTES), "{err:?}");
    }

    /// What a source answers a read it fails with.
    type Fail = fn() -> Result<Vec<u8>, FieldglassError>;

    /// A buffer whose reads of exactly `target` fail with what `fail`
    /// makes, and whose other reads are served whole.
    struct FailsRange<'a> {
        buf: &'a [u8],
        target: ByteRange,
        fail: Fail,
    }

    impl ByteSource for FailsRange<'_> {
        fn size(&self) -> u64 {
            self.buf.size()
        }

        fn read(&self, range: ByteRange) -> Result<Cow<'_, [u8]>, FieldglassError> {
            if range == self.target {
                return (self.fail)().map(Cow::Owned);
            }
            self.buf.read(range)
        }
    }

    /// How a source fails a read inside its size, and the kind the read must
    /// still have: an I/O error, a short read (half of the bytes, as a cut-off
    /// transfer serves), keys never given, a cancel.
    fn source_failures() -> [(Fail, &'static str); 4] {
        [
            (
                || Err(std::io::Error::other("the transport failed").into()),
                "Io",
            ),
            (|| Ok(vec![0; 2]), "ShortRead"),
            (
                || Err(FieldglassError::not_fetched(vec!["object".into()])),
                "NotFetched",
            ),
            (|| Err(FieldglassError::Canceled), "Canceled"),
        ]
    }

    /// The variant name of `err`'s kind.
    fn kind_of(err: &FieldglassError) -> &'static str {
        match err.kind() {
            FieldglassError::Io(_) => "Io",
            FieldglassError::ShortRead { .. } => "ShortRead",
            FieldglassError::NotFetched { .. } => "NotFetched",
            FieldglassError::Canceled => "Canceled",
            FieldglassError::Parse(_) => "Parse",
            _ => "other",
        }
    }

    /// How a source refuses a range as outside it, which the read words as
    /// the range running past the end of the file, as it did before #2482.
    fn refusals() -> [Fail; 2] {
        [
            || Err(FieldglassError::Parse("outside the source".into())),
            || Err(FieldglassError::OutOfRange { index: 9, bound: 1 }),
        ]
    }

    /// A read of a filtered direct block, which lies in the file, that the
    /// source fails is the source's error, not a block past the end of the
    /// file (#2482).
    #[test]
    fn a_failed_read_of_a_filtered_direct_block_keeps_its_kind() {
        let on_disk = zlib(&fhdb_image(64, HEAP_ADDR, &[0x01]));
        let buf = frhp_filtered_single(&on_disk, on_disk.len(), 0, &deflate_pipeline_body());
        let target = ByteRange::new(BLOCK0_ADDR, on_disk.len() as u64);
        let parse = |fail| {
            let source = FailsRange {
                buf: &buf,
                target,
                fail,
            };
            parse_then_read(&source, &managed_id(BLOCK_PREFIX as u64, 1))
                .expect_err("the block's read fails")
        };
        for (fail, kind) in source_failures() {
            let err = parse(fail);
            assert_eq!(kind_of(&err), kind, "{err:?}");
        }
        for fail in refusals() {
            match parse(fail) {
                FieldglassError::Parse(m) => {
                    assert_eq!(m, "filtered direct block runs past end of file")
                }
                err => panic!("{err:?}"),
            }
        }
    }

    /// A read of a huge object, which lies in the file, that the source fails
    /// is the source's error (#2482).
    #[test]
    fn a_failed_read_of_a_huge_object_keeps_its_kind() {
        let mut buf = frhp_indirect();
        put(&mut buf, 5, &17u16.to_le_bytes());
        let mut heap =
            FractalHeap::parse(&buf, HEAP_ADDR, 8, 8, &mut ClaimedRanges::default()).unwrap();
        let mut id = vec![0x10];
        id.extend_from_slice(&0x3E0u64.to_le_bytes());
        id.extend_from_slice(&16u64.to_le_bytes());
        let mut read = |fail| {
            let source = FailsRange {
                buf: &buf,
                target: ByteRange::new(0x3E0, 16),
                fail,
            };
            heap.object(
                &source,
                &id,
                &mut HeapReads::new(&mut ClaimedRanges::default()),
            )
            .expect_err("the object's read fails")
        };
        for (fail, kind) in source_failures() {
            let err = read(fail);
            assert_eq!(kind_of(&err), kind, "{err:?}");
        }
        for fail in refusals() {
            match read(fail) {
                FieldglassError::Parse(m) => {
                    assert_eq!(m, "huge heap object runs past end of file")
                }
                err => panic!("{err:?}"),
            }
        }
    }

    /// A read of a managed object in a direct block read in place, which the
    /// heap's parse checked lies in the file, that the source fails is the
    /// source's error (#2482).
    #[test]
    fn a_failed_read_of_a_managed_object_keeps_its_kind() {
        let buf = frhp_indirect();
        let mut heap =
            FractalHeap::parse(&buf, HEAP_ADDR, 8, 8, &mut ClaimedRanges::default()).unwrap();
        let mut id = vec![0u8];
        id.extend_from_slice(&(64u16 + BLOCK_PREFIX as u16).to_le_bytes());
        id.extend_from_slice(&4u16.to_le_bytes());
        let mut read = |fail| {
            let source = FailsRange {
                buf: &buf,
                target: ByteRange::new(BLOCK1_ADDR + BLOCK_PREFIX as u64, 4),
                fail,
            };
            heap.object(
                &source,
                &id,
                &mut HeapReads::new(&mut ClaimedRanges::default()),
            )
            .expect_err("the object's read fails")
        };
        for (fail, kind) in source_failures() {
            let err = read(fail);
            assert_eq!(kind_of(&err), kind, "{err:?}");
        }
        for fail in refusals() {
            match read(fail) {
                FieldglassError::Parse(m) => assert_eq!(m, "heap object runs past end of file"),
                err => panic!("{err:?}"),
            }
        }
    }

    /// Where a checksummed direct block keeps its checksum in these images,
    /// and where its first object then starts.
    const BLOCK_CHECKSUM: usize = BLOCK_PREFIX;
    const CHECKSUMMED_PREFIX: usize = BLOCK_PREFIX + 4;

    /// Seal a direct block image's checksum, over the whole block with its
    /// own four bytes as zero.
    fn seal_image(image: &mut [u8]) {
        image[BLOCK_CHECKSUM..BLOCK_CHECKSUM + 4].fill(0);
        let sum = checksum_lookup3(image);
        image[BLOCK_CHECKSUM..BLOCK_CHECKSUM + 4].copy_from_slice(&sum.to_le_bytes());
    }

    /// Parse the heap at [`HEAP_ADDR`] in `source` and take the object `id`
    /// from it, which reads the direct block it is in (#2546).
    fn parse_then_read<S: ByteSource + ?Sized>(
        source: &S,
        id: &[u8],
    ) -> Result<Vec<u8>, FieldglassError> {
        let mut heap = FractalHeap::parse(source, HEAP_ADDR, 8, 8, &mut ClaimedRanges::default())?;
        heap.object(
            source,
            id,
            &mut HeapReads::new(&mut ClaimedRanges::default()),
        )
    }

    /// The message of a parse error.
    fn parse_message<T>(r: Result<T, FieldglassError>) -> String {
        match r {
            Err(FieldglassError::Parse(m)) => m,
            Err(e) => panic!("{e:?}"),
            Ok(_) => panic!("the heap parsed"),
        }
    }

    /// A heap whose flags say its direct blocks are checksummed has each one
    /// checked, whole, when an object is first taken from it, and its
    /// objects are then taken from the block in hand, with no read of their
    /// own (#2518, #2546). The parse reads no direct block. A byte changed
    /// under the checksum is refused before the block is used; without the
    /// flag the same bytes are not checked.
    #[test]
    fn a_checksummed_direct_block_is_checked_whole_and_kept() {
        let mut buf = frhp_indirect();
        put(&mut buf, 9, &[0x02]);
        let payload = [0xDE, 0xAD, 0xBE, 0xEF];
        let at = BLOCK1_ADDR as usize + CHECKSUMMED_PREFIX;
        put(&mut buf, at, &payload);
        let source = Recording::new(buf.as_slice());
        let mut heap = FractalHeap::parse(&source, HEAP_ADDR, 8, 8, &mut ClaimedRanges::default())
            .expect("the sealed heap parses");
        assert!(
            !read_any(&source.reads(), BLOCK0_ADDR, 0x200),
            "the parse reads no direct block: {:?}",
            source.reads()
        );
        let id = managed_id(64 + CHECKSUMMED_PREFIX as u64, payload.len());
        let next = managed_id(64 + CHECKSUMMED_PREFIX as u64 + 4, 4);
        let mut file = ClaimedRanges::default();
        let mut reads = HeapReads::new(&mut file);
        assert_eq!(heap.object(&source, &id, &mut reads).unwrap(), payload);
        let read = source.reads();
        assert!(
            read.iter().any(|r| r.start == BLOCK1_ADDR && r.len == 64),
            "the block is read whole: {read:?}"
        );
        assert!(!read_any(&read, BLOCK0_ADDR, 64), "block 0 is not read");
        assert_eq!(heap.object(&source, &next, &mut reads).unwrap(), [0; 4]);
        assert_eq!(source.reads(), read, "a second object is not read again");

        // Changed without a new checksum.
        let mut stale = buf.clone();
        stale[at] = 0x00;
        let m = parse_message(parse_then_read(&stale, &id));
        assert!(
            m.starts_with("fractal heap direct block checksum mismatch"),
            "{m}"
        );
        // The checksum's own bytes changed.
        let mut stale = buf.clone();
        stale[BLOCK0_ADDR as usize + BLOCK_CHECKSUM] ^= 1;
        let in_block_0 = managed_id(CHECKSUMMED_PREFIX as u64, 4);
        assert!(parse_message(parse_then_read(&stale, &in_block_0)).contains("checksum mismatch"));

        // Without the flag nothing in a direct block is checked.
        let mut unflagged = buf.clone();
        unflagged[at] = 0x00;
        put(&mut unflagged, 9, &[0x00]);
        parse_then_read(&unflagged, &id).expect("a heap that keeps no direct-block checksums");
    }

    /// A damaged block no object is taken from refuses nothing: an object in
    /// another block of the heap reads, and one in the damaged block is
    /// refused (#2546). libhdf5 also checks a direct block only when it
    /// loads it for an object (`H5HF__man_dblock_protect`). The refusal is
    /// kept: a second object in the damaged block is given it again with no
    /// read of its own, and the good block is not read again either.
    #[test]
    fn a_damaged_block_refuses_only_the_objects_in_it() {
        let mut buf = frhp_indirect();
        put(&mut buf, 9, &[0x02]);
        put(&mut buf, BLOCK1_ADDR as usize + CHECKSUMMED_PREFIX, &[7; 4]);
        // Block 0 changed under its checksum.
        buf[BLOCK0_ADDR as usize + CHECKSUMMED_PREFIX] ^= 1;
        let source = Recording::new(buf.as_slice());
        let mut heap = FractalHeap::parse(&source, HEAP_ADDR, 8, 8, &mut ClaimedRanges::default())
            .expect("no direct block is read by the parse");
        let mut file = ClaimedRanges::default();
        let mut reads = HeapReads::new(&mut file);
        let off_the_path = managed_id(64 + CHECKSUMMED_PREFIX as u64, 4);
        assert_eq!(
            heap.object(&source, &off_the_path, &mut reads).unwrap(),
            [7; 4]
        );
        assert!(!read_any(&source.reads(), BLOCK0_ADDR, 64));
        for at in [CHECKSUMMED_PREFIX, CHECKSUMMED_PREFIX + 4] {
            let on_the_path = managed_id(at as u64, 4);
            let m = parse_message(heap.object(&source, &on_the_path, &mut reads));
            assert!(
                m.starts_with("fractal heap direct block checksum mismatch"),
                "{m}"
            );
        }
        let block_reads = |reads: &[ByteRange], at: u64| {
            reads
                .iter()
                .filter(|r| r.start == at && r.len == 64)
                .count()
        };
        let reads = source.reads();
        assert_eq!(block_reads(&reads, BLOCK0_ADDR), 1, "{reads:?}");
        assert_eq!(block_reads(&reads, BLOCK1_ADDR), 1, "{reads:?}");
        // The good block is held; the damaged one, refused, holds nothing.
        assert_eq!(heap.held.bytes(), 64);

        // The same in a heap that keeps no checksums, whose blocks are
        // checked by their signature, back-pointer and offset.
        let mut buf = frhp_indirect();
        put(&mut buf, BLOCK1_ADDR as usize + BLOCK_PREFIX, &[7; 4]);
        put(&mut buf, BLOCK0_ADDR as usize + 5, &0x9999u64.to_le_bytes());
        let mut heap =
            FractalHeap::parse(&buf, HEAP_ADDR, 8, 8, &mut ClaimedRanges::default()).unwrap();
        let mut file = ClaimedRanges::default();
        let mut reads = HeapReads::new(&mut file);
        let off_the_path = managed_id(64 + BLOCK_PREFIX as u64, 4);
        assert_eq!(
            heap.object(&buf, &off_the_path, &mut reads).unwrap(),
            [7; 4]
        );
        let on_the_path = managed_id(BLOCK_PREFIX as u64, 4);
        assert_eq!(
            parse_message(heap.object(&buf, &on_the_path, &mut reads)),
            "fractal-heap direct block back-pointer mismatch"
        );
    }

    /// A failed read of a block's source is not kept as the block's
    /// refusal: the block is read again for the next object, and reads
    /// then (#2546), as a shared heap is tried again (#2584).
    #[test]
    fn a_failed_read_of_a_block_is_tried_again() {
        let mut buf = frhp_indirect();
        put(&mut buf, 9, &[0x02]);
        put(&mut buf, BLOCK1_ADDR as usize + CHECKSUMMED_PREFIX, &[7; 4]);
        let mut heap =
            FractalHeap::parse(&buf, HEAP_ADDR, 8, 8, &mut ClaimedRanges::default()).unwrap();
        let id = managed_id(64 + CHECKSUMMED_PREFIX as u64, 4);
        let failing = FailsRange {
            buf: &buf,
            target: ByteRange::new(BLOCK1_ADDR, 64),
            fail: || Err(FieldglassError::Canceled),
        };
        let err = heap
            .object(
                &failing,
                &id,
                &mut HeapReads::new(&mut ClaimedRanges::default()),
            )
            .expect_err("the block's read fails");
        assert!(matches!(err, FieldglassError::Canceled), "{err:?}");
        assert_eq!(heap.held.bytes(), 0, "a block not read is not held");
        let got = heap.object(
            &buf,
            &id,
            &mut HeapReads::new(&mut ClaimedRanges::default()),
        );
        assert_eq!(got.unwrap(), [7; 4]);
        assert_eq!(heap.held.bytes(), 64);
    }

    /// The signature and version are checked before the checksum, whose
    /// error says less, and the back-pointer and offset after it.
    #[test]
    fn a_checksummed_direct_block_is_checked_in_order() {
        let mut buf = frhp_indirect();
        put(&mut buf, 9, &[0x02]);
        let block = BLOCK1_ADDR as usize;
        let id = managed_id(64 + CHECKSUMMED_PREFIX as u64, 4);
        let parse = |file: &[u8]| parse_message(parse_then_read(file, &id));
        let mut file = buf.clone();
        file[block] = b'X';
        assert!(
            parse(&file).starts_with("expected signature"),
            "{}",
            parse(&file)
        );
        let mut file = buf.clone();
        file[block + 4] = 0x80;
        let version = parse_then_read(&file, &id);
        assert!(
            matches!(&version, Err(FieldglassError::UnsupportedSection(m)) if m.contains("version 128")),
            "{:?}",
            version.err()
        );
        let mut file = buf.clone();
        file[block + 13] ^= 1;
        assert!(
            parse(&file).contains("checksum mismatch"),
            "{}",
            parse(&file)
        );
        let mut file = buf.clone();
        put(&mut file, block + 13, &65u16.to_le_bytes());
        assert_eq!(parse(&file), "fractal-heap direct block offset mismatch");
    }

    /// Two checksummed blocks that overlap in the file are refused at the
    /// second: each is held whole, so the blocks held at once are distinct
    /// bytes of the file. Their offsets agree with the table, and each
    /// checksum matches: the second block starts in the last 8 bytes of the
    /// first, and its checksum lies past the first's end.
    #[test]
    fn overlapping_checksummed_direct_blocks_are_refused() {
        let mut buf = frhp_indirect();
        let second = BLOCK0_ADDR as usize + 56;
        put(&mut buf, 0x100 + 15 + 8, &(second as u64).to_le_bytes());
        put(&mut buf, second, SIG_FRACTAL_DIRECT);
        put(&mut buf, second + 5, &HEAP_ADDR.to_le_bytes());
        put(&mut buf, second + 13, &64u16.to_le_bytes());
        put(&mut buf, 9, &[0x02]);
        let m = parse_message(FractalHeap::parse(
            &buf,
            HEAP_ADDR,
            8,
            8,
            &mut ClaimedRanges::default(),
        ));
        assert!(m.contains("overlaps one already read"), "{m}");
    }

    /// A filtered heap's checksum covers the decoded block, as libhdf5
    /// computes it: a block whose decoded bytes changed, compressed again
    /// under the old checksum, is refused after the decode.
    #[test]
    fn a_checksummed_filtered_block_is_checked_after_its_decode() {
        let payload = [0xDEu8, 0xAD, 0xBE, 0xEF];
        let mut image = fhdb_image(64, HEAP_ADDR, &[]);
        image[CHECKSUMMED_PREFIX..CHECKSUMMED_PREFIX + 4].copy_from_slice(&payload);
        seal_image(&mut image);
        let id = managed_id(CHECKSUMMED_PREFIX as u64, payload.len());
        let read_of = |image: &[u8], flags: u8| {
            let on_disk = zlib(image);
            let mut buf =
                frhp_filtered_single(&on_disk, on_disk.len(), 0, &deflate_pipeline_body());
            put(&mut buf, 9, &[flags]);
            parse_then_read(&buf, &id)
        };
        let got = read_of(&image, 0x02).expect("the sealed block decodes");
        assert_eq!(got, payload);

        let mut changed = image.clone();
        changed[CHECKSUMMED_PREFIX] = 0x00;
        let m = parse_message(read_of(&changed, 0x02));
        assert!(
            m.starts_with("fractal heap direct block checksum mismatch"),
            "{m}"
        );
        read_of(&changed, 0x00).expect("a heap that keeps no direct-block checksums");
    }

    /// A version-2 B-tree leaf or internal node whose checksum does not
    /// match its records and pointers is refused before any record is
    /// returned (#2518), and the checksum sits after the records and
    /// pointers, not at the end of the node.
    #[test]
    fn a_btree_node_that_fails_its_checksum_is_refused() {
        let rs = 11;
        let (leaf0, leaf1) = (0x40 + NODE_SIZE, 0x40 + 2 * NODE_SIZE);
        let mut buf = vec![0u8; 0x40 + 3 * NODE_SIZE];
        btree_v2_header(&mut buf, 8, rs, 1, 0x40, 1);
        write_internal(
            &mut buf,
            0x40,
            rs,
            &[vec![0xBB; rs]],
            &[(leaf0 as u64, 1, 0), (leaf1 as u64, 1, 0)],
            false,
        );
        write_leaf(&mut buf, leaf0, rs, &[vec![0xAA; rs]]);
        write_leaf(&mut buf, leaf1, rs, &[vec![0xCC; rs]]);
        let records =
            |file: &[u8]| btree_v2_records(file, 0, 8, 8, BTreeRole::Links, &|_, _| Ok(()));
        records(&buf).expect("the sealed tree reads");
        // Internal: 6 + 11 + 2 * (8 + 1) = 35; leaf: 6 + 11 = 17.
        for (node, end, what) in [
            (0x40, 35, "internal"),
            (leaf0, 17, "leaf"),
            (leaf1, 17, "leaf"),
        ] {
            let stored = u32::from_le_bytes(buf[node + end..node + end + 4].try_into().unwrap());
            assert_eq!(
                stored,
                checksum_lookup3(&buf[node..node + end]),
                "{what} at {node}"
            );
            for at in [node + 6, node + end - 1, node + end] {
                let mut file = buf.clone();
                file[at] ^= 1;
                match records(&file) {
                    Err(FieldglassError::Parse(m)) => assert!(
                        m.starts_with(&format!("version 2 B-tree {what} node checksum mismatch")),
                        "{m}"
                    ),
                    other => panic!("{what} at {at}: {other:?}"),
                }
            }
            // Past the checksum is unused node space.
            let mut file = buf.clone();
            file[node + end + 4] ^= 1;
            records(&file).expect("past the checksum");
        }
    }

    /// A fractal heap indirect block whose checksum does not match its bytes
    /// is refused before any field it covers is used (#2518): a changed
    /// stored checksum alone, which leaves every field intact, and a changed
    /// child address, which the checksum is the only check on.
    #[test]
    fn an_indirect_block_that_fails_its_checksum_is_refused() {
        let buf = frhp_indirect();
        let ib = INDIRECT_ADDR as usize;
        // sig(4) ver(1) heap address(8) block offset(2), two 8-byte entries.
        let end = 5 + 8 + 2 + 2 * 8;
        let stored = u32::from_le_bytes(buf[ib + end..ib + end + 4].try_into().unwrap());
        assert_eq!(stored, checksum_lookup3(&buf[ib..ib + end]));
        let object = |file: &[u8]| {
            let mut heap =
                FractalHeap::parse(file, HEAP_ADDR, 8, 8, &mut ClaimedRanges::default())?;
            heap.object(
                file,
                &managed_id(64 + BLOCK_PREFIX as u64, 4),
                &mut HeapReads::new(&mut ClaimedRanges::default()),
            )
        };
        object(&buf).expect("the sealed heap reads");
        // The stored checksum, and the high byte of the second block's address.
        for at in [ib + end, ib + end - 1] {
            let mut file = buf.clone();
            file[at] ^= 1;
            match object(&file) {
                Err(FieldglassError::Parse(m)) => assert!(
                    m.starts_with("fractal heap indirect block checksum mismatch"),
                    "{at}: {m}"
                ),
                other => panic!("{at}: {other:?}"),
            }
        }
    }

    // --- The bytes one heap holds (#2584) -------------------------------

    use super::held_heaps::{self, BLOCKS_AT, Checksummed, Deflated};

    /// Whether any of `reads` touches the `len` bytes at `start`.
    fn read_any(reads: &[ByteRange], start: u64, len: u64) -> bool {
        reads
            .iter()
            .any(|r| r.start < start + len && start < r.start + r.len)
    }

    /// A filtered heap at 0 of `count` deflated 16 MiB zero blocks, and the
    /// address and stored length of each.
    fn filtered_zero_blocks(count: u64) -> (Vec<u8>, Vec<(u64, u64)>) {
        let mut buf = Vec::new();
        let stored = held_heaps::filtered(&mut buf, 0, count, &Deflated::new());
        (buf, stored)
    }

    /// Take from `heap` the object in each of its first `count` blocks, in
    /// order, and give what each read returned.
    fn one_object_a_block<S: ByteSource + ?Sized>(
        heap: &mut FractalHeap,
        source: &S,
        count: u64,
    ) -> Vec<Result<Vec<u8>, FieldglassError>> {
        let mut file = ClaimedRanges::default();
        let mut reads = HeapReads::new(&mut file);
        (0..count)
            .map(|index| {
                let id = held_heaps::object_id(index * held_heaps::BLOCK + 17, 4);
                heap.object(source, &id, &mut reads)
            })
            .collect()
    }

    /// A filtered heap whose blocks decode past the bytes this reader holds
    /// of one heap is refused as past its limit at the block that crosses
    /// it, which is never read, so never decoded, nor any after it (#2584).
    /// The parse reads no block, and each is charged when an object is
    /// first taken from it (#2546). Each block is under the 64 MiB one block
    /// may decode to, and the file is under 300 KiB. Sixteen blocks, exactly
    /// the limit, are read. The refusal is kept, so the block that crossed
    /// the limit is refused again with no read.
    #[test]
    fn a_filtered_heap_past_the_bytes_it_may_hold_is_refused() {
        let (buf, stored) = filtered_zero_blocks(18);
        assert!(buf.len() < 300 << 10, "{}", buf.len());
        let source = Recording::new(buf.as_slice());
        let mut heap = FractalHeap::parse(&source, HEAP_ADDR, 8, 8, &mut ClaimedRanges::default())
            .expect("the parse reads no block");
        assert_eq!(heap.blocks.len(), 18);
        for &(at, len) in &stored {
            assert!(!read_any(&source.reads(), at, len), "{at}");
        }
        let got = one_object_a_block(&mut heap, &source, 18);
        for (index, got) in got.iter().enumerate() {
            match got {
                Ok(object) if index < 16 => assert_eq!(object, &[0; 4]),
                Err(err) if index >= 16 => assert_eq!(
                    limit_of(err),
                    Some((HEAP_HELD_BYTES, MAX_HEAP_HELD_BYTES)),
                    "{err:?}"
                ),
                other => panic!("block {index}: {other:?}"),
            }
        }
        assert_eq!(heap.held.bytes(), MAX_HEAP_HELD_BYTES);
        let reads = source.reads();
        for (index, &(at, len)) in stored.iter().enumerate() {
            assert_eq!(read_any(&reads, at, len), index < 16, "block {index}");
        }
        let again = one_object_a_block(&mut heap, &source, 17);
        assert!(again[16].is_err());
        assert_eq!(source.reads(), reads, "no block is read twice");
    }

    /// The same for an unfiltered checksummed heap, whose blocks are read
    /// whole to check them (#2518) and kept: past the bytes this reader
    /// holds of one heap the block that crosses the limit is refused and
    /// never read, nor any after it (#2584). Over a source read by range the
    /// file's size bounds nothing. Sixteen blocks are read, each when an
    /// object is first taken from it (#2546).
    #[test]
    fn a_checksummed_heap_past_the_bytes_it_may_hold_is_refused() {
        let source = Recording::new(Checksummed::new(18));
        let mut heap = FractalHeap::parse(&source, HEAP_ADDR, 8, 8, &mut ClaimedRanges::default())
            .expect("the parse reads no block");
        let block = held_heaps::BLOCK;
        assert!(!read_any(&source.reads(), BLOCKS_AT, 18 * block));
        let got = one_object_a_block(&mut heap, &source, 18);
        for (index, got) in got.iter().enumerate() {
            assert_eq!(
                got.as_ref().map_err(limit_of).err(),
                (index >= 16).then_some(Some((HEAP_HELD_BYTES, MAX_HEAP_HELD_BYTES))),
                "block {index}"
            );
        }
        let reads = source.reads();
        for index in 0..18 {
            let at = BLOCKS_AT + index * block;
            assert_eq!(
                read_any(&reads, at + 64, block - 64),
                index < 16,
                "block {index}: {reads:?}"
            );
        }
    }

    /// A heap whose blocks pass the limit together holds only those an
    /// object is taken from (#2546): two objects in the first and last of
    /// eighteen 16 MiB blocks are both read, and the heap holds 32 MiB.
    #[test]
    fn a_heap_holds_only_the_blocks_read_from() {
        let source = Recording::new(Checksummed::new(18));
        let mut heap =
            FractalHeap::parse(&source, HEAP_ADDR, 8, 8, &mut ClaimedRanges::default()).unwrap();
        let mut file = ClaimedRanges::default();
        let mut reads = HeapReads::new(&mut file);
        let block = held_heaps::BLOCK;
        for index in [0, 17] {
            // Past the block's prefix and checksum.
            let id = held_heaps::object_id(index * block + 21, 4);
            assert_eq!(heap.object(&source, &id, &mut reads).unwrap(), [0; 4]);
        }
        assert_eq!(heap.held.bytes(), 2 * block);
        let read: u64 = source.reads().iter().map(|r| r.len).sum();
        assert!(read < 2 * block + (64 << 10), "{read}");
    }

    /// A block that crosses the held-bytes limit and is also damaged, past
    /// the end of the file or over a block already read, is damage, not a
    /// heap past the limit: a heap is checked against what it holds only
    /// once the block lies in the file and is its own (#1017, #2584).
    #[test]
    fn a_damaged_block_that_crosses_the_held_limit_is_damage() {
        fn damage<T>(got: Result<T, FieldglassError>, case: &str) {
            let err = got
                .err()
                .unwrap_or_else(|| panic!("{case}: the heap parsed"));
            assert!(limit_of(&err).is_none(), "{case}: {err:?}");
            assert!(matches!(err, FieldglassError::Parse(_)), "{case}: {err:?}");
        }
        let parse = |file: &[u8]| {
            FractalHeap::parse(file, HEAP_ADDR, 8, 8, &mut ClaimedRanges::default()).map(|_| ())
        };
        let entry = held_heaps::entry_at(0, true, 16);
        let (buf, stored) = filtered_zero_blocks(18);
        let mut past_end = buf.clone();
        let end = past_end.len() as u64 - 10;
        past_end[entry..entry + 8].copy_from_slice(&end.to_le_bytes());
        held_heaps::seal_root(&mut past_end, 0, true);
        damage(parse(&past_end), "filtered, past the end");
        let mut over = buf;
        over[entry..entry + 8].copy_from_slice(&stored[0].0.to_le_bytes());
        held_heaps::seal_root(&mut over, 0, true);
        damage(parse(&over), "filtered, over block 0");

        let short = Checksummed {
            count: 16,
            ..Checksummed::new(18)
        };
        damage(
            FractalHeap::parse(&short, HEAP_ADDR, 8, 8, &mut ClaimedRanges::default()).map(|_| ()),
            "checksummed, past the end",
        );
        let mut over = Checksummed::new(18);
        let entry = held_heaps::entry_at(0, false, 16);
        over.head[entry..entry + 8].copy_from_slice(&BLOCKS_AT.to_le_bytes());
        held_heaps::seal_root(&mut over.head, 0, false);
        damage(
            FractalHeap::parse(&over, HEAP_ADDR, 8, 8, &mut ClaimedRanges::default()).map(|_| ()),
            "checksummed, over block 0",
        );
    }
}

/// Heaps of 16 MiB blocks of zeros, one row of a root indirect block, for
/// the tests of [`MAX_HEAP_HELD_BYTES`] here and in `shared` (#2584).
/// Sizes of offsets and lengths are 8, and heap IDs are 8 bytes: flags, a
/// 4-byte offset and a 3-byte length.
#[cfg(test)]
pub(crate) mod held_heaps {
    use super::*;
    use fieldglass_core::bytes::ByteRange;
    use std::borrow::Cow;

    /// Each block's size: 16 of them reach [`MAX_HEAP_HELD_BYTES`].
    pub(crate) const BLOCK: u64 = 1 << 24;
    /// Where, from its header, a heap keeps its root indirect block.
    const ROOT: u64 = 0x200;
    /// Where a [`Checksummed`] heap's blocks start.
    pub(crate) const BLOCKS_AT: u64 = 0x1000;
    /// Columns in the one row, more than any heap here uses.
    const WIDTH: usize = 32;
    /// A block's signature, version, heap address and 4-byte offset.
    const PREFIX: usize = 17;

    /// Store at `at + len` the lookup3 checksum of the `len` bytes at `at`.
    fn seal(buf: &mut [u8], at: usize, len: usize) {
        let sum = checksum_lookup3(&buf[at..at + len]);
        buf[at + len..at + len + 4].copy_from_slice(&sum.to_le_bytes());
    }

    /// Write at `base` the header of a heap with `flags` and, when not
    /// empty, the I/O filter `pipeline`, and its root indirect block with
    /// no entries yet.
    fn header(buf: &mut [u8], base: u64, flags: u8, pipeline: &[u8]) {
        let b = base as usize;
        let mut put =
            |at: usize, data: &[u8]| buf[b + at..b + at + data.len()].copy_from_slice(data);
        put(0, SIG_FRACTAL_HEAP);
        put(5, &8u16.to_le_bytes()); // heap ID length
        put(7, &(pipeline.len() as u16).to_le_bytes());
        put(9, &[flags]);
        put(110, &(WIDTH as u16).to_le_bytes());
        put(112, &BLOCK.to_le_bytes()); // starting block size
        put(120, &BLOCK.to_le_bytes()); // max direct block size
        put(128, &32u16.to_le_bytes()); // 4-byte block offsets
        put(132, &(base + ROOT).to_le_bytes());
        put(140, &1u16.to_le_bytes()); // rows
        put(154, pipeline);
        let r = ROOT as usize;
        put(r, SIG_FRACTAL_INDIRECT);
        put(r + 5, &base.to_le_bytes()); // back to the header
        let len = 142
            + if pipeline.is_empty() {
                0
            } else {
                12 + pipeline.len()
            };
        seal(buf, b, len);
    }

    /// Where entry `index` of the root block of the heap at `base` is.
    pub(crate) fn entry_at(base: u64, filtered: bool, index: usize) -> usize {
        (base + ROOT) as usize + PREFIX + index * if filtered { 20 } else { 8 }
    }

    /// Seal the root indirect block of the heap at `base` again.
    pub(crate) fn seal_root(buf: &mut [u8], base: u64, filtered: bool) {
        let at = (base + ROOT) as usize;
        seal(buf, at, entry_at(base, filtered, WIDTH) - at);
    }

    /// The first bytes of block `index` of the heap at `base`.
    fn prefix(base: u64, index: u64) -> [u8; PREFIX] {
        let mut p = [0u8; PREFIX];
        p[..4].copy_from_slice(SIG_FRACTAL_DIRECT);
        p[5..13].copy_from_slice(&base.to_le_bytes());
        p[13..].copy_from_slice(&((index * BLOCK) as u32).to_le_bytes());
        p
    }

    /// The managed heap ID of `len` bytes at heap offset `offset`.
    pub(crate) fn object_id(offset: u64, len: u32) -> [u8; 8] {
        let mut id = [0u8; 8];
        id[1..5].copy_from_slice(&(offset as u32).to_le_bytes());
        id[5..].copy_from_slice(&len.to_le_bytes()[..3]);
        id
    }

    /// Deflated blocks of zeros. Compressing 16 MiB is slow in a debug
    /// build, so the zeros past the prefix are compressed once and every
    /// block is that stream behind a stored deflate block of its own
    /// prefix, with the zlib header and the Adler-32 of its whole image
    /// (RFC 1950, RFC 1951 3.2.4).
    pub(crate) struct Deflated {
        tail: Vec<u8>,
    }

    impl Deflated {
        pub(crate) fn new() -> Self {
            let zeros = vec![0u8; BLOCK as usize - PREFIX];
            Self {
                tail: miniz_oxide::deflate::compress_to_vec(&zeros, 9),
            }
        }

        fn block(&self, base: u64, index: u64) -> Vec<u8> {
            let prefix = prefix(base, index);
            let mut out = vec![0x78, 0x01, 0x00];
            out.extend_from_slice(&(PREFIX as u16).to_le_bytes());
            out.extend_from_slice(&(!(PREFIX as u16)).to_le_bytes());
            out.extend_from_slice(&prefix);
            out.extend_from_slice(&self.tail);
            // Adler-32: the prefix byte by byte, then zeros, which leave `a`
            // as it is and add it to `b` once each.
            let (mut a, mut b) = (1u64, 0u64);
            for &byte in &prefix {
                a = (a + u64::from(byte)) % 65521;
                b = (b + a) % 65521;
            }
            b = (b + (BLOCK - PREFIX as u64) * a) % 65521;
            out.extend_from_slice(&(((b << 16) | a) as u32).to_be_bytes());
            out
        }
    }

    /// Write at `base` a deflate-filtered heap of `count` blocks, whose
    /// stored blocks are appended to `buf`, and return the address and
    /// stored length of each. `buf` grows to hold the header and root
    /// block, which take the 4 KiB from `base`.
    pub(crate) fn filtered(
        buf: &mut Vec<u8>,
        base: u64,
        count: u64,
        deflated: &Deflated,
    ) -> Vec<(u64, u64)> {
        let deflate = [2, 1, 1, 0, 0, 0, 1, 0, 6, 0, 0, 0];
        if (buf.len() as u64) < base + BLOCKS_AT {
            buf.resize((base + BLOCKS_AT) as usize, 0);
        }
        header(buf, base, 0, &deflate);
        let mut stored = Vec::new();
        for index in 0..WIDTH {
            let entry = entry_at(base, true, index);
            if (index as u64) < count {
                let block = deflated.block(base, index as u64);
                let (at, len) = (buf.len() as u64, block.len() as u64);
                buf.extend_from_slice(&block);
                buf[entry..entry + 8].copy_from_slice(&at.to_le_bytes());
                buf[entry + 8..entry + 16].copy_from_slice(&len.to_le_bytes());
                stored.push((at, len));
            } else {
                buf[entry..entry + 8].copy_from_slice(&u64::MAX.to_le_bytes());
            }
        }
        seal_root(buf, base, true);
        stored
    }

    /// A source of a checksummed heap at 0 whose header and root block are
    /// `head` and whose `count` blocks of zeros, from [`BLOCKS_AT`], are
    /// made and sealed when read, so a test holds only what the reader does.
    pub(crate) struct Checksummed {
        pub(crate) head: Vec<u8>,
        pub(crate) count: u64,
    }

    impl Checksummed {
        /// A heap whose root names `count` blocks.
        pub(crate) fn new(count: u64) -> Self {
            let mut head = vec![0u8; BLOCKS_AT as usize];
            header(&mut head, 0, 0x02, &[]);
            for index in 0..WIDTH {
                let entry = entry_at(0, false, index);
                let addr = if (index as u64) < count {
                    BLOCKS_AT + index as u64 * BLOCK
                } else {
                    u64::MAX
                };
                head[entry..entry + 8].copy_from_slice(&addr.to_le_bytes());
            }
            seal_root(&mut head, 0, false);
            Self { head, count }
        }

        /// Block `index`, sealed: the checksum follows the prefix and
        /// covers the block with its own bytes as zero.
        fn block(index: u64) -> Vec<u8> {
            let mut image = vec![0u8; BLOCK as usize];
            image[..PREFIX].copy_from_slice(&prefix(0, index));
            let sum = checksum_lookup3(&image);
            image[PREFIX..PREFIX + 4].copy_from_slice(&sum.to_le_bytes());
            image
        }
    }

    impl ByteSource for Checksummed {
        fn size(&self) -> u64 {
            BLOCKS_AT + self.count * BLOCK
        }

        fn read(&self, range: ByteRange) -> Result<Cow<'_, [u8]>, FieldglassError> {
            let end = range.start + range.len;
            assert!(end <= self.size(), "{range:?}");
            let mut out = vec![0u8; range.len as usize];
            let head = self.head.len() as u64;
            if range.start < head {
                let to = end.min(head);
                out[..(to - range.start) as usize]
                    .copy_from_slice(&self.head[range.start as usize..to as usize]);
            }
            for index in 0..self.count {
                let start = BLOCKS_AT + index * BLOCK;
                let (from, to) = (range.start.max(start), end.min(start + BLOCK));
                if from < to {
                    let image = Self::block(index);
                    out[(from - range.start) as usize..(to - range.start) as usize]
                        .copy_from_slice(&image[(from - start) as usize..(to - start) as usize]);
                }
            }
            Ok(Cow::Owned(out))
        }
    }
}

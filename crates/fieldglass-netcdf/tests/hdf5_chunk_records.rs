//! A chunk index is held to the chunk grid before any chunk is read (#837,
//! ADR-0013).
//!
//! The fixtures come from `tools/build_hdf5_duplicate_chunk_fixture.py`;
//! provenance in `tests/fixtures/NOTICE.md`. Each holds a `(1,)` or `(2,)`
//! `uint8` dataset `v` under a version-1 chunk B-tree.
//!
//! Decoding goes through a recording source, so "read once" is counted, not
//! timed: the duplicated index used to inflate its one 16 MB chunk per record,
//! about 10.6 s on the fuzz build for these 16 records.

mod hdf5_support;

use fieldglass_core::ByteSource;
use fieldglass_core::testing::Recording;
use fieldglass_netcdf::NetcdfReader;
use hdf5_support::{checksum_end, dataset_index, dataset_names, patch_resealed};

/// One element in one gzip chunk of 16 Mi elements: legal for an extendable
/// dataset, and placed without walking the rest of the chunk.
const OVERSIZED: &[u8] = include_bytes!("fixtures/hdf5_oversized_chunk.h5");
/// The same file with an index naming that chunk 16 times (4 × 4 B-tree).
const DUPLICATED: &[u8] = include_bytes!("fixtures/hdf5_duplicate_chunk_records.h5");
/// `(16, 1)` with one stored chunk that the index names at all 16 origins.
const SHARED: &[u8] = include_bytes!("fixtures/hdf5_shared_chunk_records.h5");
/// [`SHARED`] with record `i`'s filter mask raised by `2i`: bits above the one
/// gzip filter, which decode identically.
const SHARED_MASKS: &[u8] = include_bytes!("fixtures/hdf5_shared_chunk_records_masks.h5");
/// [`SHARED`] with record `i`'s stored size raised by `i` bytes.
const SHARED_SIZES: &[u8] = include_bytes!("fixtures/hdf5_shared_chunk_records_sizes.h5");
/// [`CONFLICTING`] with its first two records swapped; libhdf5 reads `[7, 9]`.
const CONFLICTING_SWAPPED: &[u8] =
    include_bytes!("fixtures/hdf5_conflicting_chunk_records_swapped.h5");
/// `[1, 2, 3, 4]` in chunks of two, with a record at origin 1, off the grid.
const OFF_GRID: &[u8] = include_bytes!("fixtures/hdf5_off_grid_chunk_record.h5");
/// `[7, 9]` plus a record at origin 5, outside the shape, addressed past the
/// end of the file.
const OUTSIDE: &[u8] = include_bytes!("fixtures/hdf5_outside_chunk_record.h5");
/// `[7, 9]` with an index naming chunks A and B both at origin 0.
const CONFLICTING: &[u8] = include_bytes!("fixtures/hdf5_conflicting_chunk_records.h5");

/// Decode `v`, the only root dataset, through `source`.
///
/// The reader opens over `source` too, so the header and the traversal are
/// read through it before the decode; the decode's chunk fetch is still the
/// last prefetch batch.
fn decode_v<S: ByteSource>(_bytes: &[u8], source: &S) -> Result<Vec<Option<f64>>, String> {
    let reader = NetcdfReader::from_source(source).expect("recognized NetCDF");
    assert_eq!(dataset_names(&reader), ["v"], "one dataset, `v`");
    reader.decode_variable_raw(0).map_err(|e| e.to_string())
}

#[test]
fn an_oversized_chunk_places_its_one_element() {
    // h5py reads [7] (`hdf5_oversized_chunk.h5.oracle.json`).
    let source = Recording::new(OVERSIZED);
    assert_eq!(decode_v(OVERSIZED, &source), Ok(vec![Some(7.0)]));
}

#[test]
fn identical_chunk_records_are_read_once() {
    let source = Recording::new(DUPLICATED);
    // libhdf5 reads [7] too: every record names the same chunk.
    assert_eq!(decode_v(DUPLICATED, &source), Ok(vec![Some(7.0)]));

    // The chunk fetch is one batch naming the chunk once, and the chunk is read
    // once, where it used to be read and inflated for each of its 16 records.
    let batches = source.prefetches();
    let plan = batches.last().expect("the chunk fetch is planned");
    assert_eq!(plan.len(), 1, "one chunk in the plan: {plan:?}");
    let reads = source.reads().iter().filter(|r| **r == plan[0]).count();
    assert_eq!(reads, 1, "the chunk's bytes are read once");
}

#[test]
fn a_chunk_named_at_many_origins_is_read_once() {
    // Legal, and libhdf5 reads sixteen 7s. Each origin gets the chunk's first
    // element, so every value is 7, but the chunk is inflated once rather than
    // once per origin.
    let source = Recording::new(SHARED);
    assert_eq!(decode_v(SHARED, &source), Ok(vec![Some(7.0); 16]));
    let batches = source.prefetches();
    let plan = batches.last().expect("the chunk fetch is planned");
    assert_eq!(plan.len(), 1, "one stored chunk in the plan: {plan:?}");
    let reads = source.reads().iter().filter(|r| **r == plan[0]).count();
    assert_eq!(reads, 1, "the chunk's bytes are read once");
}

#[test]
fn filter_mask_bits_past_the_pipeline_do_not_split_a_chunk() {
    // libhdf5 reads sixteen 7s. The pipeline has one filter, so only mask bit
    // 0 means anything, and the chunk is still inflated once (#888).
    let source = Recording::new(SHARED_MASKS);
    assert_eq!(decode_v(SHARED_MASKS, &source), Ok(vec![Some(7.0); 16]));
    let batches = source.prefetches();
    let plan = batches.last().expect("the chunk fetch is planned");
    assert_eq!(plan.len(), 1, "one stored chunk in the plan: {plan:?}");
    let reads = source.reads().iter().filter(|r| **r == plan[0]).count();
    assert_eq!(reads, 1, "the chunk's bytes are read once");
}

#[test]
fn one_stored_chunk_with_several_sizes_is_refused() {
    // libhdf5 reads sixteen 7s: zlib stops at its stream's end, so the extra
    // bytes change nothing for gzip. Reading each stated size would inflate the
    // chunk once per record, and for another pipeline (fletcher32's trailing
    // checksum) the sizes would decode differently, so the index is refused:
    // a known divergence (ADR-0013).
    let source = Recording::new(SHARED_SIZES);
    let err = decode_v(SHARED_SIZES, &source).expect_err("sixteen sizes for one chunk");
    assert!(err.contains("twice with different storage"), "{err}");
    // The stored chunk is 16,318 bytes; every metadata read is far smaller.
    let decoded = source.reads().iter().filter(|r| r.len >= 16_000).count();
    assert_eq!(decoded, 0, "no chunk is read before the refusal");
}

#[test]
fn two_chunks_at_one_origin_are_refused() {
    // libhdf5 2.0.0 reads [9, 9], the last record at origin 0, and [7, 9] with
    // the first two records swapped (`hdf5_conflicting_chunk_records.h5
    // .oracle.json`). Which value origin 0 holds is not in the file, so the
    // reader refuses rather than pick one: the divergence ADR-0013 records.
    let source = Recording::new(CONFLICTING);
    let err = decode_v(CONFLICTING, &source).expect_err("an ambiguous index");
    assert!(err.contains("two different chunks at origin [0]"), "{err}");
}

#[test]
fn the_public_reader_decodes_the_duplicated_index() {
    // The same answer through `decode_variable_raw`, the entry point the issue
    // names.
    let reader = NetcdfReader::from_bytes(DUPLICATED.to_vec()).expect("parse");
    // `v` is the only dataset, so it is variable 0.
    let values = reader.decode_variable_raw(0).expect("decodes");
    assert_eq!(values, vec![Some(7.0)]);
}

#[test]
fn the_swapped_conflict_is_refused_too() {
    // The evidence for the divergence: the same records in another order make
    // libhdf5 read `[7, 9]` instead of `[9, 9]`
    // (`hdf5_conflicting_chunk_records_swapped.h5.oracle.json`). The reader's
    // answer does not depend on the order: both are refused.
    let source = Recording::new(CONFLICTING_SWAPPED);
    let err = decode_v(CONFLICTING_SWAPPED, &source).expect_err("an ambiguous index");
    assert!(err.contains("two different chunks at origin [0]"), "{err}");
}

#[test]
fn an_off_grid_origin_inside_the_shape_is_refused() {
    // libhdf5 refuses it too: "bad coordinate offset"
    // (`hdf5_off_grid_chunk_record.h5.oracle.json`).
    let source = Recording::new(OFF_GRID);
    let err = decode_v(OFF_GRID, &source).expect_err("origin 1, chunk edge 2");
    assert!(err.contains("not on the chunk grid"), "{err}");
}

#[test]
fn a_record_outside_the_shape_is_never_read() {
    // libhdf5 reads `[7, 9]` (`hdf5_outside_chunk_record.h5.oracle.json`). The
    // record at origin 5 names an address past the end of the file, so
    // reading it would fail; nothing reaches it.
    let source = Recording::new(OUTSIDE);
    assert_eq!(decode_v(OUTSIDE, &source), Ok(vec![Some(7.0), Some(9.0)]));
    let len = OUTSIDE.len() as u64;
    let past_end: Vec<_> = source
        .reads()
        .into_iter()
        .filter(|r| r.start >= len)
        .collect();
    assert!(past_end.is_empty(), "read past the end: {past_end:?}");
}

/// Bytes in each hand-built node of [`DUPLICATED`]: a 24-byte header, then
/// room for 64 children and 65 keys of 24 bytes, as libhdf5 reads a node with
/// the default K of 32. The builder appends the leaf and then the root, so
/// the root ends the file and the leaf is just before it.
const NODE_BYTES: usize = 24 + 64 * 8 + 65 * 24;
/// Where [`DUPLICATED`]'s level-0 leaf starts.
const LEAF: usize = DUPLICATED.len() - 2 * NODE_BYTES;
/// Where [`DUPLICATED`]'s level-1 root starts.
const ROOT: usize = DUPLICATED.len() - NODE_BYTES;
/// A node header: signature, node type, level, entry count, two siblings.
const NODE_HEADER: usize = 24;
/// One entry of a rank-1 chunk node: a 24-byte key, then the child address.
const ENTRY: usize = 24 + 8;
/// The superblock's end-of-file address field.
const EOF_FIELD: usize = 40;

fn set_u64(bytes: &mut [u8], at: usize, value: u64) {
    bytes[at..at + 8].copy_from_slice(&value.to_le_bytes());
}

/// [`DUPLICATED`], checked to hold its two nodes where the builder put them.
fn duplicated() -> Vec<u8> {
    let bytes = DUPLICATED.to_vec();
    for (node, level) in [(LEAF, 0), (ROOT, 1)] {
        assert_eq!(&bytes[node..node + 4], b"TREE", "a node at {node}");
        assert_eq!(bytes[node + 4], 1, "a chunk node at {node}");
        assert_eq!(
            bytes[node + 5],
            level,
            "the node at {node} is level {level}"
        );
        assert_eq!(bytes[node + 6], 4, "the node at {node} has four entries");
    }
    bytes
}

/// Point the child of every entry of the node at `node` at `child`.
fn point_children(bytes: &mut [u8], node: usize, child: usize) {
    let entries = usize::from(u16::from_le_bytes([bytes[node + 6], bytes[node + 7]]));
    for i in 0..entries {
        set_u64(bytes, node + NODE_HEADER + i * ENTRY + 24, child as u64);
    }
}

/// A chunk node at `level` with `entries` children, each `child`, keyed at
/// origin 0, padded to [`NODE_BYTES`].
fn chunk_node(level: u8, entries: u16, child: usize) -> Vec<u8> {
    let key = |origin: u64| {
        let mut k = vec![0u8; 8]; // chunk size and filter mask
        k.extend_from_slice(&origin.to_le_bytes());
        k.extend_from_slice(&0u64.to_le_bytes()); // the element-byte offset
        k
    };
    let mut node = b"TREE".to_vec();
    node.push(1);
    node.push(level);
    node.extend_from_slice(&entries.to_le_bytes());
    node.extend_from_slice(&[0xFF; 16]); // no siblings
    for _ in 0..entries {
        node.extend_from_slice(&key(0));
        node.extend_from_slice(&(child as u64).to_le_bytes());
    }
    node.extend_from_slice(&key(16 * 1024 * 1024)); // past the one chunk
    node.resize(NODE_BYTES, 0);
    node
}

/// Point the data layout message at a new root, and the superblock's
/// end-of-file address at the end of `bytes`.
fn repoint_root(bytes: &mut [u8], root: usize) {
    // Data layout v3, chunked, dimensionality 2, then the B-tree address.
    let mut old = vec![3, 2, 2];
    old.extend_from_slice(&(ROOT as u64).to_le_bytes());
    let at = bytes
        .windows(old.len())
        .position(|w| w == old)
        .expect("the layout message names the root");
    set_u64(bytes, at + 3, root as u64);
    let end = bytes.len() as u64;
    set_u64(bytes, EOF_FIELD, end);
}

#[test]
fn a_root_naming_itself_is_refused_at_once() {
    // The root is level 1, so its children are leaves at level 0. A root
    // that names itself four times is a cycle, which used to be walked until
    // the visit cap, about a million nodes, and then refused (#2126).
    // libhdf5 2.0.0 refuses it too: "cyclic B-tree detected".
    let mut bytes = duplicated();
    point_children(&mut bytes, ROOT, ROOT);
    let source = Recording::new(bytes.as_slice());
    let err = decode_v(&bytes, &source).expect_err("a cyclic index");
    assert!(
        err.contains("chunk B-tree node at level 1 where its parent expects 0"),
        "{err}"
    );
    let root_reads = source
        .reads()
        .iter()
        .filter(|r| r.start == ROOT as u64)
        .count();
    assert_eq!(root_reads, 1, "the root is read once");
}

#[test]
fn a_leaf_at_level_one_naming_itself_is_refused() {
    // The NetCDF fuzz job's timeout (#2126): the leaf raised to level 1, and
    // its four children pointed at itself. libhdf5 2.0.0 refuses it too:
    // "level is not as expected, possibly corrupted".
    let mut bytes = duplicated();
    bytes[LEAF + 5] = 1;
    point_children(&mut bytes, LEAF, LEAF);
    let source = Recording::new(bytes.as_slice());
    let err = decode_v(&bytes, &source).expect_err("a cyclic index");
    assert!(
        err.contains("chunk B-tree node at level 1 where its parent expects 0"),
        "{err}"
    );
}

#[test]
fn a_child_not_one_level_below_its_parent_is_refused() {
    // A level-2 root naming the level-0 leaf once: no cycle and no sharing,
    // but the leaf is not at the level its parent says, so one of them reads
    // chunk addresses as node addresses or the reverse. Named once, the leaf
    // is caught as it is first read, not on a repeat. libhdf5 2.0.0 refuses
    // it too: "level is not as expected, possibly corrupted".
    let mut bytes = duplicated();
    bytes[ROOT + 5] = 2;
    bytes[ROOT + 6] = 1;
    // The key closing the one entry, past the chunk, so a reader that
    // searches by key, as libhdf5 does, reaches the leaf.
    set_u64(&mut bytes, ROOT + NODE_HEADER + ENTRY + 8, 16 * 1024 * 1024);
    let source = Recording::new(bytes.as_slice());
    let err = decode_v(&bytes, &source).expect_err("a leaf a level too low");
    assert!(
        err.contains("chunk B-tree node at level 0 where its parent expects 1"),
        "{err}"
    );
}

#[test]
fn a_deep_tree_of_shared_nodes_reads_each_node_once() {
    // Four levels over the leaf, each node's 64 children all naming the node
    // below: 64^4 paths to the leaf over five nodes. Every path ends at the
    // same four identical records, which ADR-0013 rule 1 reads once, so the
    // file decodes to [7], as libhdf5 2.0.0 reads it. The walk used to follow
    // every path until it refused the tree as too large (#2126).
    let mut bytes = duplicated();
    let mut nodes = vec![LEAF];
    for level in 1..=4 {
        let below = *nodes.last().expect("the leaf is first");
        let at = bytes.len();
        assert_eq!(at % 8, 0, "nodes stay 8-byte aligned");
        bytes.extend_from_slice(&chunk_node(level, 64, below));
        nodes.push(at);
    }
    let top = *nodes.last().expect("four nodes appended");
    repoint_root(&mut bytes, top);

    let source = Recording::new(bytes.as_slice());
    assert_eq!(decode_v(&bytes, &source), Ok(vec![Some(7.0)]));
    let reads = source.reads();
    for node in nodes {
        let count = reads.iter().filter(|r| r.start == node as u64).count();
        assert_eq!(count, 1, "the node at {node} is read once");
    }
}

/// A chunk node at `level` naming `children` in order, each keyed at origin
/// 0, padded to [`NODE_BYTES`].
fn node_of(level: u8, children: &[usize]) -> Vec<u8> {
    let entries = u16::try_from(children.len()).expect("at most 64 children");
    let mut node = chunk_node(level, entries, 0);
    for (i, &child) in children.iter().enumerate() {
        set_u64(&mut node, NODE_HEADER + i * ENTRY + 24, child as u64);
    }
    node
}

/// Append nodes above `below`, each naming up to 64 of the level under it,
/// until one node is left, and point the layout message at it. `level` is
/// the level of the nodes in `below`.
fn build_above(bytes: &mut Vec<u8>, mut below: Vec<usize>, mut level: u8) {
    while below.len() > 1 {
        level += 1;
        below = below
            .chunks(64)
            .map(|children| {
                let at = bytes.len();
                bytes.extend_from_slice(&node_of(level, children));
                at
            })
            .collect();
    }
    repoint_root(bytes, below[0]);
}

/// The cap on node names, as the refusal names it (#2508).
const PAST_VISITS: &str = "this file has more than 1048576 nodes named in one HDF5 chunk \
                           B-tree, which is more than this reader holds at once. The file \
                           may be fine, or it may be damaged.";

/// The cap on chunks collected, as the refusal names it (#2508).
const PAST_CHUNKS: &str = "this file has more than 1048576 chunks in one HDF5 chunk B-tree, \
                           which is more than this reader holds at once. The file may be \
                           fine, or it may be damaged.";

/// [`DUPLICATED`] with 16,128 level-1 nodes over its leaf, each naming it
/// 64 times but the last, which names it `last` times, under 252, 4 and 1
/// nodes above. The walk names each node once per entry naming it, and the
/// root once: 1 + 4 + 252 + 16,128 + 16,127 x 64 + `last` names, so 63 is
/// exactly the 1,048,576 the walk makes and 64 is one more.
fn named(last: u16) -> Vec<u8> {
    let mut bytes = duplicated();
    let level_one: Vec<usize> = (0..16_128)
        .map(|i| {
            let at = bytes.len();
            let entries = if i == 16_127 { last } else { 64 };
            bytes.extend_from_slice(&chunk_node(1, entries, LEAF));
            at
        })
        .collect();
    build_above(&mut bytes, level_one, 1);
    bytes
}

#[test]
fn a_tree_past_the_visit_cap_is_a_limit_not_damage() {
    // No cycle, and every level as its parent expects, so nothing in the
    // tree is damage the walk can see. The leaf is read once, but each name
    // of it counts, and 1,048,577 names are one past the 1,048,576 the walk
    // makes. That used to be the parse error "chunk B-tree too large or
    // cyclic". A cycle can't by itself drive the walk to the cap: each node
    // is read once, and a revisit at the wrong level is refused as damage
    // (the tests above). So what is left is a limit of this reader, and the
    // file may be fine or damaged (#2508).
    let bytes = named(64);
    let source = Recording::new(bytes.as_slice());
    let err = decode_v(&bytes, &source).expect_err("past the visit cap");
    assert!(err.starts_with(PAST_VISITS), "{err}");
    // Exactly at the cap, the walk ends and the leaf's records decode.
    let bytes = named(63);
    let source = Recording::new(bytes.as_slice());
    assert_eq!(decode_v(&bytes, &source), Ok(vec![Some(7.0)]));
}

/// [`DUPLICATED`] with 16,384 distinct leaves of 64 records each, 1,048,576
/// chunks, and `extra` more in one more leaf.
fn leaves(extra: u16) -> Vec<u8> {
    let mut bytes = duplicated();
    let mut at: Vec<usize> = (0..16_384)
        .map(|_| {
            let at = bytes.len();
            bytes.extend_from_slice(&chunk_node(0, 64, 0));
            at
        })
        .collect();
    if extra > 0 {
        at.push(bytes.len());
        bytes.extend_from_slice(&chunk_node(0, extra, 0));
    }
    build_above(&mut bytes, at, 0);
    bytes
}

#[test]
fn a_tree_past_the_chunk_cap_is_a_limit_not_damage() {
    // 1,048,577 chunks, one past the 1,048,576 the walk collects. h5py 3.16.0
    // (libhdf5 2.0.0) writes and reads back a dataset of 1,048,577 one-element
    // chunks under a version-1 B-tree, so a valid file passes this cap: it is
    // a limit of this reader, and a damaged count reads the same, so the file
    // may be fine or damaged (#2508). It was the parse error "chunk B-tree has
    // too many chunks".
    let bytes = leaves(1);
    let source = Recording::new(bytes.as_slice());
    let err = decode_v(&bytes, &source).expect_err("past the chunk cap");
    assert!(err.starts_with(PAST_CHUNKS), "{err}");
    // Exactly at the cap, the walk collects them all and the read goes on
    // past it, whatever it then makes of these records.
    let bytes = leaves(0);
    let source = Recording::new(bytes.as_slice());
    if let Err(err) = decode_v(&bytes, &source) {
        assert!(!err.starts_with(PAST_CHUNKS), "{err}");
    }
}

/// Chunk index blocks of every kind, with an undamaged `ea_control` of 400
/// chunks under an Extensible Array of an index block, data blocks and
/// secondary blocks.
const ARRAYS: &[u8] = include_bytes!("fixtures/hdf5_damaged_chunk_arrays.h5");

/// Every block of [`ARRAYS`] that starts with `signature` and whose checksum
/// holds, with its client id (byte 5) set to 1 and the checksum resealed,
/// as a writer would. `ea_control` is unfiltered, so its blocks are
/// client 0.
fn client_one(signature: &[u8; 4]) -> Vec<u8> {
    let mut file = ARRAYS.to_vec();
    let starts: Vec<usize> = (0..file.len() - 4)
        .filter(|&at| &file[at..at + 4] == signature)
        .collect();
    let mut patched = 0;
    for start in starts {
        if checksum_end(&file, start, 1 << 16).is_some() {
            assert_eq!(file[start + 5], 0, "an unfiltered block at {start}");
            patch_resealed(&mut file, start, start + 5, &[1]);
            patched += 1;
        }
    }
    assert!(patched > 0, "{signature:?}");
    file
}

/// An Extensible Array index, data or secondary block whose client id is
/// not its header's is damage, as a Fixed Array's data block is: its
/// elements would be read at the other client's width. Before #2508 the
/// reader skipped the field and read `ea_control` whole (#2508).
#[test]
fn an_extensible_array_block_of_another_client_is_damage() {
    let reader = NetcdfReader::from_bytes(ARRAYS.to_vec()).expect("opens");
    let control = dataset_index(&reader, "ea_control");
    assert!(
        reader.decode_variable_raw(control).is_ok(),
        "sound as committed"
    );
    for (signature, what) in [
        (b"EAIB", "Extensible Array index block"),
        (b"EADB", "Extensible Array data block"),
        (b"EASB", "Extensible Array secondary block"),
    ] {
        let reader = NetcdfReader::from_bytes(client_one(signature)).expect("opens");
        let err = reader
            .decode_variable_raw(dataset_index(&reader, "ea_control"))
            .expect_err("another client's block");
        assert!(
            err.to_string()
                .contains(&format!("{what} client id disagrees with its header")),
            "{what}: {err}"
        );
        let fa = dataset_index(&reader, "fa_control");
        assert!(reader.decode_variable_raw(fa).is_ok(), "{what}");
    }
}

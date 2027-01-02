//! A chunk of more elements than one field holds reads a region of it, when
//! it decodes to no more than one chunk may (#2813).
//!
//! The field cap (`MAX_FIELD_POINTS`, 64 Mi) bounds the region a read
//! returns. A chunk is bounded by the 256 MiB it may decode to
//! (`MAX_CHUNK_BYTES`) alone, as the HDF5 reader bounds one. So a `uint8`
//! chunk of 80 Mi elements (80 MiB) reads one plane of it, and so does an
//! `int16` one (160 MiB). A region past the field cap is refused as before.
//!
//! Each chunk is a zstd frame of RLE blocks built here, a few kilobytes that
//! decode to the whole chunk, so no fixture or encoder is needed. Each
//! 128 KiB block repeats one byte, and the byte changes from block to block,
//! so a value says which block, and so which plane, it came from.
//!
//! The test binary counts the bytes it holds, so every test here takes one
//! lock, and none measures another's allocations.
#![cfg(feature = "codecs")]

use std::alloc::{GlobalAlloc, Layout, System};
use std::ops::Range;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use fieldglass_core::FieldglassError;
use fieldglass_core::array::{ArrayError, ArraySource, MAX_FIELD_POINTS};
use fieldglass_core::bytes::{MemoryObjects, PrefetchedObjects};
use fieldglass_zarr::ZarrStore;

/// The system allocator, counting the bytes held and the most held at once.
struct Counting;

static HELD: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

// SAFETY: each call forwards to `System` with the same arguments, and only
// adds to or takes from the counters.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let held = HELD.fetch_add(layout.size(), Ordering::Relaxed) + layout.size();
        PEAK.fetch_max(held, Ordering::Relaxed);
        // SAFETY: the caller's contract is `System`'s.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        HELD.fetch_sub(layout.size(), Ordering::Relaxed);
        // SAFETY: the caller's contract is `System`'s.
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static COUNTING: Counting = Counting;

/// Held by every test, so a peak is one test's.
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

/// `f`'s result and the most it held at once past what was held before it.
fn peak_of<T>(f: impl FnOnce() -> T) -> (T, usize) {
    let before = HELD.load(Ordering::Relaxed);
    PEAK.store(before, Ordering::Relaxed);
    let out = f();
    (out, PEAK.load(Ordering::Relaxed) - before)
}

/// The chunk, and the array: 1280 planes of 256 x 256, 80 Mi elements, past
/// the 64 Mi one field holds.
const PLANES: u64 = 1280;
const SIDE: u64 = 256;
const PLANE: u64 = SIDE * SIDE;
const ELEMENTS: u64 = PLANES * PLANE;

/// Bytes one RLE block repeats its byte for: the most a block may hold.
const BLOCK: u64 = 128 << 10;

/// The byte block `k` repeats: never 0, so no value reads as a fill.
fn block_byte(k: u64) -> u8 {
    (1 + k % 200) as u8
}

/// One zstd frame of `len` bytes, as RLE blocks of [`BLOCK`] bytes, block
/// `k` of them all [`block_byte`]`(k)` (RFC 8878 sections 3.1.1 and
/// 3.1.1.2). The frame states no content size and a window of 128 KiB.
fn zstd_rle(len: u64) -> Vec<u8> {
    assert_eq!(len % BLOCK, 0);
    let blocks = len / BLOCK;
    // Magic; a frame header descriptor with no content size, checksum or
    // dictionary; a window descriptor of exponent 7, 2^17 bytes.
    let mut frame = vec![0x28, 0xB5, 0x2F, 0xFD, 0x00, 0x38];
    for k in 0..blocks {
        let last = u64::from(k + 1 == blocks);
        // Block size, then type 1 (RLE), then the last-block bit.
        let header = (BLOCK << 3) | (1 << 1) | last;
        frame.extend_from_slice(&header.to_le_bytes()[..3]);
        frame.push(block_byte(k));
    }
    frame
}

/// A v2 store of one array `a` of [`ELEMENTS`] elements of `dtype`, in one
/// zstd chunk, with no fill value.
fn v2_store(dtype: &str, width: u64) -> MemoryObjects {
    let zarray = format!(
        r#"{{"zarr_format": 2, "shape": [{PLANES}, {SIDE}, {SIDE}],
            "chunks": [{PLANES}, {SIDE}, {SIDE}], "dtype": "{dtype}",
            "compressor": {{"id": "zstd", "level": 1}}, "filters": null,
            "fill_value": null, "order": "C"}}"#
    );
    MemoryObjects::from_iter([
        (".zgroup", br#"{"zarr_format": 2}"#.to_vec()),
        ("a/.zarray", zarray.into_bytes()),
        ("a/0.0.0", zstd_rle(ELEMENTS * width)),
    ])
}

/// One plane, and a corner of another.
fn plane(p: u64) -> [Range<u64>; 3] {
    [p..p + 1, 0..SIDE, 0..SIDE]
}

const CORNER: [Range<u64>; 3] = [1001..1003, 10..12, 250..256];

/// A `uint8` chunk of 80 Mi elements, 80 MiB, reads one plane and a corner,
/// and the read holds the decoded chunk and little else.
#[test]
fn a_uint8_chunk_past_the_field_cap_reads_a_plane_of_it() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    assert!(ELEMENTS > MAX_FIELD_POINTS as u64);
    let objects = v2_store("|u1", 1);
    let store = ZarrStore::open(&objects).expect("the store opens");
    // A plane is 64 KiB of `uint8`, so half a block: plane `p` is block `p / 2`.
    for p in [0, 1, 1001, PLANES - 1] {
        let (values, held) = peak_of(|| store.read_region("a", &plane(p)));
        let values = values.expect("one plane reads");
        let want = f64::from(block_byte(p / 2));
        assert_eq!(values.len(), PLANE as usize);
        assert!(values.iter().all(|&v| v == Some(want)), "plane {p}");
        // The decoded chunk, 80 MiB, and the plane's 1 MiB of values, with
        // room for the decoder, whose output buffer grows as it fills and
        // so holds up to one and a half times the chunk while it does.
        // Widening the chunk to values would hold sixteen times the chunk.
        assert!(
            held < 2 * (ELEMENTS as usize) + (8 << 20),
            "plane {p}: the read held {held} bytes at its peak"
        );
        eprintln!("uint8 chunk, plane {p}: peak {held} bytes");
    }
    let corner = store.read_region("a", &CORNER).expect("a corner reads");
    let want: Vec<Option<f64>> = [500, 501]
        .into_iter()
        .flat_map(|k| [Some(f64::from(block_byte(k))); 12])
        .collect();
    assert_eq!(corner, want);
}

/// An `int16` chunk of 80 Mi elements, 160 MiB, reads the same way. A
/// plane is one block, whose byte is both halves of each element.
#[test]
fn an_int16_chunk_past_the_field_cap_reads_a_plane_of_it() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let objects = v2_store("<i2", 2);
    let store = ZarrStore::open(&objects).expect("the store opens");
    for p in [0, 1001, PLANES - 1] {
        let (values, held) = peak_of(|| store.read_region("a", &plane(p)));
        let values = values.expect("one plane reads");
        let want = f64::from(i16::from_le_bytes([block_byte(p); 2]));
        assert!(values.iter().all(|&v| v == Some(want)), "plane {p}");
        assert!(
            held < 2 * (2 * ELEMENTS as usize) + (8 << 20),
            "plane {p}: the read held {held} bytes at its peak"
        );
        eprintln!("int16 chunk, plane {p}: peak {held} bytes");
    }
}

/// A region past the field cap is refused as it was, in the same words,
/// before the chunk is fetched or decoded: the whole array, and 64 Mi and
/// one of it.
#[test]
fn a_region_past_the_field_cap_is_still_refused() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let objects = v2_store("|u1", 1);
    let store = ZarrStore::open(&objects).expect("the store opens");
    let whole = [0..PLANES, 0..SIDE, 0..SIDE];
    let (refused, held) = peak_of(|| store.read_region("a", &whole));
    let refused = refused.expect_err("the whole array is past the field cap");
    assert!(
        matches!(
            refused.kind(),
            FieldglassError::Array(ArrayError::FieldTooLarge { elements, limit })
                if *elements == ELEMENTS && *limit == MAX_FIELD_POINTS as u64
        ),
        "{refused:?}"
    );
    assert_eq!(
        refused.to_string(),
        "this read asks for 83886080 values at once, more than the 67108864 one field \
         may hold. The file may be fine, or it may be damaged."
    );
    assert!(held < 1 << 20, "the refusal held {held} bytes");
    // One plane more than the cap holds, and the cap itself, which reads.
    let past = [0..1025, 0..SIDE, 0..SIDE];
    assert!(matches!(
        store.read_region("a", &past).unwrap_err().kind(),
        FieldglassError::Array(ArrayError::FieldTooLarge { .. })
    ));
    let at = [0..1024, 0..SIDE, 0..SIDE];
    assert_eq!(
        store.read_region("a", &at).expect("the cap reads").len(),
        MAX_FIELD_POINTS
    );
}

/// `sharding_indexed` over one shard of 80 Mi `uint8` elements, in 128 inner
/// chunks of 10 planes, each its own zstd frame.
fn sharded_meta() -> String {
    format!(
        r#"{{"zarr_format": 3, "node_type": "array", "shape": [{PLANES}, {SIDE}, {SIDE}],
            "data_type": "uint8",
            "chunk_grid": {{"name": "regular",
                "configuration": {{"chunk_shape": [{PLANES}, {SIDE}, {SIDE}]}}}},
            "chunk_key_encoding": {{"name": "default"}}, "fill_value": 0,
            "codecs": [{{"name": "sharding_indexed", "configuration": {{
                "chunk_shape": [10, {SIDE}, {SIDE}],
                "codecs": [{{"name": "bytes"}},
                    {{"name": "zstd", "configuration": {{"level": 1, "checksum": false}}}}],
                "index_codecs": [{{"name": "bytes", "configuration": {{"endian": "little"}}}}],
                "index_location": "end"}}}}]}}"#
    )
}

/// The shard [`sharded_meta`] describes: inner chunk `i` is a frame whose
/// blocks start at block `5 i`, so it decodes to the same bytes as that part
/// of the unsharded chunk. Inner chunk 3 is left unwritten.
fn shard() -> Vec<u8> {
    let inner_len = 10 * PLANE;
    let mut body = Vec::new();
    let mut index = Vec::new();
    for i in 0..PLANES / 10 {
        if i == 3 {
            index.extend_from_slice(&u64::MAX.to_le_bytes());
            index.extend_from_slice(&u64::MAX.to_le_bytes());
            continue;
        }
        let first = i * inner_len / BLOCK;
        let mut frame = zstd_rle(inner_len);
        // Re-key each block to its place in the whole chunk.
        for (n, at) in (6..frame.len()).step_by(4).enumerate() {
            frame[at + 3] = block_byte(first + n as u64);
        }
        index.extend_from_slice(&(body.len() as u64).to_le_bytes());
        index.extend_from_slice(&(frame.len() as u64).to_le_bytes());
        body.extend_from_slice(&frame);
    }
    body.extend_from_slice(&index);
    body
}

/// A shard past the field cap reads one plane, given whole or by range,
/// decoding only the inner chunk the plane is in; an unwritten inner chunk
/// is the fill value.
#[test]
fn a_shard_past_the_field_cap_reads_a_plane_of_it() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let shard = shard();
    let whole = MemoryObjects::from_iter([
        (
            "zarr.json",
            br#"{"zarr_format": 3, "node_type": "group"}"#.to_vec(),
        ),
        ("a/zarr.json", sharded_meta().into_bytes()),
        ("a/c/0/0/0", shard.clone()),
    ]);
    let store = ZarrStore::open(&whole).expect("the store opens");
    for p in [0, 1001, PLANES - 1] {
        let (values, held) = peak_of(|| store.read_region("a", &plane(p)));
        let values = values.expect("one plane reads");
        let want = f64::from(block_byte(p / 2));
        assert!(values.iter().all(|&v| v == Some(want)), "plane {p}");
        // One inner chunk of 640 KiB is decoded, not the shard's 80 MiB.
        assert!(held < 8 << 20, "plane {p}: the read held {held} bytes");
    }
    assert_eq!(
        store.read_region("a", &plane(35)).expect("reads"),
        vec![Some(0.0); PLANE as usize],
        "an unwritten inner chunk is the fill value"
    );
    assert_eq!(
        store.read_region("a", &CORNER).expect("a corner reads"),
        [500, 501]
            .into_iter()
            .flat_map(|k| [Some(f64::from(block_byte(k))); 12])
            .collect::<Vec<_>>()
    );

    // The same shard by range: its index, then the one inner chunk.
    let size = shard.len() as u64;
    let index_len = 16 * PLANES / 10;
    let mut ranged = PrefetchedObjects::new();
    ranged.insert(
        "zarr.json",
        br#"{"zarr_format": 3, "node_type": "group"}"#.to_vec(),
    );
    ranged.insert("a/zarr.json", sharded_meta().into_bytes());
    let index_at = (size - index_len) as usize;
    ranged
        .insert_range(
            "a/c/0/0/0",
            size,
            size - index_len,
            shard[index_at..].to_vec(),
        )
        .expect("the index");
    let inner = {
        let store = ZarrStore::open(&ranged).expect("the store opens");
        store
            .inner_chunk_ranges("a", &plane(1001))
            .expect("planned")
            .expect("the index is in hand")
    };
    assert_eq!(inner.len(), 1, "one inner chunk holds the plane");
    let range = inner[0].range;
    let at = range.start as usize;
    ranged
        .insert_range(
            "a/c/0/0/0",
            size,
            range.start,
            shard[at..at + range.len as usize].to_vec(),
        )
        .expect("the inner chunk");
    let store = ZarrStore::open(&ranged).expect("the store opens");
    let (values, held) = peak_of(|| store.read_region("a", &plane(1001)));
    let want = f64::from(block_byte(500));
    assert!(values.expect("reads").iter().all(|&v| v == Some(want)));
    assert!(held < 8 << 20, "by range: the read held {held} bytes");
}

/// A read of 4 values of a `float32` chunk of 67,174,400 elements, past the
/// field cap, is refused for the chunk's 256.2 MiB, past the ceiling, and
/// the refusal does not say the read asks for the chunk's count: it asks
/// for 4 (#2813).
#[test]
fn a_small_read_of_a_chunk_past_both_limits_names_the_chunk() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let zarray = r#"{"zarr_format": 2, "shape": [8200, 8192], "chunks": [8200, 8192],
        "dtype": "<f4", "compressor": {"id": "zstd", "level": 1}, "filters": null,
        "fill_value": null, "order": "C"}"#;
    let objects = MemoryObjects::from_iter([
        (".zgroup", br#"{"zarr_format": 2}"#.to_vec()),
        ("a/.zarray", zarray.as_bytes().to_vec()),
        ("a/0.0", zstd_rle(BLOCK)),
    ]);
    let store = ZarrStore::open(&objects).expect("the store opens");
    let err = store.read_region("a", &[0..2, 0..2]).expect_err("refused");
    assert!(
        matches!(
            err.kind(),
            FieldglassError::Array(ArrayError::ChunkTooLarge { bytes, .. })
                if *bytes == 8200 * 8192 * 4
        ),
        "{err:?}"
    );
    assert_eq!(
        err.to_string(),
        "this variable is stored in chunks that decode to 256.2 MiB each, and a chunk is \
         decoded whole: more than the 256.0 MiB one chunk may decode to. The file may be \
         fine, or it may be damaged."
    );
}

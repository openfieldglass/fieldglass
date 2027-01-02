//! A compressed Zarr chunk that decodes past 256 MiB is refused before it is
//! decompressed, as the HDF5 reader refuses the same chunk (#2804).
//!
//! The chunk's decoded length comes from the metadata, and a compressor's
//! ratio is unbounded, so a few kilobytes can name a chunk of any size. Each
//! case here stores bytes that are no valid stream at all: a decode that ran
//! would fail as a corrupt stream, so a `ChunkTooLarge` proves nothing was
//! decompressed first. Each codec that decompresses is covered, in both
//! editions, with the inner chunks of a shard, a shard compressed whole, and
//! the codes a `fixedscaleoffset` filter is handed.
#![cfg(feature = "codecs")]
// A region of one axis is one range.
#![allow(clippy::single_range_in_vec_init)]

use fieldglass_core::FieldglassError;
use fieldglass_core::array::ArraySource;
use fieldglass_core::array::{ArrayError, MAX_CHUNK_BYTES};
use fieldglass_core::bytes::PrefetchedObjects;
use fieldglass_zarr::{ChunkDecoder, ZarrStore};

/// Bytes that no codec here reads as a stream.
const GARBAGE: [u8; 64] = [0xA5; 64];

/// A `float64` element count one past the ceiling's: 256 MiB and 8 bytes.
const PAST: u64 = (MAX_CHUNK_BYTES / 8) + 1;

fn too_large(bytes: u64) -> ArrayError {
    ArrayError::ChunkTooLarge {
        bytes,
        limit: MAX_CHUNK_BYTES,
    }
}

/// The array error `result` refused with, or `None` for any other outcome.
fn array_error<T: std::fmt::Debug>(result: Result<T, FieldglassError>) -> Option<ArrayError> {
    match result {
        Err(FieldglassError::Array(e)) => Some(e),
        _ => None,
    }
}

/// A v2 array of one chunk of `len` elements of `dtype`, with `compressor`
/// and `filters` as JSON.
fn v2(len: u64, dtype: &str, compressor: &str, filters: &str) -> ChunkDecoder {
    let meta = format!(
        r#"{{"zarr_format": 2, "shape": [{len}], "chunks": [{len}], "dtype": "{dtype}",
            "compressor": {compressor}, "filters": {filters}, "fill_value": 0,
            "order": "C"}}"#
    );
    ChunkDecoder::from_v2_metadata(&meta).expect("metadata")
}

/// A v3 `float64` array whose one chunk, of `shape`, is encoded by `codecs`.
fn v3(shape: &str, codecs: &str) -> ChunkDecoder {
    let meta = format!(
        r#"{{"zarr_format": 3, "node_type": "array", "shape": {shape},
            "data_type": "float64",
            "chunk_grid": {{"name": "regular", "configuration": {{"chunk_shape": {shape}}}}},
            "chunk_key_encoding": {{"name": "default"}}, "fill_value": 0,
            "codecs": {codecs}}}"#
    );
    ChunkDecoder::from_v3_metadata(&meta).expect("metadata")
}

const V2_COMPRESSORS: [&str; 5] = [
    r#"{"id": "zlib", "level": 1}"#,
    r#"{"id": "gzip", "level": 1}"#,
    r#"{"id": "zstd", "level": 1}"#,
    r#"{"id": "lz4", "acceleration": 1}"#,
    r#"{"id": "blosc", "cname": "lz4", "clevel": 5, "shuffle": 1, "blocksize": 0}"#,
];

const V3_COMPRESSORS: [&str; 3] = [
    r#"{"name": "gzip", "configuration": {"level": 1}}"#,
    r#"{"name": "zstd", "configuration": {"level": 1, "checksum": false}}"#,
    r#"{"name": "blosc", "configuration": {"cname": "zstd", "clevel": 5, "shuffle": "noshuffle", "typesize": 8, "blocksize": 0}}"#,
];

/// Every compressor, as a v2 compressor or a v2 filter, refuses a chunk one
/// element past the ceiling, and none refuses one at it.
#[test]
fn every_v2_compressor_refuses_a_chunk_past_the_ceiling() {
    for compressor in V2_COMPRESSORS {
        let decoder = v2(PAST, "<f8", compressor, "null");
        assert_eq!(
            array_error(decoder.decode(&GARBAGE)),
            Some(too_large(PAST * 8)),
            "{compressor}"
        );
        // As kerchunk writes an HDF5 filter: a filter, with no compressor.
        let decoder = v2(PAST, "<f8", "null", &format!("[{compressor}]"));
        assert_eq!(
            array_error(decoder.decode(&GARBAGE)),
            Some(too_large(PAST * 8)),
            "{compressor} as a filter"
        );
        // At the ceiling the chunk is decoded, and the garbage is refused as
        // what it is.
        let at = v2(PAST - 1, "<f8", compressor, "null");
        let refused = at.decode(&GARBAGE).expect_err("garbage");
        assert!(
            !matches!(
                refused,
                FieldglassError::Array(ArrayError::ChunkTooLarge { .. })
            ),
            "{compressor} at the ceiling: {refused}"
        );
    }
}

#[test]
fn every_v3_compressor_refuses_a_chunk_past_the_ceiling() {
    for compressor in V3_COMPRESSORS {
        let codecs = format!(
            r#"[{{"name": "bytes", "configuration": {{"endian": "little"}}}}, {compressor}]"#
        );
        let decoder = v3(&format!("[{PAST}]"), &codecs);
        assert_eq!(
            array_error(decoder.decode(&GARBAGE)),
            Some(too_large(PAST * 8)),
            "{compressor}"
        );
    }
}

/// A chunk no codec decompresses is fetched and held whole as well, so it is
/// held to the ceiling too (#2829), as the HDF5 reader holds an unfiltered or
/// shuffle-only chunk: no codec, a `shuffle` filter alone, and a `crc32c`,
/// which adds 4 bytes and decompresses nothing. One at the ceiling is not
/// refused for its size, only for its short length.
#[test]
fn a_chunk_no_codec_decompresses_is_held_to_the_ceiling() {
    let shuffle = r#"[{"id": "shuffle", "elementsize": 8}]"#;
    let crc = r#"[{"name": "bytes", "configuration": {"endian": "little"}}, {"name": "crc32c"}]"#;
    let past = [
        v2(PAST, "<f8", "null", "null"),
        v2(PAST, "<f8", "null", shuffle),
        v3(&format!("[{PAST}]"), crc),
    ];
    for decoder in past {
        assert_eq!(
            array_error(decoder.decode(&GARBAGE)),
            Some(too_large(PAST * 8))
        );
    }
    // A shard with a `crc32c` over it is fetched whole too, and held to the
    // ceiling by the elements it holds, however small its inner chunks.
    // 32769 inner chunks of 1024, 8 KiB past the ceiling.
    let shard = 32769 * 1024;
    let wrapped = v3(
        &format!("[{shard}]"),
        &format!(r#"[{}, {{"name": "crc32c"}}]"#, sharding("[1024]")),
    );
    assert_eq!(
        array_error(wrapped.decode_shard(&GARBAGE)),
        Some(too_large(shard * 8)),
        "a shard under crc32c"
    );
    let at = v2(PAST - 1, "<f8", "null", "null");
    let refused = at.decode(&GARBAGE).expect_err("too short");
    assert!(
        matches!(refused, FieldglassError::Parse(ref m) if m.contains("chunk decoded to 64 bytes")),
        "{refused}"
    );
}

/// The codes a `fixedscaleoffset` filter is handed are held to the ceiling
/// at their own width: `float32` values stored as `float64` codes decode to
/// twice the chunk. One a byte under the ceiling as values is past it as
/// codes, and refused with the codes' length.
#[test]
fn fixedscaleoffset_codes_past_the_ceiling_are_refused() {
    let count = MAX_CHUNK_BYTES / 4;
    let filter = r#"[{"id": "fixedscaleoffset", "scale": 10, "offset": 0, "dtype": "<f4", "astype": "<f8"}]"#;
    let decoder = v2(count, "<f4", r#"{"id": "zstd", "level": 1}"#, filter);
    assert_eq!(
        array_error(decoder.decode(&GARBAGE)),
        Some(too_large(count * 8))
    );
    // A compressor ahead of the filter in encode order decodes to the
    // chunk's values, which are past the ceiling, though the codes after it
    // are one byte each.
    let filters = r#"[{"id": "zlib", "level": 1}, {"id": "fixedscaleoffset", "scale": 1, "offset": 0, "dtype": "<f8", "astype": "|i1"}]"#;
    let decoder = v2(PAST, "<f8", "null", filters);
    assert_eq!(
        array_error(decoder.decode(&GARBAGE)),
        Some(too_large(PAST * 8))
    );
    // A compressor between two filters decodes to the first one's codes,
    // `float64` here, twice the chunk, though the chunk and the last codes
    // are within the ceiling.
    let between = r#"[{"id": "fixedscaleoffset", "scale": 10, "offset": 0, "dtype": "<f4", "astype": "<f8"},
        {"id": "zlib", "level": 1},
        {"id": "fixedscaleoffset", "scale": 1, "offset": 0, "dtype": "<f8", "astype": "|i1"}]"#;
    let decoder = v2(count, "<f4", "null", between);
    assert_eq!(
        array_error(decoder.decode(&GARBAGE)),
        Some(too_large(count * 8))
    );
    // Codes of one byte each under the ceiling, behind the compressor, decode
    // to a chunk past it, which is refused as the HDF5 reader refuses a
    // filtered chunk past it, before the codes are decompressed.
    let narrowing =
        r#"[{"id": "fixedscaleoffset", "scale": 1, "offset": 0, "dtype": "<f8", "astype": "|i1"}]"#;
    let decoder = v2(PAST, "<f8", r#"{"id": "zstd", "level": 1}"#, narrowing);
    assert_eq!(
        array_error(decoder.decode(&GARBAGE)),
        Some(too_large(PAST * 8))
    );
    // Narrower codes under the ceiling are decompressed.
    let narrow = r#"[{"id": "fixedscaleoffset", "scale": 10, "offset": 0, "dtype": "<f4", "astype": "<i2"}]"#;
    let decoder = v2(count, "<f4", r#"{"id": "zstd", "level": 1}"#, narrow);
    let refused = decoder.decode(&GARBAGE).expect_err("garbage");
    assert!(
        !matches!(
            refused,
            FieldglassError::Array(ArrayError::ChunkTooLarge { .. })
        ),
        "{refused}"
    );
}

/// `{"name": "bytes"}`, little-endian, as JSON.
const BYTES: &str = r#"{"name": "bytes", "configuration": {"endian": "little"}}"#;

/// A sharding codec of inner chunks of `inner` under `[bytes, zstd]`, with
/// an index of plain little-endian entries at the end.
fn sharding(inner: &str) -> String {
    format!(
        r#"{{"name": "sharding_indexed", "configuration": {{
            "chunk_shape": {inner},
            "codecs": [{BYTES}, {{"name": "zstd", "configuration": {{"level": 1, "checksum": false}}}}],
            "index_codecs": [{BYTES}],
            "index_location": "end"}}}}"#
    )
}

/// A shard of one inner chunk, `chunk`, and its index.
fn one_chunk_shard(chunk: &[u8]) -> Vec<u8> {
    let mut shard = chunk.to_vec();
    shard.extend_from_slice(&0u64.to_le_bytes());
    shard.extend_from_slice(&(chunk.len() as u64).to_le_bytes());
    shard
}

/// An inner chunk of a shard is a chunk: past the ceiling it is refused
/// before it is decompressed, read with its shard or on its own.
#[test]
fn an_inner_chunk_past_the_ceiling_is_refused() {
    let shape = format!("[{PAST}]");
    let decoder = v3(&shape, &format!("[{}]", sharding(&shape)));
    let shard = one_chunk_shard(&GARBAGE);
    assert_eq!(
        array_error(decoder.decode_shard(&shard)),
        Some(too_large(PAST * 8))
    );
}

/// A shard compressed whole is decompressed whole, so it is held to the
/// ceiling too, though each inner chunk is under it; and the bound on what
/// its codecs may write is held to twice it.
#[test]
fn a_shard_compressed_whole_past_the_ceiling_is_refused() {
    let gzip = r#"{"name": "gzip", "configuration": {"level": 1}}"#;
    // Two inner chunks of 128 MiB and 8 bytes.
    let half = PAST.div_ceil(2);
    let decoder = v3(
        &format!("[2, {half}]"),
        &format!("[{}, {gzip}]", sharding(&format!("[1, {half}]"))),
    );
    assert_eq!(
        array_error(decoder.decode_shard(&GARBAGE)),
        Some(too_large(2 * half * 8))
    );

    // 1 Mi inner chunks of one element, 8 MiB of values, under twelve
    // `gzip`s each, which could write 585 bytes of each 8 (each `gzip`'s
    // worst case, `deflateBound` and its 18-byte wrapper, in turn), and an
    // index of 16 bytes each: 601 MiB, past twice the ceiling, the most the
    // shard's `gzip` may then be let write. That is no size the shard decodes
    // to, so it is refused as unsupported, with the bound.
    let count = 1u64 << 20;
    let chain = [gzip; 12].join(", ");
    let inner = format!(
        r#"{{"name": "sharding_indexed", "configuration": {{
            "chunk_shape": [1], "codecs": [{BYTES}, {chain}],
            "index_codecs": [{BYTES}], "index_location": "end"}}}}"#
    );
    let decoder = v3(&format!("[{count}]"), &format!("[{inner}, {gzip}]"));
    let refused = decoder.decode_shard(&GARBAGE).expect_err("refused");
    let bound = count * 585 + count * 16;
    assert!(
        matches!(&refused, FieldglassError::UnsupportedSection(m)
            if m.contains(&format!("could write up to {bound} bytes of it, more than the {}", 2 * MAX_CHUNK_BYTES))
                && m.ends_with("The file may be fine, or it may be damaged.")),
        "{refused:?}"
    );
}

/// A store of one v3 `float64` array `a` of one chunk of `shape`, encoded
/// by `codecs`, whose chunk the source was never given: the metadata only.
fn unfetched_store(shape: &str, codecs: &str) -> ZarrStore<PrefetchedObjects> {
    let meta = format!(
        r#"{{"zarr_format": 3, "node_type": "array", "shape": {shape},
            "data_type": "float64",
            "chunk_grid": {{"name": "regular", "configuration": {{"chunk_shape": {shape}}}}},
            "chunk_key_encoding": {{"name": "default"}}, "fill_value": 0,
            "codecs": {codecs}}}"#
    );
    let mut objects = PrefetchedObjects::new();
    objects.insert(
        "zarr.json",
        br#"{"zarr_format": 3, "node_type": "group"}"#.to_vec(),
    );
    objects.insert("a/zarr.json", meta.into_bytes());
    ZarrStore::open(objects).expect("the store opens")
}

/// A read, and a host's plan of what to fetch for it, refuse a chunk past
/// the ceiling before naming it for a host to fetch: the host downloads
/// nothing it cannot read. A chunk no codec compresses is refused too
/// (#2829): it is fetched whole all the same.
#[test]
fn a_chunk_past_the_ceiling_is_refused_before_it_is_fetched() {
    let zstd = r#"{"name": "zstd", "configuration": {"level": 1, "checksum": false}}"#;
    let gzip = r#"{"name": "gzip", "configuration": {"level": 1}}"#;
    let half = PAST.div_ceil(2);
    let cases = [
        (format!("[{PAST}]"), format!("[{BYTES}, {zstd}]"), PAST * 8),
        (
            format!("[{PAST}]"),
            format!("[{}]", sharding(&format!("[{PAST}]"))),
            PAST * 8,
        ),
        (
            format!("[2, {half}]"),
            format!("[{}, {gzip}]", sharding(&format!("[1, {half}]"))),
            2 * half * 8,
        ),
    ];
    for (shape, codecs, bytes) in cases {
        let store = unfetched_store(&shape, &codecs);
        let rank = shape.matches(',').count() + 1;
        let region = vec![0..1; rank];
        assert_eq!(
            array_error(store.read_region("a", &region)),
            Some(too_large(bytes)),
            "{codecs}"
        );
        assert_eq!(
            array_error(store.unfetched_keys_for("a", &region)),
            Some(too_large(bytes)),
            "{codecs}: the plan"
        );
        assert_eq!(
            array_error(store.unfetched_for("a", &region)),
            Some(too_large(bytes)),
            "{codecs}: the plan, in words"
        );
    }

    let bare = unfetched_store(&format!("[{PAST}]"), &format!("[{BYTES}]"));
    assert_eq!(
        array_error(bare.read_region("a", &[0..1])),
        Some(too_large(PAST * 8)),
        "an uncompressed chunk"
    );
    assert_eq!(
        array_error(bare.unfetched_keys_for("a", &[0..1])),
        Some(too_large(PAST * 8)),
        "an uncompressed chunk: the plan"
    );
    let at = unfetched_store(&format!("[{}]", PAST - 1), &format!("[{BYTES}]"));
    assert_eq!(
        at.unfetched_keys_for("a", &[0..1]).expect("planned"),
        ["a/c/0"]
    );
}

/// A chunk the source says the store does not hold is the fill value, not
/// refused, whatever it would decode to: as the HDF5 reader reads a chunk
/// its index does not store.
#[test]
fn an_absent_chunk_past_the_ceiling_reads_as_the_fill_value() {
    let zstd = r#"{"name": "zstd", "configuration": {"level": 1, "checksum": false}}"#;
    let meta = format!(
        r#"{{"zarr_format": 3, "node_type": "array", "shape": [4],
            "data_type": "float64",
            "chunk_grid": {{"name": "regular", "configuration": {{"chunk_shape": [{PAST}]}}}},
            "chunk_key_encoding": {{"name": "default"}}, "fill_value": 0,
            "codecs": [{BYTES}, {zstd}]}}"#
    );
    let mut objects = PrefetchedObjects::new();
    objects.insert(
        "zarr.json",
        br#"{"zarr_format": 3, "node_type": "group"}"#.to_vec(),
    );
    objects.insert("a/zarr.json", meta.into_bytes());
    objects.insert_absent("a/c/0");
    let store = ZarrStore::open(objects).expect("the store opens");
    assert_eq!(
        store.read_region("a", &[0..4]).expect("reads"),
        vec![Some(0.0); 4]
    );
    assert!(
        store
            .unfetched_keys_for("a", &[0..4])
            .expect("planned")
            .is_empty()
    );
}

/// A compressed chunk whose length in bytes overflows a `usize` is past the
/// ceiling, not a parse error: on a 32-bit target that is any chunk past
/// 4 GiB, which the field cap used to refuse first (#2813). A chunk, an
/// inner chunk of a shard, a shard compressed whole, and an uncompressed
/// chunk, which is held whole too (#2829). Each extent fits a 32-bit
/// `usize`, and their product in bytes, 2^68, fits none.
#[test]
fn a_chunk_whose_length_overflows_is_past_the_ceiling() {
    let most = u64::from(u32::MAX);
    let shape = format!("[{most}, {most}, 2]");
    let past = too_large(u64::MAX);
    let zstd = r#"{"name": "zstd", "configuration": {"level": 1, "checksum": false}}"#;
    let packed = v3(&shape, &format!("[{BYTES}, {zstd}]"));
    assert_eq!(array_error(packed.decode(&GARBAGE)), Some(past.clone()));
    let decoder = v3(&shape, &format!("[{}]", sharding(&shape)));
    assert_eq!(
        array_error(decoder.decode_shard(&one_chunk_shard(&GARBAGE))),
        Some(past.clone())
    );
    let gzip = r#"{"name": "gzip", "configuration": {"level": 1}}"#;
    let wrapped = v3(
        &format!("[{most}, {most}, 2]"),
        &format!("[{}, {gzip}]", sharding(&format!("[{most}, {most}, 1]"))),
    );
    assert_eq!(
        array_error(wrapped.decode_shard(&GARBAGE)),
        Some(past.clone())
    );
    let bare = v3(&shape, &format!("[{BYTES}]"));
    assert_eq!(array_error(bare.decode(&GARBAGE)), Some(past));
}

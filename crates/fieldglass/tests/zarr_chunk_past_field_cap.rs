//! A Zarr chunk of more values than one field holds draws a slice of it
//! through `Session`, when it decodes to no more than one chunk may (#2813).
//!
//! The field cap bounds the region a read returns, the slice a host draws;
//! a chunk is bounded by the 256 MiB it may decode to. The NOAA National
//! Water Model retrospective stores chunk `[672, 350, 350]`, 82 M values, so
//! before this no time step of them read. Their `float32` chunks decode to
//! 314 MiB, past the ceiling, and are still refused; the `uint8` chunk here,
//! 80 Mi values and 80 MiB, reads.
//!
//! The chunk is a zstd frame of RLE blocks built here, a few kilobytes that
//! decode to the whole chunk, so no fixture is needed and the `wasm32-wasip1`
//! run reads no file. Each 128 KiB block repeats one byte, `1 + k % 200` for
//! block `k`, so a value says which plane it came from.
#![cfg(feature = "zarr")]

use fieldglass::{Selection, Session};
use fieldglass_core::bytes::MemoryObjects;

const PLANES: u64 = 1280;
const SIDE: u64 = 256;
const BLOCK: u64 = 128 << 10;

fn block_byte(k: u64) -> u8 {
    (1 + k % 200) as u8
}

/// A zstd frame of `len` bytes as RLE blocks of [`BLOCK`] bytes, block `k`
/// all [`block_byte`]`(k)`, with no content size and a 128 KiB window
/// (RFC 8878 sections 3.1.1 and 3.1.1.2).
fn zstd_rle(len: u64) -> Vec<u8> {
    let blocks = len / BLOCK;
    let mut frame = vec![0x28, 0xB5, 0x2F, 0xFD, 0x00, 0x38];
    for k in 0..blocks {
        let header = (BLOCK << 3) | (1 << 1) | u64::from(k + 1 == blocks);
        frame.extend_from_slice(&header.to_le_bytes()[..3]);
        frame.push(block_byte(k));
    }
    frame
}

/// A v3 store of one `uint8` array `rain` of `(time, y, x)`, 80 Mi values in
/// one zstd chunk.
fn store() -> MemoryObjects {
    let meta = format!(
        r#"{{"zarr_format": 3, "node_type": "array", "shape": [{PLANES}, {SIDE}, {SIDE}],
            "data_type": "uint8",
            "chunk_grid": {{"name": "regular",
                "configuration": {{"chunk_shape": [{PLANES}, {SIDE}, {SIDE}]}}}},
            "chunk_key_encoding": {{"name": "default"}}, "fill_value": 0,
            "dimension_names": ["time", "y", "x"],
            "codecs": [{{"name": "bytes"}},
                {{"name": "zstd", "configuration": {{"level": 1, "checksum": false}}}}]}}"#
    );
    MemoryObjects::from_iter([
        (
            "zarr.json",
            br#"{"zarr_format": 3, "node_type": "group"}"#.to_vec(),
        ),
        ("rain/zarr.json", meta.into_bytes()),
        ("rain/c/0/0/0", zstd_rle(PLANES * SIDE * SIDE)),
    ])
}

#[test]
fn a_time_step_of_a_chunk_past_the_field_cap_draws() {
    let session = Session::open_store(store()).expect("the store opens");
    let var = session
        .variables()
        .into_iter()
        .find(|v| v.name.trim_start_matches('/') == "rain")
        .expect("listed");
    for step in [0, 1001, PLANES - 1] {
        let selection = Selection::new().with_index("time", step as u32);
        let cells = session
            .decode_slice_cells(var.index, 1, 2, &selection)
            .unwrap_or_else(|e| panic!("time step {step}: {e}"));
        let want = f64::from(block_byte(step / 2));
        assert_eq!(cells.len(), (SIDE * SIDE) as usize);
        assert!(cells.iter().all(|&c| c == Some(want)), "time step {step}");
    }
}

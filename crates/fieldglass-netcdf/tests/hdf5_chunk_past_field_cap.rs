//! A compressed HDF5 chunk of more values than one field holds reads a
//! region of it, when it decodes to no more than one chunk may (#2813).
//!
//! The field cap (64 Mi values) bounds the region a read returns; a chunk is
//! bounded by the 256 MiB it may decode to alone, as a Zarr chunk is. So a
//! `uint8` chunk of 80 Mi values (80 MiB) and an `int16` one (160 MiB) each
//! read one plane, as libhdf5 reads them, and a region past the field cap is
//! refused as before.
//!
//! The fixture comes from `tools/build_hdf5_chunk_past_field_cap_fixture.py`;
//! provenance in `tests/fixtures/NOTICE.md`. Its oracle is libhdf5's read of
//! each region.
//!
//! The test binary counts the bytes it holds, so every test here takes one
//! lock, and none measures another's allocations.

mod hdf5_support;

use std::alloc::{GlobalAlloc, Layout, System};
use std::ops::Range;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use fieldglass_core::FieldglassError;
use fieldglass_core::array::ArrayError;
use fieldglass_netcdf::NetcdfReader;
use hdf5_support::dataset_index;
use serde_json::Value;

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

const FILE: &[u8] = include_bytes!("fixtures/hdf5_chunk_past_field_cap.h5");
const ORACLE: &str = include_str!("fixtures/hdf5_chunk_past_field_cap.h5.oracle.json");

/// The datasets' shape: 80 Mi values.
const SHAPE: [u64; 3] = [1280, 256, 256];
const ELEMENTS: u64 = SHAPE[0] * SHAPE[1] * SHAPE[2];

/// `f`'s result and the most it held at once past what was held before it.
fn peak_of<T>(f: impl FnOnce() -> T) -> (T, usize) {
    let before = HELD.load(Ordering::Relaxed);
    PEAK.store(before, Ordering::Relaxed);
    let out = f();
    (out, PEAK.load(Ordering::Relaxed) - before)
}

fn oracle(name: &str) -> Value {
    let v: Value = serde_json::from_str(ORACLE).expect("oracle JSON");
    v["datasets"][name].clone()
}

fn plane(p: u64) -> [Range<u64>; 3] {
    [p..p + 1, 0..SHAPE[1], 0..SHAPE[2]]
}

const CORNER: [Range<u64>; 3] = [1001..1003, 10..12, 250..256];

/// Each dataset reads every plane the oracle holds, and a corner across two
/// planes, as libhdf5 reads them, holding its decoded chunk and little else.
#[test]
fn a_chunk_past_the_field_cap_reads_a_region_as_libhdf5_does() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    assert!(ELEMENTS > fieldglass_core::MAX_FIELD_POINTS as u64);
    for (name, width) in [("u1_past_field_cap", 1), ("i2_past_field_cap", 2)] {
        let o = oracle(name);
        assert_eq!(o["chunk_bytes"], ELEMENTS * width);
        let reader = NetcdfReader::from_bytes(FILE.to_vec()).expect("recognized NetCDF");
        let index = dataset_index(&reader, name);
        let planes = o["planes"].as_object().expect("planes");
        assert!(!planes.is_empty());
        for (p, want) in planes {
            let p: u64 = p.parse().expect("a plane");
            let want = want.as_f64().expect("a value");
            let (values, held) = peak_of(|| reader.decode_region_raw(index, &plane(p)));
            let values = values.unwrap_or_else(|e| panic!("{name} plane {p}: {e}"));
            assert_eq!(values.len(), (SHAPE[1] * SHAPE[2]) as usize);
            assert!(values.iter().all(|&v| v == Some(want)), "{name} plane {p}");
            // The decoded chunk, and the plane's bytes and values. Widening
            // the chunk to values would hold eight or sixteen times it.
            assert!(
                held < (ELEMENTS * width) as usize + (8 << 20),
                "{name} plane {p}: the read held {held} bytes at its peak"
            );
            eprintln!("{name} plane {p}: peak {held} bytes");
        }
        let corner = reader.decode_region_raw(index, &CORNER).expect("a corner");
        let want: Vec<Option<f64>> = o["corner"]
            .as_array()
            .expect("corner")
            .iter()
            .map(|v| v.as_f64())
            .collect();
        assert_eq!(corner, want, "{name} corner");
    }
}

/// A region past the field cap is refused as it was, in the same words,
/// before the chunk is read.
#[test]
fn a_region_past_the_field_cap_is_still_refused() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let reader = NetcdfReader::from_bytes(FILE.to_vec()).expect("recognized NetCDF");
    let index = dataset_index(&reader, "u1_past_field_cap");
    let whole = [0..SHAPE[0], 0..SHAPE[1], 0..SHAPE[2]];
    let (refused, held) = peak_of(|| reader.decode_region_raw(index, &whole));
    let refused = refused.expect_err("the whole dataset is past the field cap");
    assert!(
        matches!(
            refused,
            FieldglassError::Array(ArrayError::FieldTooLarge { elements, .. })
                if elements == ELEMENTS
        ),
        "{refused:?}"
    );
    assert_eq!(
        refused.to_string(),
        "this read asks for 83886080 values at once, more than the 67108864 one field \
         may hold. The file may be fine, or it may be damaged."
    );
    assert!(held < 1 << 20, "the refusal held {held} bytes");
}

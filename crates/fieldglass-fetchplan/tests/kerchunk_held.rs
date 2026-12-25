//! What `KerchunkRefs` keeps of an inline `.zmetadata` once it has read it
//! (#2419): about its size, not a parsed tree of values several times that.
//!
//! The test binary counts the bytes it holds, so this file has one test.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};

use fieldglass_fetchplan::KerchunkRefs;

/// The system allocator, counting the bytes held.
struct Counting;

static HELD: AtomicUsize = AtomicUsize::new(0);

// SAFETY: each call forwards to `System` with the same arguments, and only
// adds to or takes from a counter.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        HELD.fetch_add(layout.size(), Ordering::Relaxed);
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

const ZARRAY: &str = r#"{"zarr_format":2,"shape":[8760,721,1440],"chunks":[24,721,1440],"dtype":"<f4","compressor":{"id":"blosc","cname":"lz4","clevel":5,"shuffle":1,"blocksize":0},"fill_value":"NaN","filters":null,"order":"C"}"#;

#[test]
fn the_consolidated_documents_are_held_in_about_their_size() {
    const ARRAYS: usize = 5000;
    let mut zmetadata =
        String::from(r#"{"zarr_consolidated_format":1,"metadata":{".zgroup":{"zarr_format":2}"#);
    for i in 0..ARRAYS {
        zmetadata.push_str(&format!(r#","v{i:05}/.zarray":{ZARRAY}"#));
    }
    zmetadata.push_str("}}");
    let doc = serde_json::json!({
        "version": 1,
        "refs": { ".zgroup": r#"{"zarr_format":2}"#, ".zmetadata": zmetadata },
    })
    .to_string();

    let refs = KerchunkRefs::parse(&doc).expect("the document parses");
    let before = HELD.load(Ordering::Relaxed);
    assert_eq!(refs.arrays().len(), ARRAYS);
    let after = HELD.load(Ordering::Relaxed);

    // A parsed tree held about 8 times the text, and compact copies of the
    // documents about 1.4 times; where each is in the text, about half.
    let grown = after.saturating_sub(before);
    assert!(
        grown <= zmetadata.len(),
        "the first arrays() kept {grown} bytes for a {}-byte .zmetadata",
        zmetadata.len()
    );
    // And a later call keeps nothing more.
    assert_eq!(refs.arrays().len(), ARRAYS);
    assert_eq!(HELD.load(Ordering::Relaxed), after);

    // A v3 root's `consolidated_metadata` is held the same way, though each
    // array's `node_type` is read on the way (#2499).
    let mut root = String::from(
        r#"{"zarr_format":3,"node_type":"group","consolidated_metadata":{"kind":"inline","must_understand":false,"metadata":{"g":{"zarr_format":3,"node_type":"group"}"#,
    );
    for i in 0..ARRAYS {
        root.push_str(&format!(r#","v{i:05}":{ZARR_JSON}"#));
    }
    root.push_str("}}}");
    let doc = serde_json::json!({"version": 1, "refs": { "zarr.json": root }}).to_string();
    let refs = KerchunkRefs::parse(&doc).expect("the document parses");
    let before = HELD.load(Ordering::Relaxed);
    assert_eq!(refs.arrays().len(), ARRAYS);
    let after = HELD.load(Ordering::Relaxed);
    let grown = after.saturating_sub(before);
    assert!(
        grown <= root.len(),
        "the first arrays() kept {grown} bytes for a {}-byte zarr.json",
        root.len()
    );
}

const ZARR_JSON: &str = r#"{"zarr_format":3,"node_type":"array","shape":[8760,721,1440],"data_type":"float32","chunk_grid":{"name":"regular","configuration":{"chunk_shape":[24,721,1440]}},"chunk_key_encoding":{"name":"default"},"fill_value":"NaN","codecs":[{"name":"bytes","configuration":{"endian":"little"}},{"name":"zstd","configuration":{"level":0,"checksum":false}}]}"#;

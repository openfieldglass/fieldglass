//! What a walk of a reference set costs as it gets deeper (#2479), counted
//! by the allocator rather than timed.
//!
//! The test binary counts each thread's allocations, so this file has one
//! test.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use fieldglass_fetchplan::{KerchunkObjects, KerchunkRefs};
use fieldglass_zarr::{ArraySource, ZarrStore};

/// The system allocator, counting what this thread allocates.
struct Counting;

thread_local! {
    static ALLOCATIONS: Cell<u64> = const { Cell::new(0) };
}

// SAFETY: each call forwards to `System` with the same arguments, and only
// adds to a counter that allocates nothing itself.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let _ = ALLOCATIONS.try_with(|n| n.set(n.get() + 1));
        // SAFETY: the caller's contract is `System`'s.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: the caller's contract is `System`'s.
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static COUNTING: Counting = Counting;

/// A reference set `depth` directories deep under a root of either
/// edition, each directory holding an inline object that is no document,
/// so a walk descends into every one, and each object's key is below every
/// directory above it.
fn chain(root: (&str, &str), depth: usize) -> KerchunkRefs {
    let mut refs = serde_json::Map::new();
    refs.insert(root.0.into(), root.1.into());
    let mut prefix = String::new();
    for _ in 0..depth {
        prefix.push_str("g/");
        refs.insert(format!("{prefix}x"), "x".into());
    }
    let doc = serde_json::json!({ "version": 1, "refs": refs });
    KerchunkRefs::parse(&doc.to_string()).expect("the document parses")
}

/// How many allocations opening a store over `refs` makes.
fn opening(refs: KerchunkRefs) -> u64 {
    let objects = KerchunkObjects::<Vec<u8>>::new(refs);
    let before = ALLOCATIONS.with(Cell::get);
    let store = ZarrStore::open(&objects).expect("opens");
    let made = ALLOCATIONS.with(Cell::get) - before;
    assert!(store.left_out().is_empty());
    made
}

/// A walk lists one directory's children at each level. Through the
/// provided `list_children`, which filters a `list` of every key below the
/// directory, a walk down a chain copied every key below each level, which
/// is quadratic in the depth. A reference set now lists one child at a
/// time, so twice the depth is about twice the allocations, where a
/// quadratic cost is four times.
#[test]
fn a_walk_of_a_reference_set_allocates_in_proportion_to_its_depth() {
    let depth = 300;
    for root in [
        ("zarr.json", r#"{"zarr_format":3,"node_type":"group"}"#),
        (".zgroup", r#"{"zarr_format":2}"#),
    ] {
        let small = opening(chain(root, depth));
        let big = opening(chain(root, 2 * depth));
        println!("under {}: {small} then {big}", root.0);
        assert!(
            big * 2 <= small * 5,
            "under {}: {small} allocations at {depth} deep and {big} at twice that, more \
             than 2.5 times",
            root.0
        );
    }
}

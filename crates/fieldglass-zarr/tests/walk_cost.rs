//! What opening a store costs as it gets deeper, or its names longer
//! (#2479), counted by the allocator rather than timed.
//!
//! The test binary counts each thread's allocations and the most bytes it
//! held at once. A count is the same on every machine and in every build,
//! where a timing is not.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use fieldglass_core::bytes::{MemoryObjects, ObjectSource, PrefetchedObjects};
use fieldglass_zarr::{ArraySource, ZarrStore};

/// The system allocator, counting what this thread allocates.
struct Counting;

thread_local! {
    static ALLOCATIONS: Cell<u64> = const { Cell::new(0) };
    static HELD: Cell<usize> = const { Cell::new(0) };
    static PEAK: Cell<usize> = const { Cell::new(0) };
}

// SAFETY: each call forwards to `System` with the same arguments, and only
// adds to or takes from counters that allocate nothing themselves.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let _ = ALLOCATIONS.try_with(|n| n.set(n.get() + 1));
        let _ = HELD.try_with(|held| {
            let now = held.get() + layout.size();
            held.set(now);
            let _ = PEAK.try_with(|peak| peak.set(peak.get().max(now)));
        });
        // SAFETY: the caller's contract is `System`'s.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        let _ = HELD.try_with(|held| held.set(held.get().saturating_sub(layout.size())));
        // SAFETY: the caller's contract is `System`'s.
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static COUNTING: Counting = Counting;

/// How many allocations `run` makes on this thread, and the most bytes it
/// holds at once beyond what was held before it.
fn counted<T>(run: impl FnOnce() -> T) -> (T, u64, usize) {
    let before = HELD.with(Cell::get);
    PEAK.with(|peak| peak.set(before));
    let allocations = ALLOCATIONS.with(Cell::get);
    let out = run();
    let made = ALLOCATIONS.with(Cell::get) - allocations;
    let peak = PEAK.with(Cell::get) - before;
    (out, made, peak)
}

const V3_GROUP: &str = r#"{"zarr_format":3,"node_type":"group"}"#;
const V3_ARRAY: &str = r#"{"zarr_format":3,"node_type":"array","shape":[2],"data_type":"uint8","chunk_grid":{"name":"regular","configuration":{"chunk_shape":[2]}},"chunk_key_encoding":{"name":"default"},"fill_value":0,"codecs":[{"name":"bytes"}]}"#;
const V2_GROUP: &str = r#"{"zarr_format":2}"#;
const V2_ARRAY: &str = r#"{"zarr_format":2,"shape":[2],"chunks":[2],"dtype":"|u1","compressor":null,"fill_value":0,"filters":null,"order":"C"}"#;

/// A store `depth` directories deep under a root of either edition, each
/// directory holding an object that is no document, so the walk descends
/// into every one, and the key `prefix + x` of each is below every
/// directory above it.
fn chain(root: (&str, &str), depth: usize) -> Vec<(String, Vec<u8>)> {
    let mut objects = vec![(root.0.to_string(), root.1.as_bytes().to_vec())];
    let mut prefix = String::new();
    for _ in 0..depth {
        prefix.push_str("g/");
        objects.push((format!("{prefix}x"), b"x".to_vec()));
    }
    objects
}

/// The CRC-32 a ZIP entry carries (ISO 3309), bit by bit.
#[cfg(feature = "zip")]
fn crc32(data: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = if crc & 1 == 1 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

/// `objects` as a ZIP archive of stored entries (APPNOTE 4.3), as a plain
/// writer lays it out.
#[cfg(feature = "zip")]
fn zipped(objects: &[(String, Vec<u8>)]) -> Vec<u8> {
    let mut bytes = Vec::new();
    let mut central = Vec::new();
    for (name, data) in objects {
        let at = u32::try_from(bytes.len()).expect("a small archive");
        let size = u32::try_from(data.len()).expect("a small entry");
        let name_len = u16::try_from(name.len()).expect("a short name");
        let fields = |central: bool| {
            let mut h = Vec::new();
            if central {
                h.extend_from_slice(&20u16.to_le_bytes()); // made by
            }
            h.extend_from_slice(&20u16.to_le_bytes()); // needed
            h.extend_from_slice(&[0; 8]); // flags, method (stored), time, date
            h.extend_from_slice(&crc32(data).to_le_bytes());
            h.extend_from_slice(&size.to_le_bytes());
            h.extend_from_slice(&size.to_le_bytes());
            h.extend_from_slice(&name_len.to_le_bytes());
            h.extend_from_slice(&0u16.to_le_bytes()); // extra
            h
        };
        bytes.extend_from_slice(b"PK\x03\x04");
        bytes.extend(fields(false));
        bytes.extend_from_slice(name.as_bytes());
        bytes.extend_from_slice(data);
        central.extend_from_slice(b"PK\x01\x02");
        central.extend(fields(true));
        central.extend_from_slice(&[0; 10]); // comment, disk, attributes
        central.extend_from_slice(&at.to_le_bytes());
        central.extend_from_slice(name.as_bytes());
    }
    let start = u32::try_from(bytes.len()).expect("a small archive");
    let entries = u16::try_from(objects.len()).expect("few entries");
    let length = u32::try_from(central.len()).expect("a small directory");
    bytes.extend(central);
    bytes.extend_from_slice(b"PK\x05\x06");
    bytes.extend_from_slice(&[0; 4]); // this disk, the directory's disk
    bytes.extend_from_slice(&entries.to_le_bytes());
    bytes.extend_from_slice(&entries.to_le_bytes());
    bytes.extend_from_slice(&length.to_le_bytes());
    bytes.extend_from_slice(&start.to_le_bytes());
    bytes.extend_from_slice(&0u16.to_le_bytes()); // comment
    bytes
}

/// The allocations an open of each store makes, at `depth` and at twice
/// that.
fn doubled<O: ObjectSource>(store: impl Fn(usize) -> O, depth: usize) -> (u64, u64) {
    let open = |depth| {
        let objects = store(depth);
        let (opened, made, _) = counted(|| ZarrStore::open(&objects).map(|s| s.left_out()));
        assert!(opened.expect("opens").is_empty());
        made
    };
    (open(depth), open(2 * depth))
}

/// Each level of a walk lists one directory's children. The provided
/// `list_children` filters a `list` of every key below the directory, so a
/// walk down a chain copied every key below each level: quadratic in the
/// depth, which made a 4,000-deep chain take seconds. Listed one child at a
/// time, as each in-memory store and a ZIP archive now do, the walk's
/// allocations grow with the depth: twice the depth, about twice the
/// allocations, where a quadratic cost is four times.
#[test]
fn a_walk_allocates_in_proportion_to_its_depth() {
    let depth = 300;
    for root in [("zarr.json", V3_GROUP), (".zgroup", V2_GROUP)] {
        let memory = |depth| MemoryObjects::from_iter(chain(root, depth));
        let prefetched = |depth| {
            let mut store = PrefetchedObjects::new();
            for (key, bytes) in chain(root, depth) {
                store.insert(key, bytes);
            }
            // Fetched, and absent: a v2 root's attributes are asked for.
            store.insert_absent(".zattrs");
            store
        };
        // Without `zip` there is no archive to add.
        #[cfg_attr(not(feature = "zip"), allow(unused_mut))]
        let mut cases = vec![
            ("MemoryObjects", doubled(memory, depth)),
            ("PrefetchedObjects", doubled(prefetched, depth)),
        ];
        #[cfg(feature = "zip")]
        {
            let zip = |depth| {
                fieldglass_zarr::ZipObjects::new(zipped(&chain(root, depth))).expect("an archive")
            };
            cases.push(("ZipObjects", doubled(zip, depth)));
        }
        for (what, (small, big)) in cases {
            println!("{what} under {}: {small} then {big}", root.0);
            assert!(
                big * 2 <= small * 5,
                "{what} under {}: {small} allocations at {depth} deep and {big} at twice that, \
                 more than 2.5 times",
                root.0
            );
        }
    }
}

/// One key 128 segments deep, each segment 4 KiB: the deepest node the
/// tree holds, with names as long as a crafted store likes. Building the
/// tree made a key for each group above it, each nearly as long as the
/// whole key, so the open held some 64 times the key's length (#2479). The
/// groups now share one copy of the path, and the open holds a small
/// multiple of the key, in each edition, consolidated or walked.
#[test]
fn a_long_named_node_costs_a_small_multiple_of_its_name() {
    let segment = "s".repeat(4096);
    let path = vec![segment.as_str(); 128].join("/");
    let v3_consolidated = format!(
        r#"{{"zarr_format":3,"node_type":"group","consolidated_metadata":{{"kind":"inline","must_understand":false,"metadata":{{"{path}":{V3_ARRAY}}}}}}}"#
    );
    let zmetadata = format!(
        r#"{{"zarr_consolidated_format":1,"metadata":{{".zgroup":{V2_GROUP},"{path}/.zarray":{V2_ARRAY}}}}}"#
    );
    let stores: [(&str, Vec<(String, &str)>); 4] = [
        (
            "v3 consolidated",
            vec![("zarr.json".into(), v3_consolidated.as_str())],
        ),
        (
            "v3 walked",
            vec![
                ("zarr.json".into(), V3_GROUP),
                (format!("{path}/zarr.json"), V3_ARRAY),
            ],
        ),
        (
            "v2 consolidated",
            vec![
                (".zgroup".into(), V2_GROUP),
                (".zmetadata".into(), zmetadata.as_str()),
            ],
        ),
        (
            "v2 walked",
            vec![
                (".zgroup".into(), V2_GROUP),
                (format!("{path}/.zarray"), V2_ARRAY),
            ],
        ),
    ];
    for (what, documents) in stores {
        let objects = MemoryObjects::from_iter(
            documents
                .into_iter()
                .map(|(key, body)| (key, body.as_bytes().to_vec())),
        );
        let (store, _, peak) = counted(|| ZarrStore::open(&objects).expect("opens"));
        println!("{what}: held {peak} at most for a {}-byte key", path.len());
        let names: Vec<String> = store
            .group()
            .arrays_qualified()
            .into_iter()
            .map(|(name, _)| name)
            .collect();
        assert_eq!(names, std::slice::from_ref(&path), "{what}");
        assert!(
            peak <= 16 * path.len(),
            "{what}: opening held {peak} bytes at most for a {}-byte key, more than 16 times it",
            path.len()
        );
    }
}

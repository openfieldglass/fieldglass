//! A block that many objects or groups name is refused at the second name,
//! rather than read once per object, and a deep chain of nested groups lists
//! at the cost of its path rather than its square (#921).
//!
//! Fixtures from `tools/build_hdf5_shared_block_fixtures.py`; provenance in
//! `tests/fixtures/NOTICE.md`. Each test reads the committed bytes through the
//! real listing, counts the reads of the shared block with [`Recording`], and
//! bounds what the listing holds at once with a tracking allocator. The
//! listing is reached through the public reader: every metadata, shape or
//! decode call starts by listing the whole file, so [`list`] asks for the
//! shape of a dataset past the last and reads the listing's dataset count
//! out of the refusal.
//!
//! Measured before the fix, release build, peak RSS of the whole process
//! (the PR records the table): the continuation fixture listed in 27 ms at
//! 67 MB, the attribute fixture resolved in 103 ms at 103 MB, the link fixture
//! listed in 36 ms at 36 MB, the local-heap fixture resolved in 15 ms at
//! 25 MB, and the chain listed in 28 ms at 62 MB. At four times the objects
//! (or depth) the same shapes took up to 671 ms and 590 MB.
//!
//! A valid file whose names pass the 64 MiB a listing holds is refused as
//! [`ArrayError::ListingTooLarge`], which says the file is fine.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use fieldglass_core::array::{ArrayError, LeftOutCause};
use fieldglass_core::testing::Recording;
use fieldglass_netcdf::{FieldglassError, NetcdfReader};

/// 256 datasets whose headers all continue into one 256 KiB chunk.
const CONTINUATION: &[u8] = include_bytes!("fixtures/hdf5_shared_continuation.h5");
/// 256 datasets whose Attribute Info names `owner`'s dense storage: 64
/// attributes of 3,000 bytes.
const ATTRIBUTES: &[u8] = include_bytes!("fixtures/hdf5_shared_attribute_storage.h5");
/// 256 groups whose Link Info names `owner`'s dense storage: 64 links named
/// with 1,000 characters.
const LINKS: &[u8] = include_bytes!("fixtures/hdf5_shared_link_storage.h5");
/// 128 groups whose symbol tables name the root's local heap, each with one
/// member named by its 60,000-character name.
const LOCAL_HEAP: &[u8] = include_bytes!("fixtures/hdf5_shared_local_heap.h5");
/// 600 nested groups named with 200 characters, and one dataset at the bottom.
const CHAIN: &[u8] = include_bytes!("fixtures/hdf5_deep_group_chain.h5");
/// The same chain, every group tracking the creation order of its links.
const CHAIN_TRACKED: &[u8] = include_bytes!("fixtures/hdf5_deep_group_chain_tracked.h5");
/// The tracked chain, each group's one link stating no creation order.
const CHAIN_UNORDERED: &[u8] = include_bytes!("fixtures/hdf5_deep_group_chain_unordered.h5");
/// The untracked chain, each group with a `float32` attribute `a` that sets
/// byte-order bit 6 in a version-1 datatype message.
const CHAIN_FLOAT_ATTRIBUTES: &[u8] =
    include_bytes!("fixtures/hdf5_deep_group_chain_float_attributes.h5");
/// One dataset with twelve attributes in dense storage, linked as `v` and `w`.
const HARD_LINKED: &[u8] = include_bytes!("fixtures/hdf5_hard_linked_dense_attributes.h5");
/// 100 nested groups named with 360 characters, and one dataset with 2,001
/// names at the bottom: 72 MB of path-qualified names.
const PAST_NAME_CAP: &[u8] = include_bytes!("fixtures/hdf5_deep_group_chain_past_name_cap.h5");
/// One dataset whose Attribute Info names its heap's huge-object B-tree (type
/// 1) as its attribute name index too.
const TWO_ROLES: &[u8] = include_bytes!("fixtures/hdf5_btree_in_two_roles.h5");

struct Tracking;

thread_local! {
    static ARMED: Cell<bool> = const { Cell::new(false) };
    static LIVE: Cell<isize> = const { Cell::new(0) };
    static PEAK: Cell<isize> = const { Cell::new(0) };
}

fn note(delta: isize) {
    // `try_with`: the allocator also runs while thread-locals are torn down.
    let _ = ARMED.try_with(|armed| {
        if armed.get() {
            let _ = LIVE.try_with(|live| {
                live.set(live.get() + delta);
                let _ = PEAK.try_with(|peak| peak.set(peak.get().max(live.get())));
            });
        }
    });
}

// SAFETY: every method forwards to `System` unchanged; tracking touches only
// const-initialized thread-locals, which never allocate.
unsafe impl GlobalAlloc for Tracking {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        note(layout.size() as isize);
        // SAFETY: the caller's contract for `alloc`, passed through.
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        note(layout.size() as isize);
        // SAFETY: as above.
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        note(new_size as isize - layout.size() as isize);
        // SAFETY: as above.
        unsafe { System.realloc(ptr, layout, new_size) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        note(-(layout.size() as isize));
        // SAFETY: as above.
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Tracking = Tracking;

/// The most bytes live at once, counted from zero when `f` starts, while `f`
/// runs on this thread. What `f` returns is dropped before the count stops.
fn peak_while<R>(f: impl FnOnce() -> R) -> (isize, R) {
    LIVE.with(|l| l.set(0));
    PEAK.with(|p| p.set(0));
    ARMED.with(|a| a.set(true));
    let result = f();
    ARMED.with(|a| a.set(false));
    (PEAK.with(Cell::get), result)
}

const MB: isize = 1 << 20;

/// `bytes` opened through a [`Recording`], with the reads the opening made
/// forgotten, so what it records next is the listing's.
fn open(bytes: &'static [u8]) -> NetcdfReader<Recording<&'static [u8]>> {
    let reader = NetcdfReader::from_source(Recording::new(bytes)).expect("opens");
    reader.source().clear();
    reader
}

/// List every object in the file, as every call on the reader does first,
/// and return how many datasets it found: the bound of the refusal for a
/// decode index past them all.
fn list<S: fieldglass_netcdf::ByteSource>(
    reader: &NetcdfReader<S>,
) -> Result<usize, FieldglassError> {
    match reader.variable_shape(usize::MAX) {
        Err(FieldglassError::OutOfRange { bound, .. }) => Ok(bound),
        Err(e) => Err(e),
        Ok(shape) => panic!("a decode index past every dataset has a shape {shape:?}"),
    }
}

/// Reads of at least `len` bytes: those that could have held the shared block.
fn reads_of(source: &Recording<&[u8]>, len: u64) -> usize {
    source.reads().iter().filter(|r| r.len >= len).count()
}

/// A store two objects share is refused by policy: libhdf5 reads it, so the
/// file is valid and the class says so (#987).
fn refused_by_policy(result: Result<impl std::fmt::Debug, FieldglassError>, store: &str) {
    let err = result.expect_err("a store named by two objects is refused");
    match err.kind() {
        FieldglassError::Array(ArrayError::SharedStorage { what }) => assert_eq!(*what, store),
        other => panic!("expected SharedStorage, got {other:?}"),
    }
    assert!(err.to_string().contains("The file itself is fine"), "{err}");
}

/// 256 headers continuing into one chunk: the first header is listed, and
/// each other one is left out as damaged, the chunk refused before it reads
/// it (#2403). libhdf5 2.0.0 opens the first dataset and refuses the second
/// the same way ("incorrect number of chunks after deserializing object
/// header chunk").
#[test]
fn headers_continuing_into_one_chunk_leave_all_but_the_first_out() {
    let reader = open(CONTINUATION);
    let source = reader.source();
    let (peak, resolved) = peak_while(|| reader.hdf5_metadata());
    let meta = resolved.expect("the first header is listed");
    assert_eq!(meta.variables.len(), 1, "{:?}", meta.variables);
    assert_eq!(meta.unsupported.len(), 255);
    for left_out in &meta.unsupported {
        assert_eq!(left_out.cause, LeftOutCause::UnreadableMetadata);
        assert!(
            left_out
                .reason
                .starts_with("the object's header is damaged")
                && left_out.reason.contains("object-header chunk at ")
                && left_out.reason.contains("overlaps one already read"),
            "{}",
            left_out.reason
        );
    }
    // The first header reads the chunk, and no other does. Before #921 it
    // was read 256 times; from #921 to #2403, twice, as the second header
    // read it before the listing refused it.
    assert_eq!(reads_of(source, 256 << 10), 1, "{:?}", source.reads().len());
    // Before #921: 64 MiB of copies held in the header memo.
    assert!(peak < 4 * MB, "peak {peak}");
}

/// The same 256 headers, with the chunk they share damaged: its last NIL
/// message's size runs one byte past it. No header reads, so none claims the
/// chunk, and each would read it again. What the headers that fail read is
/// counted, and the listing is refused once it passes 64 MiB (#2403), so the
/// chunk is read a bounded number of times rather than once per name.
#[test]
fn damaged_headers_reading_one_chunk_are_refused_past_a_cap() {
    let mut file = CONTINUATION.to_vec();
    // The chunk is the file's last 256 KiB: four NIL messages of 65,536
    // bytes, each an 8-byte message header and 65,528 bytes of data.
    let last = file.len() - 65_536;
    assert_eq!(
        &file[last..last + 4],
        &[0, 0, 0xf8, 0xff],
        "the last NIL message"
    );
    file[last + 2..last + 4].copy_from_slice(&65_529u16.to_le_bytes());
    let file: &'static [u8] = Box::leak(file.into_boxed_slice());
    let reader = open(file);
    let source = reader.source();
    let err = reader.hdf5_metadata().expect_err("the listing is refused");
    assert!(
        err.to_string()
            .contains("the object headers that could not be read came to more than 64 MiB"),
        "{err}"
    );
    let reads = reads_of(source, 256 << 10);
    assert!((250..=256).contains(&reads), "{reads} reads of the chunk");
}

#[test]
fn datasets_sharing_one_dense_attribute_store_are_refused() {
    let reader = open(ATTRIBUTES);
    let source = reader.source();
    // Listing the objects reads no attributes.
    assert_eq!(list(&reader).unwrap(), 257);
    source.clear();
    let (peak, resolved) = peak_while(|| reader.hdf5_metadata());
    refused_by_policy(resolved, "dense attribute or link store");
    // `owner`'s 64 attributes, each read once. Every dataset read all 64,
    // twice: 32,896 reads.
    assert!(reads_of(source, 3000) <= 64, "{}", reads_of(source, 3000));
    // Before: 103 MB, 49 MB of it the attribute values copied per dataset.
    assert!(peak < 4 * MB, "peak {peak}");
}

/// A decode looks up the attributes its mask reads by name, in the dense
/// name index, so it reads no attribute of another name (#2615). Each of the
/// 257 decodes here listed all 64 of `owner`'s attributes before, loading
/// every block of the heap: 63.6 MB for this 329 KB file.
#[test]
fn a_decode_reads_no_dense_attribute_its_mask_does_not_name() {
    let reader = open(ATTRIBUTES);
    let source = reader.source();
    let count = list(&reader).unwrap();
    assert_eq!(count, 257);
    source.clear();
    for index in 0..count {
        let values = reader.decode_variable_raw(index).expect("decodes");
        assert_eq!(values, [Some(0.0)], "{index}");
    }
    let bytes: u64 = source.reads().iter().map(|r| r.len).sum();
    // Before: 63,582,828 bytes.
    assert!(bytes < 4 << 20, "{bytes} bytes read");
    assert_eq!(reads_of(source, 3000), 0, "no heap block is read");
}

#[test]
fn groups_sharing_one_dense_link_store_are_refused() {
    let reader = open(LINKS);
    let source = reader.source();
    let (peak, listed) = peak_while(|| list(&reader));
    refused_by_policy(listed, "dense attribute or link store");
    // `owner`'s 64 link names, each read once, and its B-tree leaf. Every
    // group read all 64.
    let names: Vec<_> = source
        .reads()
        .into_iter()
        .filter(|r| r.len >= 1000)
        .map(|r| (r.start, r.len))
        .collect();
    let distinct: std::collections::HashSet<_> = names.iter().collect();
    assert_eq!(distinct.len(), names.len(), "no block is read twice");
    assert!(names.len() <= 65, "{}", names.len());
    // Before: 16,449 objects listed under 16.6 MB of names.
    assert!(peak < 4 * MB, "peak {peak}");
}

/// A B-tree named in two roles is corrupt, not a shared store (#1005). One
/// object is involved: its heap reads the tree as its huge-object index, and
/// its Attribute Info names the same tree as its attribute name index. The
/// tree is type 1, which no attribute index is, so the second read refuses
/// its type. Before, the second claim repeated the first under one label for
/// every B-tree, and the file was reported as two objects sharing a store.
///
/// That is damage to the one dataset's attribute storage, so it is left out
/// and the rest of the file is listed (#2403).
#[test]
fn a_btree_named_in_two_roles_is_corrupt_not_shared() {
    let reader = NetcdfReader::from_bytes(TWO_ROLES.to_vec()).unwrap();
    let meta = reader.hdf5_metadata().expect("the file is listed");
    assert_eq!(meta.unsupported.len(), 1, "{:?}", meta.unsupported);
    let v = &meta.unsupported[0];
    assert_eq!(v.name, "v");
    assert_eq!(v.cause, LeftOutCause::UnreadableMetadata);
    assert_eq!(
        v.reason,
        "parse error: the dataset's attribute storage is damaged: B-tree v2 type 1 is not one \
         the format uses for attributes (8 or 9)"
    );
}

#[test]
fn groups_sharing_one_local_heap_are_refused() {
    let reader = open(LOCAL_HEAP);
    let source = reader.source();
    let (peak, listed) = peak_while(|| list(&reader));
    refused_by_policy(listed, "local heap");
    // The root reads its long name; no group reads it again. Every group did.
    assert!(
        reads_of(source, 60_000) <= 1,
        "{}",
        reads_of(source, 60_000)
    );
    // Before: 129 objects under 7.7 MB of names.
    assert!(peak < 2 * MB, "peak {peak}");
}

#[test]
fn a_deep_chain_of_groups_lists_at_the_cost_of_its_path() {
    let reader = open(CHAIN);
    let (peak, listed) = peak_while(|| list(&reader));
    let listed = listed.expect("a valid file lists");
    // h5py lists the same one dataset, 600 groups down; its name is checked
    // through the metadata below.
    let path: String = (0..600)
        .map(|i| format!("/{i:05}{}", "g".repeat(195)))
        .collect();
    assert_eq!(listed, 1);
    // The path is 120,600 bytes. Every level held its own copy of the path
    // above it, 36 MB in all, and the listing peaked at 62 MB of RSS.
    assert!(peak < 4 * MB, "peak {peak}");

    // It resolves and decodes too.
    let reader = NetcdfReader::from_bytes(CHAIN.to_vec()).unwrap();
    let meta = reader.hdf5_metadata().unwrap();
    assert_eq!(meta.variables.len(), 1);
    assert_eq!(meta.variables[0].name, format!("{path}/v"));
    let values = reader.decode_variable_raw(0).unwrap();
    assert_eq!(values, vec![Some(0.0), Some(1.0), Some(2.0), Some(3.0)]);
}

/// A chain of groups that track creation order, as every group netCDF-C
/// writes does, costs its path once too, and its metadata as little: the
/// order of each group is kept by its name and its parent, with no copy of
/// its path (#2752). A copy per level took 153 MB of RSS over 1,200
/// levels.
#[test]
fn a_deep_chain_of_tracked_groups_lists_at_the_cost_of_its_path() {
    let reader = open(CHAIN_TRACKED);
    let (peak, listed) = peak_while(|| list(&reader));
    assert_eq!(listed.expect("a valid file lists"), 1);
    assert!(peak < 4 * MB, "peak {peak}");

    let path: String = (0..600)
        .map(|i| format!("/{i:05}{}", "g".repeat(195)))
        .collect();
    let (peak, meta) = peak_while(|| {
        NetcdfReader::from_bytes(CHAIN_TRACKED.to_vec())
            .unwrap()
            .hdf5_metadata()
            .map(|m| m.variables)
    });
    let variables = meta.unwrap();
    assert_eq!(variables.len(), 1);
    assert_eq!(variables[0].name, format!("{path}/v"));
    assert!(peak < 4 * MB, "peak {peak}");
}

/// Every group of a deep chain that tracks creation order with links that
/// state none is reported, and its findings cost no more than the listing:
/// a path is built only for a finding that is listed, and shows its last
/// bytes. Building all 601 paths up front took 177 MB of RSS over 1,200
/// levels (#2752).
#[test]
fn the_findings_of_a_deep_unordered_chain_cost_no_path_per_group() {
    use fieldglass_core::array::ArraySource;
    let (peak, findings) = peak_while(|| {
        let reader = NetcdfReader::from_bytes(CHAIN_UNORDERED.to_vec()).unwrap();
        let arrays = fieldglass_netcdf::NetcdfArrays::open(reader).unwrap();
        arrays.findings()
    });
    let findings: Vec<_> = findings
        .into_iter()
        .filter(|f| f.rule().id() == "hdf5.link.creation-order")
        .collect();
    assert_eq!(findings.len(), fieldglass_core::FINDINGS_PER_RULE);
    assert_eq!(findings[0].object(), Some("/"));
    assert_eq!(
        findings[1].object(),
        Some(format!("/00000{}", "g".repeat(195)).as_str())
    );
    let deep = findings[99].object().unwrap();
    assert!(deep.starts_with('…') && deep.len() < 300, "{deep}");
    assert!(
        deep.ends_with(&format!("/00098{}", "g".repeat(195))),
        "{deep}"
    );
    assert!(findings.iter().all(|f| f.message().len() < 600));
    assert_eq!(findings[99].unlisted(), 501);
    assert!(peak < 4 * MB, "peak {peak}");
}

/// A repaired attribute on every group of a deep chain is reported, and
/// its findings cost no more than the listing: a repair keeps its group's
/// path cut to its last 256 bytes, and the walk holds one path. Keeping
/// each full path took 586 MB over 2,400 levels (#2752).
#[test]
fn the_findings_of_a_deep_chain_of_repaired_attributes_cost_no_path_per_group() {
    use fieldglass_core::array::ArraySource;
    let (peak, findings) = peak_while(|| {
        let reader = NetcdfReader::from_bytes(CHAIN_FLOAT_ATTRIBUTES.to_vec()).unwrap();
        let arrays = fieldglass_netcdf::NetcdfArrays::open(reader).unwrap();
        arrays.findings()
    });
    let findings: Vec<_> = findings
        .into_iter()
        .filter(|f| f.rule().id() == "hdf5.datatype.float-byte-order")
        .collect();
    assert_eq!(findings.len(), fieldglass_core::FINDINGS_PER_RULE);
    assert_eq!(findings[99].unlisted(), 500);
    let first = format!("/00000{}", "g".repeat(195));
    assert_eq!(
        findings[0].object(),
        Some(format!("{first} attribute \"a\"").as_str())
    );
    let deep = findings[99].object().unwrap();
    assert!(deep.starts_with('…') && deep.len() < 300, "{deep}");
    assert!(
        deep.ends_with(&format!("/00099{} attribute \"a\"", "g".repeat(195))),
        "{deep}"
    );
    assert!(findings.iter().all(|f| f.message().len() < 600));
    assert!(peak < 4 * MB, "peak {peak}");
}

#[test]
fn one_object_reached_by_two_names_is_not_two_objects_sharing_a_store() {
    // h5py lists `v` and `w` with the same twelve attributes. The object is
    // described once and listed under both names, so its dense storage is
    // claimed once.
    let reader = NetcdfReader::from_bytes(HARD_LINKED.to_vec()).unwrap();
    let meta = reader
        .hdf5_metadata()
        .expect("a hard link is not a shared store");
    let names: Vec<&str> = meta.variables.iter().map(|v| v.name.as_str()).collect();
    assert_eq!(names, ["v", "w"]);
    let want: Vec<String> = (0..12).map(|i| format!("a{i:02}")).collect();
    for v in &meta.variables {
        let attrs: Vec<&str> = v.attributes.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(attrs, want, "{}", v.name);
        assert_eq!(v.attributes[11].values, [11.0], "{}", v.name);
    }
    assert_eq!(meta.variables[0].decode_index, 0);
    assert_eq!(meta.variables[1].decode_index, 1);
}

/// A dataset whose datatype is damaged and that is reached by two hard links
/// is left out under each name, with the same reason and cause, and each
/// keeps its own slot (#2331). The header is read once: the second link
/// takes what the first found. h5py (libhdf5 2.0.0) refuses both `v` and `w`
/// with "unknown datatype class found" on the same bytes.
#[test]
fn a_damaged_dataset_reached_by_two_hard_links_is_left_out_under_both() {
    // `v`'s version-2 object header: its datatype's class-and-version byte,
    // and its checksum (Jenkins lookup3 over bytes 179..581).
    const DATATYPE: usize = 215;
    const CHECKSUM: usize = 581;
    let mut file = HARD_LINKED.to_vec();
    assert_eq!(file[DATATYPE], 0x11, "v's float32 datatype");
    assert_eq!(&file[CHECKSUM..CHECKSUM + 4], &0xe92e_86f0u32.to_le_bytes());
    // Class 12, which the format reserves. The checksum of the patched
    // header, from `lookup3` in `tools/build_hdf5_fixed_array_count_fixture.py`.
    file[DATATYPE] = 0x1c;
    file[CHECKSUM..CHECKSUM + 4].copy_from_slice(&0xe900_6654u32.to_le_bytes());
    let reader = NetcdfReader::from_bytes(file).unwrap();
    let meta = reader.hdf5_metadata().expect("the file opens");
    assert!(meta.variables.is_empty(), "{:?}", meta.variables);
    let left_out: Vec<_> = meta
        .unsupported
        .iter()
        .map(|u| (u.name.as_str(), u.reason.as_str(), &u.cause, u.decode_index))
        .collect();
    let reason = "parse error: HDF5 datatype class 12 is reserved: the format specification \
                  (version 4.0) defines classes 0 to 11";
    let cause = &fieldglass_netcdf::LeftOutCause::UnreadableMetadata;
    assert_eq!(left_out, [("v", reason, cause, 0), ("w", reason, cause, 1)]);
}

#[test]
fn names_past_what_a_listing_holds_are_too_large_not_corrupt() {
    // h5py visits all 101 objects; the file is valid, only larger than one
    // listing keeps, so the refusal says so rather than reporting a parse
    // error.
    let reader = NetcdfReader::from_bytes(PAST_NAME_CAP.to_vec()).unwrap();
    let err = list(&reader).expect_err("past the name cap");
    assert!(
        matches!(
            err,
            FieldglassError::Array(ArrayError::ListingTooLarge {
                limit: 67_108_864,
                ..
            })
        ),
        "{err:?}"
    );
    assert!(err.to_string().contains("The file itself is fine"), "{err}");
}

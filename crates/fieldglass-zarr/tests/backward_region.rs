//! A region with a range that starts after it ends is the caller's mistake,
//! refused as `InvalidRequest` naming the axis and both bounds, by every
//! entry of the store that takes a region (#2748): `read_region`,
//! `read_region_physical`, `chunk_keys`, `shard_indexes`,
//! `inner_chunk_ranges`, `unfetched_for` and `unfetched_keys_for`. Until
//! 0.7.0 each read such a region as empty.
//!
//! A range that starts where it ends is empty, not backward, and still reads
//! as nothing. Read over a committed directory store and its zipped twin, as
//! a host hands them over. The kerchunk form of the same store is in
//! `fieldglass-fetchplan`'s `kerchunk_object_source.rs`.
#![cfg(all(feature = "codecs", feature = "zip"))]
// The regions below are written backward on purpose.
#![allow(clippy::reversed_empty_ranges)]

use std::ops::Range;
use std::path::Path;

use fieldglass_core::FieldglassError;
use fieldglass_core::array::ArraySource;
use fieldglass_core::bytes::{MemoryObjects, ObjectSource};
use fieldglass_zarr::{ZarrStore, ZipObjects};

/// A committed directory store as the objects a host hands over.
fn directory(dir: &str) -> ZarrStore<MemoryObjects> {
    fn walk(root: &Path, dir: &Path, out: &mut MemoryObjects) {
        for entry in std::fs::read_dir(dir).unwrap_or_else(|e| panic!("{dir:?}: {e}")) {
            let path = entry.expect("entry").path();
            if path.is_dir() {
                walk(root, &path, out);
            } else {
                let key = path
                    .strip_prefix(root)
                    .expect("under the root")
                    .components()
                    .map(|c| c.as_os_str().to_string_lossy().into_owned())
                    .collect::<Vec<_>>()
                    .join("/");
                out.insert(key, std::fs::read(&path).expect("read"));
            }
        }
    }
    let root = format!("tests/fixtures/stores/{dir}");
    let mut objects = MemoryObjects::new();
    walk(Path::new(&root), Path::new(&root), &mut objects);
    ZarrStore::open(objects).unwrap_or_else(|e| panic!("{dir}: {e}"))
}

fn zipped(name: &str) -> ZarrStore<ZipObjects<Vec<u8>>> {
    let path = format!("tests/fixtures/zips/{name}.zarr.zip");
    let bytes = std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
    let objects = ZipObjects::new(bytes).unwrap_or_else(|e| panic!("{name}: {e}"));
    ZarrStore::open(objects).unwrap_or_else(|e| panic!("{name}: {e}"))
}

/// What every entry that takes a region answers for `region` of `array`,
/// by name, each the error's text or the count it returned.
fn every_entry<O: ObjectSource>(
    store: &ZarrStore<O>,
    array: &str,
    region: &[Range<u64>],
) -> Vec<(&'static str, Result<usize, FieldglassError>)> {
    vec![
        (
            "read_region",
            store.read_region(array, region).map(|v| v.len()),
        ),
        (
            "read_region_physical",
            store.read_region_physical(array, region).map(|v| v.len()),
        ),
        (
            "chunk_keys",
            store.chunk_keys(array, region).map(|k| k.len()),
        ),
        (
            "shard_indexes",
            store
                .shard_indexes(array, region)
                .map(|i| i.map_or(0, |i| i.len())),
        ),
        (
            "inner_chunk_ranges",
            store
                .inner_chunk_ranges(array, region)
                .map(|i| i.map_or(0, |i| i.len())),
        ),
        (
            "unfetched_for",
            store.unfetched_for(array, region).map(|k| k.len()),
        ),
        (
            "unfetched_keys_for",
            store.unfetched_keys_for(array, region).map(|k| k.len()),
        ),
    ]
}

/// Every entry refuses `region` as the caller's request, naming the range
/// on `axis`.
fn refused<O: ObjectSource>(store: &ZarrStore<O>, array: &str, region: &[Range<u64>], axis: usize) {
    let range = &region[axis];
    let said = format!(
        "the range {}..{} on axis {axis} runs backward",
        range.start, range.end
    );
    for (entry, answer) in every_entry(store, array, region) {
        let err = answer.expect_err(&format!("{entry} {array} {region:?} refuses"));
        match err.kind() {
            FieldglassError::InvalidRequest { detail, .. } => {
                assert!(detail.contains(&said), "{entry}: {detail}");
            }
            other => panic!("{entry} {region:?}: not InvalidRequest: {other:?}"),
        }
        assert!(!err.is_source_failure(), "{entry}: {err}");
    }
}

/// Every entry answers `region` as empty: no values, no keys, nothing owed.
fn empty<O: ObjectSource>(store: &ZarrStore<O>, array: &str, region: &[Range<u64>]) {
    for (entry, answer) in every_entry(store, array, region) {
        match answer {
            Ok(n) => assert_eq!(n, 0, "{entry} {region:?}"),
            Err(e) => panic!("{entry} {region:?}: {e}"),
        }
    }
}

/// The refusals over one store's array: a backward range on the first
/// axis, on a later one, on a later one after an empty axis (which planned
/// nothing until 0.7.0), and one past the shape as well as backward, which
/// is refused as backward. Each array is 5 x 7.
fn backward_cases<O: ObjectSource>(store: &ZarrStore<O>, array: &str) {
    refused(store, array, &[3..1, 0..7], 0);
    refused(store, array, &[0..5, 6..2], 1);
    refused(store, array, &[2..2, 6..2], 1);
    refused(store, array, &[9..8, 0..7], 0);
}

/// A range that starts where it ends, on either axis, is still empty.
fn empty_cases<O: ObjectSource>(store: &ZarrStore<O>, array: &str) {
    for region in [[2..2, 0..7], [0..5, 7..7], [0..0, 0..0], [5..5, 3..3]] {
        empty(store, array, &region);
    }
}

/// A sharded `s`, so the shard plans have something to plan, and an
/// unsharded `temp`, for which they answer `None` but still refuse; each
/// as a directory and as a zip.
#[test]
fn a_range_that_runs_backward_is_refused_on_any_axis_by_every_entry() {
    backward_cases(&directory("v3_sharded"), "s");
    backward_cases(&zipped("v3_sharded_deflated"), "s");
    backward_cases(&directory("v2_nested"), "temp");
    backward_cases(&zipped("v2_nested"), "temp");
}

#[test]
fn a_range_that_starts_where_it_ends_still_reads_as_empty() {
    empty_cases(&directory("v3_sharded"), "s");
    empty_cases(&zipped("v3_sharded_deflated"), "s");
    empty_cases(&directory("v2_nested"), "temp");
    empty_cases(&zipped("v2_nested"), "temp");
}

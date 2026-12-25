//! A file whose listing holds more than the reader keeps is refused through
//! `Session` as `unsupported`, saying the file is fine (#921).
//!
//! `hdf5_deep_group_chain_past_name_cap.h5` (117 KB, provenance in the NetCDF
//! fixtures' `NOTICE.md`) is a valid file: 100 nested groups named with 360
//! characters, and a dataset with 2,001 names at the bottom. Each name carries
//! the 36 KB path above it, 72 MB in all, past the 64 MiB of path-qualified
//! names one listing holds. h5py visits all of it. Embedded so the
//! `wasm32-wasip1` run reads it. The reader-level test is `fieldglass-netcdf`'s
//! `tests/hdf5_shared_blocks.rs`.
//!
//! The shared-block fixtures (`hdf5_shared_*.h5`) are valid files that libhdf5
//! reads, except the continuation one, which it refuses too. The three it reads
//! are `unsupported` and the continuation file is `decode` (#987).

use fieldglass::{LeftOutCause, Session};

const PAST_NAME_CAP: &[u8] =
    include_bytes!("../../fieldglass-netcdf/tests/fixtures/hdf5_deep_group_chain_past_name_cap.h5");

#[test]
fn a_listing_past_the_name_cap_is_unsupported_not_a_decode_error() {
    let refused = Session::open(PAST_NAME_CAP.to_vec()).expect_err("past the name cap");
    assert_eq!(refused.code(), "unsupported", "{refused:?}");
    let message = refused.message();
    assert!(
        message.contains("bytes of path-qualified names")
            && message.contains("The file itself is fine"),
        "{message}"
    );
}

// A file that shares a store libhdf5 reads is refused by policy, not as corrupt
// (#987). The shared continuation chunk is refused by libhdf5 too, in every
// header after the first, so those headers are left out as damaged (#2403).
const ATTRIBUTES: &[u8] =
    include_bytes!("../../fieldglass-netcdf/tests/fixtures/hdf5_shared_attribute_storage.h5");
const LINKS: &[u8] =
    include_bytes!("../../fieldglass-netcdf/tests/fixtures/hdf5_shared_link_storage.h5");
const LOCAL_HEAP: &[u8] =
    include_bytes!("../../fieldglass-netcdf/tests/fixtures/hdf5_shared_local_heap.h5");
const CONTINUATION: &[u8] =
    include_bytes!("../../fieldglass-netcdf/tests/fixtures/hdf5_shared_continuation.h5");

#[test]
fn a_store_libhdf5_reads_is_unsupported_and_a_block_it_refuses_is_decode() {
    for (name, bytes, store) in [
        ("attributes", ATTRIBUTES, "dense attribute or link store"),
        ("links", LINKS, "dense attribute or link store"),
        ("local heap", LOCAL_HEAP, "local heap"),
    ] {
        let refused = Session::open(bytes.to_vec()).expect_err(name);
        assert_eq!(refused.code(), "unsupported", "{name}: {refused:?}");
        let message = refused.message();
        assert!(
            message.contains(store) && message.contains("The file itself is fine"),
            "{name}: {message}"
        );
    }
    // Each header after the first that continues into the one chunk is
    // damaged, and left out (#2403), as libhdf5 refuses it.
    let session = Session::open(CONTINUATION.to_vec()).expect("shared continuation");
    // The first, listed: a 1-D array, among those no map is drawn from.
    assert_eq!(session.variables().len() + session.undrawable().len(), 1);
    let left_out = session.left_out();
    assert_eq!(left_out.len(), 255);
    assert!(
        left_out
            .iter()
            .all(|l| l.cause == LeftOutCause::UnreadableMetadata),
        "{left_out:?}"
    );
}

// One B-tree named in two roles, an attribute index that is its heap's
// huge-object index, is corrupt, not a shared store (#1005).
const TWO_ROLES: &[u8] =
    include_bytes!("../../fieldglass-netcdf/tests/fixtures/hdf5_btree_in_two_roles.h5");

/// It is damage to the one dataset's attribute storage, which is left out
/// as unreadable, not as unsupported (#2403).
#[test]
fn a_btree_named_in_two_roles_is_decode_not_unsupported() {
    let session = Session::open(TWO_ROLES.to_vec()).expect("one tree in two roles");
    let left_out = session.left_out();
    assert_eq!(left_out.len(), 1, "{left_out:?}");
    assert_eq!(left_out[0].cause, LeftOutCause::UnreadableMetadata);
    assert!(
        !left_out[0].reason.contains("The file itself is fine"),
        "{}",
        left_out[0].reason
    );
}

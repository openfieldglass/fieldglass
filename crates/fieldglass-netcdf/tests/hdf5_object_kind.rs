//! An HDF5 object is a group, a dataset or a named datatype by the messages
//! its header carries, and a header with none of them is none of the three
//! (#2526).
//!
//! libhdf5 decides a group by its Symbol Table or Link Info message
//! (`H5O__group_isa`; HDF5 File Format Specification IV.A.2), and refuses a
//! header that no object class claims as "unable to determine object type"
//! (`H5O__obj_class_real`). It opens any object as the root, since
//! `H5G_mkroot` does not ask its type, and visits a dataset or named
//! datatype there as an object with no links.
//!
//! Each test patches a committed fixture, checking the old bytes first, and
//! recomputes the checksum the patch covers with lookup3 (HDF5's
//! `H5_checksum_lookup3`). The oracle is h5py 3.16.0 over libhdf5 2.0.0;
//! `tests/fixtures/NOTICE.md` records what it makes of each file.

use fieldglass_core::FieldglassError;
use fieldglass_core::array::LeftOutCause;
use fieldglass_netcdf::{Hdf5Metadata, NetcdfReader};

/// A version-2 superblock whose extension, at 48, holds a shared message
/// table; the root group's header is at 135.
const SOHM: &[u8] = include_bytes!("fixtures/hdf5_sohm.h5");
/// A version-3 superblock after a 512-byte userblock; the root group is at
/// 48 and the dataset `v` at 179, both relative to the superblock.
const USERBLOCK: &[u8] = include_bytes!("fixtures/hdf5_userblock_latest.h5");
/// A version-3 superblock; the root group is at 48 and the named datatype
/// `mytype` at 179.
const COMMITTED: &[u8] = include_bytes!("fixtures/hdf5_committed_datatype_latest.h5");
/// A version-3 superblock; the dataset `v` is at 179, with dimension scales
/// `x` and `y` and a second dataset `c`.
const LATEST: &[u8] = include_bytes!("fixtures/hdf5_no_userblock_latest.h5");

/// `bytes` with each `(at, old, new)` applied, `old` checked first.
fn patched(bytes: &[u8], edits: &[(usize, &[u8], &[u8])]) -> Vec<u8> {
    let mut file = bytes.to_vec();
    for &(at, old, new) in edits {
        assert_eq!(&file[at..at + old.len()], old, "the bytes at {at}");
        file[at..at + new.len()].copy_from_slice(new);
    }
    file
}

fn metadata(bytes: &[u8]) -> Result<Hdf5Metadata, FieldglassError> {
    NetcdfReader::from_bytes(bytes.to_vec())
        .expect("recognized HDF5")
        .hdf5_metadata()
}

fn names(meta: &Hdf5Metadata) -> Vec<&str> {
    meta.variables.iter().map(|v| v.name.as_str()).collect()
}

/// A root whose header carries none of the messages that make a group, a
/// dataset or a named datatype fails the open, naming the header's address.
/// The superblock's root address (36) is set to its extension's header (48),
/// which carries only the shared message table, and its extension address
/// (20) to undefined, with the superblock's checksum (44) recomputed. h5py
/// opens the file and refuses the root: "unable to determine object type".
/// Fieldglass listed it as an empty file before.
#[test]
fn a_root_that_is_no_object_fails_the_open() {
    let file = patched(
        SOHM,
        &[
            (20, &0x30u64.to_le_bytes(), &u64::MAX.to_le_bytes()),
            (36, &0x87u64.to_le_bytes(), &0x30u64.to_le_bytes()),
            (
                44,
                &0xa99a_2625u32.to_le_bytes(),
                &0x99c0_c2e0u32.to_le_bytes(),
            ),
        ],
    );
    let err = metadata(&file).expect_err("the root at 48 is no object");
    match err.kind() {
        FieldglassError::Parse(m) => assert_eq!(
            m,
            "the HDF5 object header at address 48 has no Symbol Table, Link Info or Datatype \
             message, so it is not a group, a dataset or a named datatype"
        ),
        other => panic!("the root at 48: {other:?}"),
    }
}

/// A dataset as the root is held to libhdf5's rule for one, which asks for
/// its Datatype message (`H5O__dset_isa`): with it retyped to NIL (227 after
/// the userblock's 512, its shared flag at 230 cleared, the chunk
/// re-checksummed at 443), the header keeps its dataspace and layout and is
/// no object libhdf5 knows. h5py refuses the root ("unable to determine
/// object type"), and Fieldglass refuses the file.
#[test]
fn a_root_dataset_with_no_datatype_fails_the_open() {
    let file = patched(
        USERBLOCK,
        &[
            (548, &0x30u64.to_le_bytes(), &0xb3u64.to_le_bytes()),
            (
                556,
                &0xe8b4_d685u32.to_le_bytes(),
                &0x5a06_2e7au32.to_le_bytes(),
            ),
            (512 + 227, &[0x03], &[0x00]),
            (512 + 230, &[0x01], &[0x00]),
            (
                512 + 443,
                &0x296e_ca8fu32.to_le_bytes(),
                &0xab33_8812u32.to_le_bytes(),
            ),
        ],
    );
    let err = metadata(&file).expect_err("the root at 179 is no object");
    match err.kind() {
        FieldglassError::Parse(m) => assert_eq!(
            m,
            "the HDF5 object header at address 179 has no Symbol Table, Link Info or \
             Datatype message, so it is not a group, a dataset or a named datatype"
        ),
        other => panic!("the root at 179: {other:?}"),
    }
}

/// A child whose header carries none of those messages is left out as
/// damaged, with that reason, and every other object is listed. `v`'s
/// Dataspace (187), Datatype (227), Fill Value (251) and Data Layout (257)
/// messages are retyped to NIL, the message flags of the two shared ones
/// (230, 254) cleared, and the header chunk's checksum (443) recomputed.
/// h5py lists `v` and refuses to open it ("unable to determine object
/// type"), and opens `c`, `x` and `y`. Fieldglass listed `v` as an empty
/// group before, so it went unmentioned.
#[test]
fn a_child_that_is_no_object_is_left_out_as_damaged() {
    let file = patched(
        LATEST,
        &[
            (187, &[0x01], &[0x00]),
            (227, &[0x03], &[0x00]),
            (230, &[0x01], &[0x00]),
            (251, &[0x05], &[0x00]),
            (254, &[0x01], &[0x00]),
            (257, &[0x08], &[0x00]),
            (
                443,
                &0x296e_ca8fu32.to_le_bytes(),
                &0x125c_371eu32.to_le_bytes(),
            ),
        ],
    );
    let clean = metadata(LATEST).expect("the clean file opens");
    assert!(names(&clean).contains(&"v"), "{:?}", names(&clean));
    assert!(clean.unsupported.is_empty(), "{:?}", clean.unsupported);

    let meta = metadata(&file).expect("the file opens without `v`");
    let left_out: Vec<(&str, &LeftOutCause)> = meta
        .unsupported
        .iter()
        .map(|u| (u.name.as_str(), &u.cause))
        .collect();
    assert_eq!(left_out, [("v", &LeftOutCause::UnreadableMetadata)]);
    let reason = &meta.unsupported[0].reason;
    assert!(
        reason.contains("the object's header is damaged")
            && reason.ends_with(
                "the HDF5 object header at address 179 has no Symbol Table, Link Info or \
                 Datatype message, so it is not a group, a dataset or a named datatype"
            ),
        "{reason}"
    );
    let mut expected: Vec<&str> = names(&clean).into_iter().filter(|&n| n != "v").collect();
    let mut got = names(&meta);
    expected.sort_unstable();
    got.sort_unstable();
    assert_eq!(got, expected);
}

/// A dataset or a named datatype as the root is an object with no links: the
/// file opens and lists nothing, as h5py visits nothing in it. The root
/// address is set to `v`'s header in `USERBLOCK` (548, after the userblock)
/// and to `mytype`'s in `COMMITTED` (36), with each superblock's checksum
/// recomputed.
#[test]
fn a_dataset_or_named_datatype_as_the_root_lists_nothing() {
    let dataset_root = patched(
        USERBLOCK,
        &[
            (548, &0x30u64.to_le_bytes(), &0xb3u64.to_le_bytes()),
            (
                556,
                &0xe8b4_d685u32.to_le_bytes(),
                &0x5a06_2e7au32.to_le_bytes(),
            ),
        ],
    );
    let datatype_root = patched(
        COMMITTED,
        &[
            (36, &0x30u64.to_le_bytes(), &0xb3u64.to_le_bytes()),
            (
                44,
                &0x7913_1604u32.to_le_bytes(),
                &0xea12_a0cbu32.to_le_bytes(),
            ),
        ],
    );
    for (what, clean, file) in [
        ("a dataset", USERBLOCK, dataset_root),
        ("a named datatype", COMMITTED, datatype_root),
    ] {
        let clean = metadata(clean).unwrap_or_else(|e| panic!("{what}: {e}"));
        assert!(!clean.variables.is_empty(), "{what}: the clean file lists");
        let meta = metadata(&file).unwrap_or_else(|e| panic!("{what} as the root: {e}"));
        assert!(meta.variables.is_empty(), "{what}: {:?}", names(&meta));
        assert!(
            meta.unsupported.is_empty(),
            "{what}: {:?}",
            meta.unsupported
        );
    }
}

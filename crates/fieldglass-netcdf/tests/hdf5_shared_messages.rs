//! Shared HDF5 header messages (#2290).
//!
//! A header message whose flag bit 1 is set holds a Shared Message record
//! rather than the message: the message is in another object's header (a
//! committed datatype) or in the file's shared object header message (SOHM)
//! heap. So does the datatype or dataspace of an attribute message whose flag
//! bit 0 or 1 is set, and a dense attribute record whose message flags say
//! shared names its message in the SOHM heap. Each is read through to the
//! message it names. The record was once read as the message, so a dataset of
//! a committed type failed the whole file as a damaged datatype.
//!
//! The fixtures are built by `tools/build_hdf5_shared_message_fixtures.py`
//! with h5py over libhdf5, the oracle for every value pinned here.

use std::collections::BTreeMap;

use fieldglass_core::array::LeftOutCause;
use fieldglass_netcdf::{Hdf5Metadata, NetcdfReader};

const COMMITTED: &[u8] = include_bytes!("fixtures/hdf5_committed_datatype.h5");
const COMMITTED_V1: &[u8] = include_bytes!("fixtures/hdf5_committed_datatype_v1.h5");
const COMMITTED_LATEST: &[u8] = include_bytes!("fixtures/hdf5_committed_datatype_latest.h5");
const SOHM: &[u8] = include_bytes!("fixtures/hdf5_sohm.h5");

fn reader(bytes: &[u8]) -> NetcdfReader {
    NetcdfReader::from_bytes(bytes.to_vec()).expect("recognized HDF5")
}

/// The file's metadata, every shared message read through: no attribute is
/// left out, and the only variables left out or undecodable are the ones the
/// fixture means to be, for their type or filter.
fn metadata(bytes: &[u8]) -> Hdf5Metadata {
    let (meta, unread) = reader(bytes)
        .hdf5_metadata_with_unread()
        .expect("metadata resolves");
    assert_eq!(unread.global(), None);
    assert_eq!(unread.variables().count(), 0, "{unread:?}");
    if bytes == SOHM {
        assert!(meta.unsupported.is_empty(), "{:?}", meta.unsupported);
        let undecodable: Vec<&str> = unread
            .undecodable()
            .iter()
            .map(|u| u.name.as_str())
            .collect();
        assert_eq!(undecodable, ["lzf0", "lzf1"]);
    } else {
        assert!(unread.undecodable().is_empty());
        let left_out: Vec<(&str, &LeftOutCause)> = meta
            .unsupported
            .iter()
            .map(|u| (u.name.as_str(), &u.cause))
            .collect();
        // A committed compound type is read through to its class, and the
        // dataset left out for it, with its cause.
        assert_eq!(left_out.len(), 1, "{left_out:?}");
        assert_eq!(left_out[0].0, "pairs");
        assert!(
            matches!(left_out[0].1, LeftOutCause::UnsupportedDtype { dtype, .. } if dtype == "compound"),
            "{left_out:?}"
        );
    }
    meta
}

fn attrs_of(meta: &Hdf5Metadata, variable: &str) -> BTreeMap<String, String> {
    meta.variables
        .iter()
        .find(|v| v.name == variable)
        .unwrap_or_else(|| panic!("no variable {variable}"))
        .attributes
        .iter()
        .map(|a| (a.name.clone(), a.value.clone()))
        .collect()
}

fn values_of(bytes: &[u8], meta: &Hdf5Metadata, variable: &str) -> Vec<Option<f64>> {
    let index = meta
        .variables
        .iter()
        .find(|v| v.name == variable)
        .unwrap_or_else(|| panic!("no variable {variable}"))
        .decode_index;
    reader(bytes).decode_variable_raw(index).expect("decodes")
}

fn some(values: impl IntoIterator<Item = f64>) -> Vec<Option<f64>> {
    values.into_iter().map(Some).collect()
}

/// A dataset of a committed datatype (shared message version 2, the one
/// libhdf5 writes) resolves to the type the committed object holds, and its
/// values decode. The rest of the file comes with it.
#[test]
fn a_dataset_of_a_committed_datatype_reads_through_to_it() {
    for bytes in [COMMITTED, COMMITTED_LATEST] {
        let meta = metadata(bytes);
        let names: Vec<&str> = meta.variables.iter().map(|v| v.name.as_str()).collect();
        assert_eq!(names, ["committed", "plain"]);
        let committed = &meta.variables[0];
        assert_eq!(committed.nc_type, fieldglass_netcdf::NcType::Float);
        assert_eq!(
            values_of(bytes, &meta, "committed"),
            some([0.0, 1.0, 2.0, 3.0, 4.0, 5.0])
        );
        assert_eq!(values_of(bytes, &meta, "plain"), some([0.0, 1.0, 2.0, 3.0]));
    }
}

/// An attribute whose datatype is committed (attribute message flag bit 0)
/// reads its value through the committed type, on the root and on a
/// variable, in attribute message versions 2 (earliest) and 3 (latest), and
/// in dense storage.
#[test]
fn an_attribute_of_a_committed_datatype_reads_through_to_it() {
    for bytes in [COMMITTED, COMMITTED_LATEST] {
        let meta = metadata(bytes);
        let globals: BTreeMap<_, _> = meta
            .global_attributes
            .iter()
            .map(|a| (a.name.as_str(), a.value.as_str()))
            .collect();
        assert_eq!(globals, BTreeMap::from([("committed_attr", "1.5")]));
        let attrs = attrs_of(&meta, "committed");
        assert_eq!(attrs["scale"], "2.5");
        assert_eq!(attrs["units"], "m");
    }
    let dense = attrs_of(&metadata(COMMITTED_LATEST), "committed");
    for k in 0..10 {
        assert_eq!(dense[&format!("a{k}")], k.to_string(), "a{k}");
    }
    assert_eq!(dense.len(), 12);
}

/// A file with shared object header messages: each dataset's dataspace,
/// datatype, fill value and filter pipeline, and each attribute, compact on
/// the root and dense on the datasets, are stored once in the SOHM heap and
/// read from there, as is each attribute's own datatype and dataspace.
#[test]
fn messages_in_the_shared_message_heap_are_read_from_it() {
    let meta = metadata(SOHM);
    // The value and every element: a dataspace not read through would give
    // another count.
    let globals: Vec<(&str, &str, Vec<f64>)> = meta
        .global_attributes
        .iter()
        .map(|a| (a.name.as_str(), a.value.as_str(), a.values.clone()))
        .collect();
    assert_eq!(
        globals,
        [
            ("title", "t", vec![]),
            ("triple", "0, 1, 2", vec![0.0, 1.0, 2.0])
        ]
    );
    let reader = reader(SOHM);
    for i in 0..3 {
        let name = format!("v{i}");
        let variable = meta.variables.iter().find(|v| v.name == name).unwrap();
        assert_eq!(variable.nc_type, fieldglass_netcdf::NcType::Float);
        let attrs = attrs_of(&meta, &name);
        assert_eq!(attrs.len(), 12, "{name}: {attrs:?}");
        assert_eq!(attrs["units"], "m");
        assert_eq!(attrs["triple"], "0, 1, 2");
        for k in 0..10 {
            assert_eq!(attrs[&format!("a{k}")], k.to_string(), "{name} a{k}");
        }
        let base = f64::from(i);
        assert_eq!(
            values_of(SOHM, &meta, &name),
            some((0..6).map(|v| f64::from(v) + base)),
            "{name}"
        );
        // The storage is read from the shared dataspace and pipeline too.
        let storage = reader
            .variable_storage(variable.decode_index)
            .expect("storage");
        assert_eq!(storage.shape(), [2, 3], "{name}");
        assert_eq!(storage.chunk_shape(), Some([1u64, 3].as_slice()), "{name}");
        let filters: Vec<&str> = storage.filters().iter().map(|f| f.name()).collect();
        assert_eq!(filters, ["deflate"], "{name}");
    }
}

/// Where `needle` is in `bytes`, which must hold it exactly once.
fn only(bytes: &[u8], needle: &[u8]) -> usize {
    let at: Vec<usize> = bytes
        .windows(needle.len())
        .enumerate()
        .filter(|(_, w)| *w == needle)
        .map(|(i, _)| i)
        .collect();
    assert_eq!(at.len(), 1, "{needle:02x?} at {at:?}");
    at[0]
}

/// The Shared Message record of `committed`'s datatype in the earliest
/// fixture: after a version-1 message header of type 3, 16 bytes, flagged
/// constant and shared, naming `mytype`, which `committed_attr`'s record
/// names too (`pairs` names `pair_t`).
fn dataset_record() -> usize {
    let at = attribute_record();
    let mut needle = vec![3, 0, 16, 0, 3, 0, 0, 0];
    needle.extend_from_slice(&COMMITTED[at..at + 10]);
    only(COMMITTED, &needle) + 8
}

/// The Shared Message record of the root attribute `committed_attr`'s
/// datatype in the earliest fixture: right after its name, in a version-2
/// attribute message.
fn attribute_record() -> usize {
    only(COMMITTED, b"committed_attr\0") + b"committed_attr\0".len()
}

fn patched(at: usize, bytes: &[u8]) -> Vec<u8> {
    let mut file = COMMITTED.to_vec();
    file[at..at + bytes.len()].copy_from_slice(bytes);
    file
}

/// A version-1 Shared Message record, as libhdf5 1.4.5 to 1.6.2 wrote it,
/// is read through: its address follows six reserved bytes and a link name
/// offset of "Size of Lengths" bytes (specification 4.0, IV.A.2). h5py
/// reads the same values from the file.
#[test]
fn a_dataset_shared_by_a_version_1_record_reads_through_to_it() {
    let (meta, unread) = reader(COMMITTED_V1)
        .hdf5_metadata_with_unread()
        .expect("resolves");
    assert_eq!(unread.variables().count(), 0, "{unread:?}");
    let left_out: Vec<&str> = meta.unsupported.iter().map(|u| u.name.as_str()).collect();
    assert_eq!(left_out, ["pairs"]);
    let committed = meta
        .variables
        .iter()
        .find(|v| v.name == "committed")
        .unwrap();
    assert_eq!(committed.nc_type, fieldglass_netcdf::NcType::Float);
    assert_eq!(
        values_of(COMMITTED_V1, &meta, "committed"),
        some([0.0, 1.0, 2.0, 3.0, 4.0, 5.0])
    );
    assert_eq!(attrs_of(&meta, "committed")["scale"], "2.5");
}

/// A dataset whose datatype is shared by a record of a version above 3,
/// which a newer edition may define, is left out as unsupported, and the
/// rest of the file is read.
#[test]
fn a_dataset_shared_by_a_record_not_read_is_left_out_alone() {
    for version in [4u8, 255] {
        let why =
            format!("HDF5 shared message version {version} is above the highest this build knows");
        let file = patched(dataset_record(), &[version]);
        let (meta, unread) = reader(&file).hdf5_metadata_with_unread().expect("resolves");
        let left_out: Vec<(&str, &str)> = meta
            .unsupported
            .iter()
            .filter(|u| u.name != "pairs")
            .map(|u| (u.name.as_str(), u.reason.as_str()))
            .collect();
        assert_eq!(left_out.len(), 1, "{left_out:?}");
        assert_eq!(left_out[0].0, "committed");
        assert!(left_out[0].1.contains(&why), "{version}: {}", left_out[0].1);
        let names: Vec<&str> = meta.variables.iter().map(|v| v.name.as_str()).collect();
        assert_eq!(names, ["plain"]);
        assert_eq!(values_of(&file, &meta, "plain"), some([0.0, 1.0, 2.0, 3.0]));
        assert_eq!(meta.global_attributes.len(), 1);
        assert_eq!(unread.global(), None);
    }
}

/// A dataset whose shared datatype record is damaged is left out as a
/// damaged datatype message is (#2331): a type version 2 does not define,
/// and an undefined address. It is named as unreadable metadata, with the
/// reason, and the rest of the file is read.
#[test]
fn a_dataset_shared_by_a_damaged_record_is_left_out_as_damage() {
    let at = dataset_record();
    for (bytes, why) in [
        (vec![2u8, 1], "version 2 type 1 is not defined"),
        ([vec![2u8, 2], vec![0xff; 8]].concat(), "undefined address"),
    ] {
        let file = patched(at, &bytes);
        let meta = reader(&file).hdf5_metadata().expect("resolves");
        let left_out: Vec<_> = meta
            .unsupported
            .iter()
            .filter(|u| u.name != "pairs")
            .collect();
        assert_eq!(left_out.len(), 1, "{left_out:?}");
        assert_eq!(left_out[0].name, "committed");
        assert_eq!(left_out[0].cause, LeftOutCause::UnreadableMetadata);
        assert!(
            left_out[0].reason.starts_with("parse error: ") && left_out[0].reason.contains(why),
            "{}",
            left_out[0].reason
        );
        let names: Vec<&str> = meta.variables.iter().map(|v| v.name.as_str()).collect();
        assert_eq!(names, ["plain"]);
        assert_eq!(values_of(&file, &meta, "plain"), some([0.0, 1.0, 2.0, 3.0]));
    }
}

/// `SOHM` with each `(at, old, new)` applied, `old` checked first.
fn sohm_patched(edits: &[(usize, &[u8], &[u8])]) -> Vec<u8> {
    let mut file = SOHM.to_vec();
    for &(at, old, new) in edits {
        assert_eq!(&file[at..at + old.len()], old, "the bytes at {at}");
        file[at..at + new.len()].copy_from_slice(new);
    }
    file
}

/// Damage to the superblock extension's header or to the shared message
/// table it locates fails the whole file, as libhdf5 fails it: they are the
/// file's structure, not one object's (#2331). Read only when a message is
/// met in the heap, the same damage left out each dataset that shares
/// through it. h5py 3.16.0 (libhdf5 2.0.0) refuses the file on the same
/// bytes, with "bad object header version number" for the extension and
/// "incorrect metadata checksum" for the table and for a table message that
/// lists no indexes.
#[test]
fn a_damaged_shared_message_table_or_superblock_extension_fails_the_file() {
    // The Shared Message Table message's index count, 1, as 0, with the
    // extension header's checksum (lookup3 over bytes 48..93) recomputed.
    let no_indexes = sohm_patched(&[
        (84, &[1], &[0]),
        (
            93,
            &0x4724_f1abu32.to_le_bytes(),
            &0xee75_a9a0u32.to_le_bytes(),
        ),
    ]);
    let err = reader(&no_indexes)
        .hdf5_metadata()
        .err()
        .unwrap_or_else(|| panic!("a table message listing no indexes: the file opened"));
    assert!(
        matches!(err.kind(), fieldglass_core::FieldglassError::Parse(m)
            if m == "the superblock extension's shared message table message lists no table"),
        "{err:?}"
    );
    for (what, at, old, new, why) in [
        // The extension's `OHDR` signature, at 48.
        (
            "the extension's header",
            48,
            &b"O"[..],
            &b"X"[..],
            "object header",
        ),
        // The extension header's version, 2, after the signature, as 0,
        // which the format does not define. A version above 2 may be a
        // newer edition's, and is left to the lazy read (#1061).
        (
            "the extension's header version",
            52,
            &[2],
            &[0],
            "object header",
        ),
        // The table's `SMTB` signature, at 97.
        ("the table's signature", 97, b"S", b"X", "SMTB"),
    ] {
        let file = sohm_patched(&[(at, old, new)]);
        let err = reader(&file)
            .hdf5_metadata()
            .err()
            .unwrap_or_else(|| panic!("{what}: the file opened"));
        assert!(
            matches!(err.kind(), fieldglass_core::FieldglassError::Parse(m) if m.contains(why)),
            "{what}: {err:?}"
        );
    }
}

/// A superblock extension header, or a Shared Message Table message, in a
/// version above the newest this build reads may be a newer edition's
/// (#1061): the file opens, and each dataset that shares a message through
/// the table is left out as unsupported, not as damaged (#2331).
///
/// Both cases diverge from libhdf5, in opposite directions, under that
/// policy. h5py 3.16.0 (libhdf5 2.0.0) fails the file on header version 3,
/// and opens all seven datasets on table message version 1. Fieldglass opens
/// the file in both and leaves out the six that share through the table as
/// unsupported. Recorded in the fixtures' NOTICE.md.
#[test]
fn a_newer_superblock_extension_or_table_leaves_its_sharing_datasets_unsupported() {
    // The extension header's version, after its signature.
    let newer_header = sohm_patched(&[(52, &[2], &[3])]);
    // The table message's version, 0, as 1, with the extension header's
    // checksum (lookup3 over bytes 48..93) recomputed.
    let newer_table = sohm_patched(&[
        (75, &[0], &[1]),
        (
            93,
            &0x4724_f1abu32.to_le_bytes(),
            &0x2b33_df75u32.to_le_bytes(),
        ),
    ]);
    for (what, file) in [("header", newer_header), ("table", newer_table)] {
        let meta = reader(&file)
            .hdf5_metadata()
            .unwrap_or_else(|e| panic!("{what}: {e}"));
        assert!(!meta.unsupported.is_empty(), "{what}");
        for u in &meta.unsupported {
            assert_eq!(
                u.cause,
                LeftOutCause::Unsupported,
                "{what}: {}: {}",
                u.name,
                u.reason
            );
        }
    }
}

/// Damage to one message in the shared message heap is that message's, and
/// leaves out only the datasets that share it, as libhdf5 refuses only
/// those (#2331). The heap's direct block holds the 2 x 3 dataspace the
/// `fill` and `v` datasets share; its version is set to 0 and the block's
/// checksum recomputed. h5py 3.16.0 (libhdf5 2.0.0) refuses `fill0`,
/// `fill1`, `v1` and `v2` with "wrong version number in dataspace message"
/// and opens `v0`, `lzf0` and `lzf1`.
#[test]
fn a_damaged_message_in_the_shared_heap_leaves_out_the_datasets_sharing_it() {
    // The dataspace in the heap's root direct block, and that block's
    // checksum (Jenkins lookup3 over the block with the field zeroed, from
    // `tools/build_hdf5_fixed_array_count_fixture.py`).
    const DATASPACE: usize = 30350;
    const CHECKSUM: usize = 30104;
    let file = sohm_patched(&[
        (DATASPACE, &[2, 2, 1, 1], &[0]),
        (
            CHECKSUM,
            &SOHM[CHECKSUM..CHECKSUM + 4],
            &0x2f37_8c82u32.to_le_bytes(),
        ),
    ]);
    let meta = reader(&file).hdf5_metadata().expect("the file opens");
    let left_out: Vec<(&str, &LeftOutCause)> = meta
        .unsupported
        .iter()
        .map(|u| (u.name.as_str(), &u.cause))
        .collect();
    let damaged = &LeftOutCause::UnreadableMetadata;
    assert_eq!(
        left_out,
        [
            ("fill0", damaged),
            ("fill1", damaged),
            ("v1", damaged),
            ("v2", damaged)
        ]
    );
    for u in &meta.unsupported {
        assert!(
            u.reason.contains("dataspace message version 0"),
            "{}: {}",
            u.name,
            u.reason
        );
    }
    let names: Vec<&str> = meta.variables.iter().map(|v| v.name.as_str()).collect();
    assert_eq!(names, ["lzf0", "lzf1", "v0"]);
    assert_eq!(
        values_of(&file, &meta, "v0"),
        some([0.0, 1.0, 2.0, 3.0, 4.0, 5.0])
    );
}

/// A file whose superblock extension holds no shared message table, and
/// whose objects still name messages in the shared message heap, opens, and
/// each object that shares through the heap is left out as damaged, as
/// libhdf5 opens it and refuses each of them (#2331). Two ways to lose the
/// table: the extension's Shared Message Table message retyped as a NIL
/// message, and the superblock's extension address made undefined, each with
/// its checksum recomputed. h5py 3.16.0 (libhdf5 2.0.0) opens both, refuses
/// `fill0`, `fill1`, `lzf0`, `lzf1`, `v1` and `v2` with "addr undefined", and
/// opens `v0`.
#[test]
fn a_file_with_no_shared_message_table_leaves_out_the_datasets_sharing_through_the_heap() {
    let retyped = sohm_patched(&[
        (71, &[0x0f], &[0x00]),
        (
            93,
            &0x4724_f1abu32.to_le_bytes(),
            &0xffb8_1fc7u32.to_le_bytes(),
        ),
    ]);
    // The superblock's checksum is lookup3 over its first 44 bytes.
    let undefined = sohm_patched(&[
        (20, &0x30u64.to_le_bytes(), &u64::MAX.to_le_bytes()),
        (
            44,
            &0xa99a_2625u32.to_le_bytes(),
            &0x50e3_82d5u32.to_le_bytes(),
        ),
    ]);
    for (what, file) in [("retyped", retyped), ("undefined", undefined)] {
        let meta = reader(&file)
            .hdf5_metadata()
            .unwrap_or_else(|e| panic!("{what}: {e}"));
        let left_out: Vec<&str> = meta.unsupported.iter().map(|u| u.name.as_str()).collect();
        assert_eq!(
            left_out,
            ["fill0", "fill1", "lzf0", "lzf1", "v1", "v2"],
            "{what}"
        );
        for u in &meta.unsupported {
            assert_eq!(
                u.cause,
                LeftOutCause::UnreadableMetadata,
                "{what}: {}",
                u.name
            );
            assert!(
                u.reason.contains("the file has no shared message table"),
                "{what}: {}: {}",
                u.name,
                u.reason
            );
        }
        let names: Vec<&str> = meta.variables.iter().map(|v| v.name.as_str()).collect();
        assert_eq!(names, ["v0"], "{what}");
        assert_eq!(
            values_of(&file, &meta, "v0"),
            some([0.0, 1.0, 2.0, 3.0, 4.0, 5.0]),
            "{what}"
        );
    }
}

/// An attribute whose shared datatype cannot be read through is named as
/// not read, with why, and the file opens with everything else: a newer
/// record version is valid and not read, and version 0, which is not a
/// version, and a type the version does not define are a damaged record.
#[test]
fn an_attribute_shared_by_a_record_not_read_is_named() {
    let at = attribute_record();
    for (bytes, note) in [
        (
            vec![4u8],
            "attribute \"committed_attr\" not read: HDF5 shared message version 4 is above \
             the highest this build knows (3)",
        ),
        (
            vec![0u8],
            "attribute \"committed_attr\" not read: the file's record of a message the \
             attribute shares is damaged.",
        ),
        (
            vec![2u8, 1],
            "attribute \"committed_attr\" not read: the file's record of a message the \
             attribute shares is damaged.",
        ),
    ] {
        let file = patched(at, &bytes);
        let (meta, unread) = reader(&file).hdf5_metadata_with_unread().expect("resolves");
        let note_got = unread.global().expect("the attribute is named");
        assert!(note_got.starts_with(note), "{bytes:?}: {note_got}");
        assert!(meta.global_attributes.is_empty());
        assert_eq!(meta.unsupported.len(), 1, "only `pairs`");
        assert_eq!(attrs_of(&meta, "committed")["scale"], "2.5");
        assert_eq!(
            values_of(&file, &meta, "committed"),
            some([0.0, 1.0, 2.0, 3.0, 4.0, 5.0])
        );
    }
}

/// A fill value stored in the shared message heap is the one a chunk never
/// written reads as.
#[test]
fn a_shared_fill_value_fills_what_was_not_written() {
    let meta = metadata(SOHM);
    for name in ["fill0", "fill1"] {
        // As h5py reads it: the file has no `_FillValue` to mask it by.
        assert_eq!(
            values_of(SOHM, &meta, name),
            some([0.0, 1.0, 2.0, -9.0, -9.0, -9.0]),
            "{name}"
        );
    }
}

const SHARED_BUDGET: &[u8] = include_bytes!("fixtures/hdf5_shared_budget.h5");

/// The shared messages a listing's attributes read through are held to one
/// budget across the file, not one per object (#2290): `big_t`'s datatype
/// message is about 34 KB, and 800 attributes over eight datasets name it,
/// 100 each. Each dataset alone is well under the budget; together they
/// are 27 MB from a 70 KB file. The attributes past the budget are named as
/// not read, from the 494th on, and every dataset is still read.
#[test]
fn shared_messages_are_held_to_one_budget_across_the_listing() {
    let started = std::time::Instant::now();
    let (meta, unread) = reader(SHARED_BUDGET)
        .hdf5_metadata_with_unread()
        .expect("resolves");
    assert!(started.elapsed() < std::time::Duration::from_secs(5));
    let names: Vec<&str> = meta.variables.iter().map(|v| v.name.as_str()).collect();
    assert_eq!(names, ["d0", "d1", "d2", "d3", "d4", "d5", "d6", "d7"]);
    let past: Vec<&str> = unread.variables().map(|(name, _)| name).collect();
    assert_eq!(past, ["d4", "d5", "d6", "d7"]);
    for (_, note) in unread.variables() {
        assert!(
            note.contains("bytes of HDF5 shared messages one listing's attributes read"),
            "{note}"
        );
    }
    assert_eq!(values_of(SHARED_BUDGET, &meta, "d7"), some([0.0, 1.0, 2.0]));
}

/// `hdf5_shared_budget_declined.h5`: eight string datasets, which the
/// reader leaves out for their type, each with 100 attributes of the 30 KB
/// committed type `big_t`, and `z` with `units` and one attribute `big` of
/// it. See `tools/build_hdf5_declined_scale_fixtures.py`.
const SHARED_BUDGET_DECLINED: &[u8] = include_bytes!("fixtures/hdf5_shared_budget_declined.h5");

/// A dataset left out for its type has only the attributes that say whether
/// it is a dimension scale read (#2273), so the messages its other
/// attributes share are not read through, and do not spend the listing's
/// budget for shared messages on what nothing shows: `z`'s `big` is read.
#[test]
fn a_declined_datasets_other_attributes_spend_no_shared_budget() {
    let (meta, unread) = reader(SHARED_BUDGET_DECLINED)
        .hdf5_metadata_with_unread()
        .expect("resolves");
    let left_out: Vec<&str> = meta.unsupported.iter().map(|u| u.name.as_str()).collect();
    assert_eq!(left_out, ["a0", "a1", "a2", "a3", "a4", "a5", "a6", "a7"]);
    assert_eq!(unread.variable("z"), None);
    // `big`, of a compound type, is read and then not listed, as on master.
    let names: Vec<String> = attrs_of(&meta, "z").into_keys().collect();
    assert_eq!(names, ["units"]);
}

/// `hdf5_sohm_declined.h5`: 400 string datasets, which the reader leaves
/// out for their type, sharing one 56 KB attribute message `big` in the
/// SOHM heap, and `z` with `units` and `zbig`, shared too. See
/// `tools/build_hdf5_declined_scale_fixtures.py`.
const SOHM_DECLINED: &[u8] = include_bytes!("fixtures/hdf5_sohm_declined.h5");

/// A whole attribute message in the SOHM heap, on datasets left out, is
/// read once for the listing and charged apart from what a listed dataset
/// reads (#2273): `z`'s attributes are all read, and the listing reads about
/// the file once, where 400 reads of `big` would be 22 MB.
#[test]
fn a_shared_attribute_message_on_declined_datasets_is_read_once_apart() {
    let source = fieldglass_core::testing::Recording::new(SOHM_DECLINED);
    let (meta, unread) = NetcdfReader::from_source(&source)
        .and_then(|r| r.hdf5_metadata_with_unread())
        .expect("resolves");
    assert_eq!(meta.unsupported.len(), 400);
    assert_eq!(unread.variable("z"), None);
    let names: Vec<String> = attrs_of(&meta, "z").into_keys().collect();
    assert_eq!(names, ["units", "zbig"]);
    let read: u64 = source.reads().iter().map(|r| r.len).sum();
    assert!(read < 4 * SOHM_DECLINED.len() as u64, "read {read} bytes");
}

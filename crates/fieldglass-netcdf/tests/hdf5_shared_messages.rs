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
            matches!(left_out[0].1, LeftOutCause::UnsupportedDtype { dtype } if dtype == "compound"),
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

/// A dataset whose datatype is shared by a record this build does not read
/// (a version above 3, which a newer edition may define, or version 1, whose
/// layout the specification and libhdf5 disagree on) is left out as
/// unsupported, and the rest of the file is read.
#[test]
fn a_dataset_shared_by_a_record_not_read_is_left_out_alone() {
    for (version, why) in [
        (
            4u8,
            "HDF5 shared message version 4 is above the highest this build knows",
        ),
        (1, "HDF5 shared message version 1 is not read"),
    ] {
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
        assert!(left_out[0].1.contains(why), "{version}: {}", left_out[0].1);
        let names: Vec<&str> = meta.variables.iter().map(|v| v.name.as_str()).collect();
        assert_eq!(names, ["plain"]);
        assert_eq!(values_of(&file, &meta, "plain"), some([0.0, 1.0, 2.0, 3.0]));
        assert_eq!(meta.global_attributes.len(), 1);
        assert_eq!(unread.global(), None);
    }
}

/// A dataset whose shared datatype record is damaged fails as a damaged
/// datatype message does: a type version 2 does not define, and an
/// undefined address.
#[test]
fn a_dataset_shared_by_a_damaged_record_is_damage() {
    let at = dataset_record();
    for (bytes, why) in [
        (vec![2u8, 1], "version 2 type 1 is not defined"),
        ([vec![2u8, 2], vec![0xff; 8]].concat(), "undefined address"),
    ] {
        let err = reader(&patched(at, &bytes))
            .hdf5_metadata()
            .expect_err("damage");
        assert!(
            matches!(&err, fieldglass_core::FieldglassError::Parse(m) if m.contains(why)),
            "{err:?}"
        );
    }
}

/// An attribute whose shared datatype cannot be read through is named as
/// not read, with why, and the file opens with everything else: a newer
/// record version is valid and not read, version 0 is a damaged version,
/// and a type the version does not define is a damaged record.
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
            "attribute \"committed_attr\" not read: the file's record of the attribute's \
             version is damaged.",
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

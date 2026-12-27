//! An HDF5 B-tree node, fractal heap block or chunk-index block whose
//! checksum does not match its bytes is damage, refused before any of its
//! fields is used (#2518). A listing leaves out the object whose attribute
//! storage holds the block, as damaged, and a read of a dataset whose chunk
//! index holds it returns `decode`.
//!
//! Each fixture is written by h5py with `libver="latest"` and then has one
//! field of one block per damaged object changed, with the block's checksum
//! left stale, by `tools/build_hdf5_damaged_block_checksum_fixtures.py`
//! (provenance in the NetCDF fixtures' `NOTICE.md`). Each file also holds an
//! undamaged control. libhdf5 2.0.0, through h5py 3.16.0, refuses every
//! damaged object with "incorrect metadata checksum" and reads every control.
//! Before #2518 Fieldglass read the changed field: the attributes under a
//! changed name hash, `a05 = 7777`, and chunk 0's values where chunk 1's
//! belong.

use fieldglass::netcdf::NetcdfReader;
use fieldglass::{LeftOutCause, Session};

const BTREE: &[u8] =
    include_bytes!("../../fieldglass-netcdf/tests/fixtures/hdf5_damaged_btree_v2_nodes.h5");
const HEAP: &[u8] =
    include_bytes!("../../fieldglass-netcdf/tests/fixtures/hdf5_damaged_heap_blocks.h5");
const ARRAYS: &[u8] =
    include_bytes!("../../fieldglass-netcdf/tests/fixtures/hdf5_damaged_chunk_arrays.h5");

/// The reason's opening for an object whose dense attribute storage is
/// damaged.
const STORAGE: &str = "parse error: the dataset's attribute storage is damaged: ";

/// The left-out objects, by name, each as damaged metadata, with the
/// checksum failure their reasons start with.
fn left_out(file: &[u8]) -> Vec<(String, String)> {
    let session = Session::open(file.to_vec()).expect("the file opens");
    let mut out: Vec<(String, String)> = session
        .left_out()
        .into_iter()
        .map(|l| {
            assert_eq!(l.cause, LeftOutCause::UnreadableMetadata, "{}", l.name);
            let reason = l
                .reason
                .strip_prefix(STORAGE)
                .unwrap_or_else(|| panic!("{}: {}", l.name, l.reason));
            let failure = reason.split(" (stored").next().unwrap().to_string();
            (l.name, failure)
        })
        .collect();
    out.sort();
    out
}

/// Every attribute of the listed variable `name`, as `name = value`.
fn attributes(file: &[u8], name: &str) -> Vec<String> {
    let view = NetcdfReader::from_bytes(file.to_vec())
        .expect("opens")
        .view()
        .expect("a view");
    let var = view
        .vars
        .iter()
        .find(|v| v.name() == name)
        .unwrap_or_else(|| panic!("{name} is listed"));
    var.array
        .attributes
        .iter()
        .map(|a| format!("{} = {:?}", a.name, a.value.numbers()))
        .collect()
}

/// `a00 = [base]` and on, for `count` attributes named by `prefix`.
fn expected(prefix: &str, count: usize, base: usize) -> Vec<String> {
    (0..count)
        .map(|i| format!("{prefix}{i:02} = [{}.0]", base + i))
        .collect()
}

#[test]
fn a_btree_v2_node_that_fails_its_checksum_leaves_its_object_out() {
    assert_eq!(
        left_out(BTREE),
        [
            (
                "internal".into(),
                "version 2 B-tree internal node checksum mismatch".into()
            ),
            (
                "leaf".into(),
                "version 2 B-tree leaf node checksum mismatch".into()
            ),
        ]
    );
    assert_eq!(attributes(BTREE, "control"), expected("c", 21, 3000));
}

#[test]
fn a_fractal_heap_block_that_fails_its_checksum_leaves_its_object_out() {
    assert_eq!(
        left_out(HEAP),
        [
            (
                "direct".into(),
                "fractal heap direct block checksum mismatch".into()
            ),
            (
                "indirect".into(),
                "fractal heap indirect block checksum mismatch".into()
            ),
        ]
    );
    assert_eq!(attributes(HEAP, "control"), expected("c", 11, 3000));
}

/// `name`'s values, or the code the umbrella gives the error reading it and
/// that error's text. Through the reader, as the arrays are one-dimensional
/// or small, so not all of them are maps.
fn read(reader: &NetcdfReader, name: &str) -> Result<Vec<f64>, (String, String)> {
    let meta = reader.hdf5_metadata().expect("the metadata resolves");
    let v = meta
        .variables
        .iter()
        .find(|v| v.name == name)
        .unwrap_or_else(|| panic!("{name} is listed"));
    reader
        .decode_variable_raw(v.decode_index)
        .map(|values| values.into_iter().map(|v| v.expect("a value")).collect())
        .map_err(|e| {
            let text = e.to_string();
            (fieldglass::Error::from(e).code().to_string(), text)
        })
}

#[test]
fn a_chunk_index_block_that_fails_its_checksum_refuses_the_read() {
    let session = Session::open(ARRAYS.to_vec()).expect("the file opens");
    assert!(session.left_out().is_empty(), "{:?}", session.left_out());
    let reader = NetcdfReader::from_bytes(ARRAYS.to_vec()).expect("opens");
    for (name, block) in [
        ("fa_header", "Fixed Array header"),
        ("fa_data", "Fixed Array data block"),
        ("ea_header", "Extensible Array header"),
        ("ea_index", "Extensible Array index block"),
        ("ea_data", "Extensible Array data block"),
        ("ea_secondary", "Extensible Array secondary block"),
    ] {
        let (code, message) = read(&reader, name).expect_err(name);
        assert_eq!(code, "decode", "{name}: {message}");
        assert!(
            message.contains(&format!("{block} checksum mismatch")),
            "{name}: {message}"
        );
    }
    let values = |range: std::ops::Range<i32>| -> Vec<f64> { range.map(f64::from).collect() };
    assert_eq!(read(&reader, "fa_control"), Ok(values(600..608)));
    assert_eq!(read(&reader, "ea_control"), Ok(values(700..1100)));
}

/// A direct block of the shared message heap is checked when a message is
/// first read from it, so a damaged one refuses only the messages it holds
/// (#2546). `hdf5_damaged_shared_heap_block.h5` shares every attribute
/// through the heap, in four direct blocks; one value of `s05`'s `note` is
/// changed under its block's checksum, and that block also holds the notes
/// of `s03`, `s04` and `s06`. libhdf5 2.0.0, through h5py 3.16.0, loads a
/// direct block on demand and verifies it then (`H5HF__man_dblock_protect`),
/// so it refuses those four notes and reads the other eight. Before #2546
/// Fieldglass read and checked every block when it parsed the heap, so the
/// one damaged block refused all twelve notes.
#[test]
fn a_damaged_shared_heap_block_refuses_only_the_messages_in_it() {
    const SHARED: &[u8] =
        include_bytes!("../../fieldglass-netcdf/tests/fixtures/hdf5_damaged_shared_heap_block.h5");
    let damaged = ["s03", "s04", "s05", "s06"];
    let reader = NetcdfReader::from_bytes(SHARED.to_vec()).expect("opens");
    let (meta, unread) = reader
        .hdf5_metadata_with_unread()
        .expect("the metadata resolves");
    assert!(meta.unsupported.is_empty(), "{:?}", meta.unsupported);
    let not_read: Vec<&str> = unread.variables().map(|(name, _)| name).collect();
    assert_eq!(not_read, damaged);
    for (name, reason) in unread.variables() {
        assert!(reason.contains("is damaged"), "{name}: {reason}");
    }
    for i in 0..12 {
        let name = format!("s{i:02}");
        let got = attributes(SHARED, &name);
        if damaged.contains(&name.as_str()) {
            assert_eq!(got, Vec::<String>::new(), "{name}");
        } else {
            let note: Vec<f64> = (0..40).map(|k| f64::from(1000 * i + k)).collect();
            assert_eq!(got, [format!("note = {note:?}")], "{name}");
        }
    }
}

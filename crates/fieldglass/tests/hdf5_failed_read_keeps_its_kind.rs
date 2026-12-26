//! A read of an HDF5 file that the source fails is the source's error, not
//! damage to the file (#2482).
//!
//! Four reads check their range against the file first: a huge heap object,
//! a managed heap object in a direct block read in place, a filtered direct
//! block, and the runs of a contiguous dataset. Past that check only the
//! source failing can fail the read, and each of them used to report it as
//! the range running past the end of the file. Through a `Session` that was a
//! `decode` error for a contiguous read, and an object left out as damaged
//! for a heap read, where a host should have been told to read again.
//!
//! Each test fails every read of an open and a decode in turn, with each way
//! a source fails, and holds what comes back to one of two answers: the
//! source's error, or (a read whose bytes the walk did not need) the same
//! listing and values as a clean run. Never a different listing, and never an
//! error of another kind. The filtered direct block has no committed file;
//! `hdf5/heap.rs` checks it over a heap built in the test.

#![cfg(feature = "netcdf")]

use std::borrow::Cow;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use fieldglass::{Error, Selection, Session};
use fieldglass_core::FieldglassError;
use fieldglass_core::bytes::{ByteRange, ByteSource};

/// How the source fails the one read it fails.
#[derive(Clone, Copy, Debug)]
enum Failure {
    Io,
    Short,
    NotFetched,
    Canceled,
}

impl Failure {
    const ALL: [Self; 4] = [Self::Io, Self::Short, Self::NotFetched, Self::Canceled];

    /// Whether `err` is this failure as a `Session` reports it. An I/O error
    /// has no code of its own there: it is a `decode` error whose source is
    /// the reader's `Io`.
    fn is(self, err: &Error) -> bool {
        match self {
            Self::Io => {
                err.code() == "decode"
                    && std::error::Error::source(err)
                        .and_then(|s| s.downcast_ref::<FieldglassError>())
                        .is_some_and(|e| matches!(e, FieldglassError::Io(_)))
            }
            Self::Short => err.code() == "short_read",
            Self::NotFetched => err.code() == "not_fetched",
            Self::Canceled => err.code() == "canceled",
        }
    }
}

/// The file, failing read number `fail` (counted from 0) as `how`: a short
/// read is half the bytes asked for, as a cut-off transfer is.
struct FailsOne {
    bytes: Arc<Vec<u8>>,
    fail: Option<usize>,
    how: Failure,
    reads: Arc<AtomicUsize>,
}

impl ByteSource for FailsOne {
    fn size(&self) -> u64 {
        self.bytes.len() as u64
    }

    fn read(&self, range: ByteRange) -> Result<Cow<'_, [u8]>, FieldglassError> {
        let n = self.reads.fetch_add(1, Ordering::Relaxed);
        let got = self.bytes.as_slice().read(range)?;
        if Some(n) != self.fail {
            return Ok(got);
        }
        match self.how {
            Failure::Io => Err(std::io::Error::other("the transport failed").into()),
            Failure::Short => Ok(got[..got.len() / 2].to_vec().into()),
            Failure::NotFetched => Err(FieldglassError::not_fetched(vec!["object".into()])),
            Failure::Canceled => Err(FieldglassError::Canceled),
        }
    }
}

/// What a `Session` over `bytes` lists, and the cells of every 2-D
/// variable, with read `fail` failed as `how`; and how many reads it made.
fn open_and_decode(
    bytes: &Arc<Vec<u8>>,
    fail: Option<usize>,
    how: Failure,
) -> (usize, Result<String, Error>) {
    let reads = Arc::new(AtomicUsize::new(0));
    let source = FailsOne {
        bytes: Arc::clone(bytes),
        fail,
        how,
        reads: Arc::clone(&reads),
    };
    let outcome = Session::open_source(source).and_then(|session| {
        let mut seen = format!("{:?}\n{:?}\n", session.variables(), session.left_out());
        for v in session.variables().iter().filter(|v| v.dims.len() == 2) {
            let cells = session.decode_slice_cells(v.index, 0, 1, &Selection::new())?;
            seen.push_str(&format!("{}: {cells:?}\n", v.name));
        }
        Ok(seen)
    });
    (reads.load(Ordering::Relaxed), outcome)
}

/// Every read of opening `name` and decoding its 2-D variables, failed in
/// turn with each failure, is that failure or is not needed.
fn every_failed_read_is_the_sources(name: &str) {
    let path = format!("../fieldglass-netcdf/tests/fixtures/{name}");
    let bytes = Arc::new(std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}")));
    let (count, clean) = open_and_decode(&bytes, None, Failure::Io);
    let clean = clean.unwrap_or_else(|e| panic!("{name}: {e:?}"));
    let mut failed = 0;
    for how in Failure::ALL {
        for fail in 0..count {
            match open_and_decode(&bytes, Some(fail), how).1 {
                Ok(seen) => assert_eq!(seen, clean, "{name}: {how:?} read {fail} changed it"),
                Err(err) => {
                    assert!(
                        how.is(&err),
                        "{name}: {how:?} read {fail}: {}: {}",
                        err.code(),
                        err.message()
                    );
                    failed += 1;
                }
            }
        }
    }
    assert!(failed > 0, "{name}: no failed read failed the open");
}

/// Dense links, so managed objects of a heap whose direct blocks are read in
/// place, and two contiguous datasets.
#[test]
fn a_failed_read_of_a_managed_heap_object_or_contiguous_data_is_the_sources() {
    every_failed_read_is_the_sources("hdf5_v2_linkinfo.h5");
}

/// A link name stored as a huge object of the group's heap.
#[test]
fn a_failed_read_of_a_huge_link_name_is_the_sources() {
    every_failed_read_is_the_sources("hdf5_huge_link_name.h5");
}

/// Dense attributes, some stored as huge objects.
#[test]
fn a_failed_read_of_a_huge_attribute_is_the_sources() {
    every_failed_read_is_the_sources("netcdf4_huge_attributes.nc");
}

/// Four contiguous datasets.
#[test]
fn a_failed_read_of_contiguous_data_is_the_sources() {
    every_failed_read_is_the_sources("hdf5_phony_dims.h5");
}

/// Dense attributes, managed objects of their heap, on two datasets.
#[test]
fn a_failed_read_of_a_managed_attribute_is_the_sources() {
    every_failed_read_is_the_sources("hdf5_hard_linked_dense_attributes.h5");
}

/// A failed read of a nested group's dense links, or of a dataset's dense
/// attributes, fails the open: it never leaves the object out as damaged.
/// Before, the heap read's failure was a parse error, so the open went on
/// without the group, or the datasets, and the listing it kept said they
/// were damaged for as long as the file stayed open.
fn no_failed_read_leaves_an_object_out(name: &str, objects: &[&str]) {
    let path = format!("../fieldglass-netcdf/tests/fixtures/{name}");
    let bytes = Arc::new(std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}")));
    let (count, clean) = open_and_decode(&bytes, None, Failure::Io);
    let clean = clean.unwrap_or_else(|e| panic!("{name}: {e:?}"));
    assert!(!clean.contains("LeftOutArray"), "{name}: {clean}");
    // The heap reads among them: those whose failure, of any kind, leaves
    // no reader, and so nothing to remember the failure by.
    let mut failed_open = 0;
    for how in Failure::ALL {
        for fail in 0..count {
            match open_and_decode(&bytes, Some(fail), how).1 {
                Ok(seen) => {
                    for object in objects {
                        assert!(
                            !seen.contains(&format!("LeftOutArray {{ name: \"{object}\"")),
                            "{name}: {how:?} read {fail} left {object} out: {seen}"
                        );
                    }
                }
                Err(err) => {
                    assert!(
                        how.is(&err),
                        "{name}: {how:?} read {fail}: {}",
                        err.message()
                    );
                    failed_open += 1;
                }
            }
        }
    }
    assert!(failed_open > 0, "{name}");
}

/// The group `g`, whose links are dense and one of them a huge object.
#[test]
fn a_failed_read_of_a_nested_groups_dense_links_fails_the_open() {
    no_failed_read_leaves_an_object_out("hdf5_huge_link_name.h5", &["g"]);
}

/// The datasets `v` and `w`, whose attributes are dense.
#[test]
fn a_failed_read_of_a_datasets_dense_attributes_fails_the_open() {
    no_failed_read_leaves_an_object_out("hdf5_hard_linked_dense_attributes.h5", &["v", "w"]);
}

/// Variables left out for their type, whose dimension lists and dataspaces
/// are read for the lengths of the unlimited dimensions they are on (#2491).
/// A failed read of one fails the open; it never lists a dimension shorter.
#[test]
fn a_failed_read_of_a_left_out_variables_dimensions_is_the_sources() {
    every_failed_read_is_the_sources("netcdf4_unlimited_left_out_variable.nc");
}

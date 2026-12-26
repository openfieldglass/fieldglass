//! A NetCDF-4 file's findings are made once per `NetcdfArrays` (#2413
//! review): they walk every group's attributes again, which a host asking
//! on each redraw should not pay twice. A walk in which the source failed a
//! read is not the answer, and is not kept (#2477).

use std::borrow::Cow;
use std::sync::atomic::{AtomicU64, Ordering};

use fieldglass_core::Finding;
use fieldglass_core::array::ArraySource;
use fieldglass_core::bytes::SourceIdentity;
use fieldglass_netcdf::{ByteRange, ByteSource, FieldglassError, NetcdfArrays, NetcdfReader};

/// Every float32 in this file states bit offset 1 (NOTICE.md).
const FLOAT_OFFSET: &[u8] = include_bytes!("fixtures/hdf5_float_offset_attributes.h5");

/// Attributes in dense storage, whose fractal heap words a failed read of an
/// attribute as a damaged file.
const DENSE: &[u8] = include_bytes!("fixtures/netcdf4_string_attributes.nc");

/// The file, counting its reads, and failing the one numbered `fail_at`. With
/// no identity the probe's memo serves it nothing and every walk reads again.
struct Flaky {
    bytes: &'static [u8],
    identified: bool,
    /// How the read numbered `fail_at` fails: the error it returns, or
    /// `None` to serve half the bytes asked for, as a short read arrives.
    error: fn() -> Option<FieldglassError>,
    reads: AtomicU64,
    fail_at: AtomicU64,
}

impl Flaky {
    fn new(bytes: &'static [u8]) -> Self {
        Self {
            bytes,
            identified: false,
            error: io,
            reads: AtomicU64::new(0),
            fail_at: AtomicU64::new(u64::MAX),
        }
    }

    fn reads(&self) -> u64 {
        self.reads.load(Ordering::Relaxed)
    }

    /// Fail the read `nth` reads from now, the next being 0, and no other.
    fn fail(&self, nth: u64) {
        self.fail_at.store(self.reads() + nth, Ordering::Relaxed);
    }
}

impl ByteSource for Flaky {
    fn size(&self) -> u64 {
        self.bytes.len() as u64
    }

    fn identity(&self) -> Option<SourceIdentity> {
        self.identified
            .then(|| SourceIdentity::named("flaky", self.size()))
    }

    fn read(&self, range: ByteRange) -> Result<Cow<'_, [u8]>, FieldglassError> {
        let n = self.reads.fetch_add(1, Ordering::Relaxed);
        let mut len = range.len as usize;
        if n == self.fail_at.load(Ordering::Relaxed) {
            match (self.error)() {
                Some(e) => return Err(e),
                None => len /= 2,
            }
        }
        let start = range.start as usize;
        let end = start + len;
        self.bytes
            .get(start..end)
            .map(Cow::Borrowed)
            .ok_or_else(|| FieldglassError::Parse("read past the end".into()))
    }
}

fn io() -> Option<FieldglassError> {
    Some(FieldglassError::Io(std::io::Error::other(
        "the read failed",
    )))
}

fn short() -> Option<FieldglassError> {
    None
}

/// The error itself, from a source that reads through another by
/// `read_exact`.
fn short_error() -> Option<FieldglassError> {
    Some(FieldglassError::ShortRead {
        at: 0,
        got: 0,
        wanted: 1,
    })
}

fn not_fetched() -> Option<FieldglassError> {
    Some(FieldglassError::not_fetched(vec!["the object".to_string()]))
}

fn canceled() -> Option<FieldglassError> {
    Some(FieldglassError::Canceled)
}

fn open(
    source: &Flaky,
) -> NetcdfArrays<NetcdfReader<&Flaky>, fieldglass_netcdf::DatasetView, &Flaky> {
    let reader = NetcdfReader::from_source(source).expect("it opens");
    NetcdfArrays::open(reader).expect("it lists")
}

/// What an undisturbed source finds, and the reads the walk takes.
fn walk(mut source: Flaky) -> (Vec<Finding>, u64) {
    source.fail_at = AtomicU64::new(u64::MAX);
    let arrays = open(&source);
    let before = source.reads();
    let findings = arrays.findings();
    (findings, source.reads() - before)
}

#[test]
fn the_findings_are_made_once() {
    let source = Flaky::new(FLOAT_OFFSET);
    let arrays = open(&source);
    let first = arrays.findings();
    assert_eq!(first.len(), 5, "{first:#?}");
    let after_first = source.reads();
    let second = arrays.findings();
    assert_eq!(second, first);
    assert_eq!(source.reads(), after_first);
}

#[test]
fn a_failed_first_read_is_asked_again() {
    let source = Flaky::new(FLOAT_OFFSET);
    let arrays = open(&source);
    source.fail(0);
    let first = arrays.findings();
    assert!(first.is_empty(), "{first:#?}");
    assert_eq!(arrays.findings().len(), 5);
}

/// Whichever read of the walk fails, and however, the next call gives the
/// whole list, and the one after reads nothing.
#[test]
fn a_walk_any_read_failed_in_is_not_kept() {
    // A source that names itself is served the listing's memo, through
    // whatever the walk reads it by.
    let named = Flaky {
        identified: true,
        ..Flaky::new(FLOAT_OFFSET)
    };
    assert!(walk(named).1 < walk(Flaky::new(FLOAT_OFFSET)).1);
    for identified in [false, true] {
        for error in [io, short, short_error, not_fetched, canceled] {
            let source = || Flaky {
                identified,
                error,
                ..Flaky::new(FLOAT_OFFSET)
            };
            let (whole, reads) = walk(source());
            assert_eq!(whole.len(), 5, "{whole:#?}");
            assert!(reads > 0);
            let mut partial = 0;
            for nth in 0..reads {
                let source = source();
                let arrays = open(&source);
                source.fail(nth);
                let first = arrays.findings();
                partial += usize::from(!first.is_empty() && first.len() < whole.len());
                let again = arrays.findings();
                assert_eq!(again, whole, "read {nth}: {:?}", (error)());
                let kept = source.reads();
                assert_eq!(arrays.findings(), whole);
                assert_eq!(source.reads(), kept, "read {nth}: {:?}", (error)());
            }
            // Without the probe's memo, a later failure leaves some
            // findings, which the failed call still answers.
            assert!(identified || partial > 0);
        }
    }
}

/// Whichever read fails or comes back short, the walk is not kept. The
/// dense attributes' heap reports either as damage, so the error a walk ends
/// with does not say the source failed.
#[test]
fn a_walk_is_never_kept_past_a_failed_or_short_read() {
    for (name, bytes) in [("float offset", FLOAT_OFFSET), ("dense", DENSE)] {
        for error in [io, short, not_fetched, canceled] {
            let (_, reads) = walk(Flaky::new(bytes));
            for nth in 0..reads {
                let source = Flaky {
                    error,
                    ..Flaky::new(bytes)
                };
                let arrays = open(&source);
                source.fail(nth);
                arrays.findings();
                let failed = source.reads();
                arrays.findings();
                let again = source.reads();
                assert!(
                    again > failed,
                    "{name}, read {nth} of {reads}, {:?}: the walk was kept",
                    (error)()
                );
                arrays.findings();
                assert_eq!(source.reads(), again, "{name}, read {nth} of {reads}");
            }
        }
    }
}

/// A read the file asks for and no source can serve, as a range past its end
/// is, says the object is damaged: every walk skips it, so the walk is
/// complete and kept.
#[test]
fn a_walk_that_skips_a_damaged_object_is_kept() {
    let source = || Flaky {
        error: || Some(FieldglassError::Parse("read past the end".into())),
        ..Flaky::new(FLOAT_OFFSET)
    };
    let (_, reads) = walk(source());
    for nth in 0..reads {
        let source = source();
        let arrays = open(&source);
        source.fail(nth);
        let first = arrays.findings();
        let after = source.reads();
        assert_eq!(arrays.findings(), first, "read {nth}");
        assert_eq!(source.reads(), after, "read {nth}");
    }
}

/// Objects with float32 datatypes that state bit offset 1, and one named
/// datatype that takes no slot, in the order the reader lists them: `a`,
/// `a_type`, group `b`, `/b/e`, `c` and `d` (NOTICE.md).
const SLOTS: &[u8] = include_bytes!("fixtures/hdf5_float_offset_slots.h5");

/// Each object in [`SLOTS`]: its name as a finding gives it, as the listing
/// leaves it out, and its object-header address, which
/// `tools/build_hdf5_float_offset_slots_fixture.py` prints.
const SLOT_HEADERS: [(&str, &str, usize); 6] = [
    ("a", "a", 800),
    ("a_type", "a_type", 1408),
    ("b", "b", 1448),
    ("b/e", "/b/e", 2256),
    ("c", "c", 2864),
    ("d", "d", 3144),
];

/// The address of group `b`'s B-tree in [`SLOTS`], which
/// `tools/build_hdf5_float_offset_slots_fixture.py` prints.
const B_BTREE: usize = 1488;

/// [`SLOTS`] with `b`'s links damaged and its header intact: its B-tree's
/// signature no longer reads `TREE`, so the listing leaves `b` out as a
/// group whose links could not be read, and nothing in it is listed.
fn b_links_damaged() -> &'static [u8] {
    assert_eq!(&SLOTS[B_BTREE..B_BTREE + 4], b"TREE");
    let mut patched = SLOTS.to_vec();
    patched[B_BTREE] = b'X';
    patched.leak()
}

/// `bytes` with the version of the version-1 object header at `at` set to 9,
/// which no edition defines, so the object is left out as unreadable.
fn unreadable_at(bytes: &[u8], at: usize) -> &'static [u8] {
    assert_eq!(bytes[at], 1, "byte {at} is a version-1 header's version");
    let mut patched = bytes.to_vec();
    patched[at] = 9;
    patched.leak()
}

/// Each finding as the variable it is at and what it is about there.
fn keys(findings: &[Finding]) -> Vec<(Option<String>, Option<String>)> {
    findings
        .iter()
        .map(|f| {
            assert_eq!(f.rule().id(), "hdf5.datatype.float-bits", "{f:#?}");
            (
                f.location().variable.clone(),
                f.object().map(str::to_string),
            )
        })
        .collect()
}

/// The objects the listing of `bytes` leaves out.
fn left_out(bytes: &'static [u8]) -> Vec<String> {
    let source = Flaky::new(bytes);
    let reader = NetcdfReader::from_source(&source).expect("it opens");
    let metadata = reader.hdf5_metadata().expect("it lists");
    metadata
        .unsupported
        .iter()
        .map(|u| u.name.clone())
        .collect()
}

fn key(variable: Option<&str>, object: &str) -> (Option<String>, Option<String>) {
    (variable.map(str::to_string), Some(object.to_string()))
}

/// The findings of `bytes`, asked twice of one open, which must agree and
/// the second read nothing: the first walk is complete, so it is kept.
fn findings_kept(bytes: &'static [u8], identified: bool) -> Vec<Finding> {
    let source = Flaky {
        identified,
        ..Flaky::new(bytes)
    };
    let arrays = open(&source);
    let first = arrays.findings();
    let after = source.reads();
    assert_eq!(arrays.findings(), first);
    assert_eq!(source.reads(), after, "the walk is kept");
    first
}

/// The issue's case (#2488): group `g`, listed before `v`, is left out, and
/// `v` keeps its three findings. Its slot in the dataset list once moved `v`
/// onto an index past the list, and `v` lost them.
#[test]
fn an_unreadable_group_before_a_variable_leaves_its_findings_alone() {
    let patched = unreadable_at(FLOAT_OFFSET, 1616);
    assert_eq!(left_out(patched), ["g"]);
    for identified in [false, true] {
        assert_eq!(
            keys(&findings_kept(patched, identified)),
            [
                key(Some("v"), "datatype"),
                key(Some("v"), "attribute \"_FillValue\""),
                key(Some("v"), "attribute \"scale_factor\""),
                key(None, "/ attribute \"offset_global\""),
            ],
            "identified: {identified}"
        );
    }
}

/// An object left out keeps its slot wherever it is in the listing (first,
/// a named datatype, a group, in a group, between datasets or last) and
/// gives no finding, and a named datatype that reads takes none; every other
/// object keeps exactly its own.
#[test]
fn an_object_left_out_takes_only_its_own_findings() {
    // The owner of each finding, in the order they are listed: the
    // variables in the view's order, then the groups.
    let all = [
        ("b/e", key(Some("b/e"), "datatype")),
        ("a", key(Some("a"), "datatype")),
        ("c", key(Some("c"), "datatype")),
        ("c", key(Some("c"), "attribute \"scale_factor\"")),
        ("d", key(Some("d"), "datatype")),
        ("d", key(Some("d"), "attribute \"add_offset\"")),
        ("d", key(Some("d"), "attribute \"scale_factor\"")),
        ("b", key(None, "/b attribute \"in_b\"")),
    ];
    let expected = |left_out: Option<&str>| {
        all.iter()
            .filter(|(owner, _)| {
                left_out
                    .is_none_or(|gone| *owner != gone && !owner.starts_with(&format!("{gone}/")))
            })
            .map(|(_, k)| k.clone())
            .collect::<Vec<_>>()
    };
    for identified in [false, true] {
        assert_eq!(keys(&findings_kept(SLOTS, identified)), expected(None));
        for (name, listed, at) in SLOT_HEADERS {
            let patched = unreadable_at(SLOTS, at);
            assert_eq!(left_out(patched), [listed]);
            assert_eq!(
                keys(&findings_kept(patched, identified)),
                expected(Some(name)),
                "{name} left out, identified: {identified}"
            );
        }
        // `b`'s header reads and its links do not: `b` keeps its slot, as
        // `/b/e` is not listed, and `c` and `d` keep their own findings.
        let patched = b_links_damaged();
        assert_eq!(left_out(patched), ["b"]);
        assert_eq!(
            keys(&findings_kept(patched, identified)),
            expected(Some("b")),
            "b's links damaged, identified: {identified}"
        );
    }
}

/// A view built by hand may name the slot of an object the listing left
/// out. Here it is `b`, whose header reads and whose links do not: its
/// attribute is a group's, and is not given as a variable's finding.
#[test]
fn a_hand_built_view_naming_a_slot_left_out_gets_no_finding_there() {
    let patched = b_links_damaged();
    let reader = NetcdfReader::from_bytes(patched.to_vec()).expect("it opens");
    let mut view = reader.view().expect("it lists");
    // The slots are `a`, `b`, `c` and `d`: `b` is slot 1.
    let a = view
        .vars
        .iter()
        .find(|v| v.name() == "a")
        .expect("a is listed")
        .clone();
    assert_eq!(a.decode_index, 0);
    let mut array = a.array.clone();
    array.name = "x".to_string();
    view.vars.push(fieldglass_netcdf::VarView::new(1, array));
    let arrays = NetcdfArrays::new(&reader, &view);
    let findings = arrays.findings();
    assert!(
        keys(&findings)
            .iter()
            .all(|(v, _)| v.as_deref() != Some("x")),
        "{findings:#?}"
    );
}

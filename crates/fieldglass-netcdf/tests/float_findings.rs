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
        for error in [io, short] {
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

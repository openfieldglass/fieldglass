//! A NetCDF-4 file's findings are made once per `NetcdfArrays` (#2413
//! review): they walk every group's attributes again, which a host asking
//! on each redraw should not pay twice.

use std::borrow::Cow;
use std::sync::atomic::{AtomicU64, Ordering};

use fieldglass_core::array::ArraySource;
use fieldglass_netcdf::{ByteRange, ByteSource, FieldglassError, NetcdfArrays, NetcdfReader};

/// Every float32 in this file states bit offset 1 (NOTICE.md).
const FLOAT_OFFSET: &[u8] = include_bytes!("fixtures/hdf5_float_offset_attributes.h5");

/// The file, counting its reads, and giving no identity, so the probe's memo
/// serves it nothing and every walk reads again.
struct Counted {
    bytes: &'static [u8],
    reads: AtomicU64,
}

impl ByteSource for Counted {
    fn size(&self) -> u64 {
        self.bytes.len() as u64
    }

    fn read(&self, range: ByteRange) -> Result<Cow<'_, [u8]>, FieldglassError> {
        self.reads.fetch_add(1, Ordering::Relaxed);
        let start = range.start as usize;
        let end = start + range.len as usize;
        self.bytes
            .get(start..end)
            .map(Cow::Borrowed)
            .ok_or_else(|| FieldglassError::Parse("read past the end".into()))
    }
}

#[test]
fn the_findings_are_made_once() {
    let source = Counted {
        bytes: FLOAT_OFFSET,
        reads: AtomicU64::new(0),
    };
    let reader = NetcdfReader::from_source(&source).expect("it opens");
    let arrays = NetcdfArrays::open(reader).expect("it lists");
    let first = arrays.findings();
    assert_eq!(first.len(), 5, "{first:#?}");
    let after_first = source.reads.load(Ordering::Relaxed);
    let second = arrays.findings();
    assert_eq!(second, first);
    assert_eq!(source.reads.load(Ordering::Relaxed), after_first);
}

//! Paged Fixed Array and Extensible Array data blocks decode (#2531).
//!
//! libhdf5 stores a chunk index's data block as pages once it holds more
//! entries than one page, 1024 for a dataset: a Fixed Array's whole data
//! block, and an Extensible Array's data blocks that a secondary block names
//! (HDF5 file format specification 4.0, VII.C and VII.D). A page is written
//! only when one of its chunks is, and a bitmap says which were: the Fixed
//! Array's in its data block, the Extensible Array's in the secondary block.
//! Before #2531 Fieldglass listed such a dataset and refused every read of it
//! ("… is paged, which is not decoded yet").
//!
//! The fixtures come from `tools/build_hdf5_paged_chunk_array_fixtures.py`,
//! which writes them with h5py and checks h5py reads back the values these
//! tests expect; provenance in `tests/fixtures/NOTICE.md`. Every dataset is
//! int32, one value per chunk, fill value -1, and each leaves at least one
//! page unwritten. A chunk in such a page reads as -1, as h5py reads it.

mod hdf5_support;

use std::ops::Range;

use fieldglass_core::testing::Recording;
use fieldglass_core::{ByteRange, FieldglassError};
use fieldglass_netcdf::NetcdfReader;
use hdf5_support::dataset_index;

const FIXED: &[u8] = include_bytes!("fixtures/hdf5_paged_fixed_array.h5");
const EXTENSIBLE: &[u8] = include_bytes!("fixtures/hdf5_paged_extensible_array.h5");

/// Entries in one page of a dataset's chunk index.
const PAGE: usize = 1024;
/// The first element of Extensible Array super block 13, the first whose
/// data blocks are paged, and the elements in one of its data blocks.
const SBLK13: usize = 131_060;
const DBLK13: usize = 2048;

/// `n` values of -1, with `base + i` at every index `i` in `written`.
fn expected(n: usize, written: &[Range<usize>], base: i32) -> Vec<Option<f64>> {
    let mut out = vec![Some(-1.0); n];
    for r in written {
        for i in r.clone() {
            out[i] = Some(f64::from(base + i as i32));
        }
    }
    out
}

/// What `v` in the Fixed Array file holds: pages 0 and 2 of three written.
fn fixed_v() -> Vec<Option<f64>> {
    expected(30 * 70, &[0..PAGE, 2 * PAGE..2100], 0)
}

/// What the filtered `f` holds: page 1 of two written.
fn fixed_f() -> Vec<Option<f64>> {
    expected(11 * 100, std::slice::from_ref(&(PAGE..1100)), 10000)
}

/// What `e` in the Extensible Array file holds: the first 40 elements, and
/// five at the start of data block 0's page 1 and of data block 1's page 0
/// in super block 13.
fn extensible_e() -> Vec<Option<f64>> {
    expected(
        SBLK13 + 2 * DBLK13,
        &[
            0..40,
            SBLK13 + PAGE..SBLK13 + PAGE + 5,
            SBLK13 + DBLK13..SBLK13 + DBLK13 + 5,
        ],
        0,
    )
}

/// What the filtered `ef` holds: the first 40 elements, and five at the
/// start of data block 0's page 1 in super block 13.
fn extensible_ef() -> Vec<Option<f64>> {
    expected(
        SBLK13 + DBLK13,
        &[0..40, SBLK13 + PAGE..SBLK13 + PAGE + 5],
        10000,
    )
}

fn read(file: &[u8], name: &str) -> Result<Vec<Option<f64>>, FieldglassError> {
    let reader = NetcdfReader::from_bytes(file.to_vec()).expect("recognized NetCDF");
    reader.decode_variable_raw(dataset_index(&reader, name))
}

fn read_region(file: &[u8], name: &str, region: &[Range<u64>]) -> Vec<Option<f64>> {
    let reader = NetcdfReader::from_bytes(file.to_vec()).expect("recognized NetCDF");
    reader
        .decode_region_raw(dataset_index(&reader, name), region)
        .unwrap_or_else(|e| panic!("{name} {region:?}: {e}"))
}

#[test]
fn a_paged_fixed_array_reads_as_h5py_reads_it() {
    assert_eq!(read(FIXED, "v").expect("v reads"), fixed_v());
    assert_eq!(read(FIXED, "f").expect("f reads"), fixed_f());
}

#[test]
fn a_paged_extensible_array_reads_as_h5py_reads_it() {
    assert_eq!(read(EXTENSIBLE, "e").expect("e reads"), extensible_e());
    assert_eq!(read(EXTENSIBLE, "ef").expect("ef reads"), extensible_ef());
}

/// A region across page boundaries reads what the whole read holds there.
#[test]
fn a_region_across_pages_reads_as_the_whole_read() {
    // Rows 14 and 29 of `v` hold chunks 1024 and 2048, where pages 1 and 2
    // begin.
    let whole = fixed_v();
    for rows in [13..16u64, 28..30] {
        let got = read_region(FIXED, "v", &[rows.clone(), 0..70]);
        let want = whole[rows.start as usize * 70..rows.end as usize * 70].to_vec();
        assert_eq!(got, want, "v rows {rows:?}");
    }
    let whole = extensible_e();
    for span in [
        SBLK13 - 10..SBLK13 + 10,
        SBLK13 + PAGE - 3..SBLK13 + PAGE + 7,
        SBLK13 + DBLK13 - 3..SBLK13 + DBLK13 + 7,
    ] {
        let region = span.start as u64..span.end as u64;
        let got = read_region(EXTENSIBLE, "e", std::slice::from_ref(&region));
        assert_eq!(got, whole[span.clone()].to_vec(), "e {span:?}");
    }
}

/// Where a signature sits in `file`, every time it does.
fn signatures(file: &[u8], sig: &[u8; 4]) -> Vec<usize> {
    file.windows(4)
        .enumerate()
        .filter(|(_, w)| w == sig)
        .map(|(i, _)| i)
        .collect()
}

/// The little-endian `n`-byte field at `at`, read as a `u64` so an 8-byte
/// field fits on a 32-bit target.
fn le64(file: &[u8], at: usize, n: usize) -> u64 {
    let mut v = 0u64;
    for (i, b) in file[at..at + n].iter().enumerate() {
        v |= u64::from(*b) << (8 * i);
    }
    v
}

/// [`le64`] of a count or an address in the fixture, as a `usize`.
fn le(file: &[u8], at: usize, n: usize) -> usize {
    usize::try_from(le64(file, at, n)).expect("a field of the fixture fits a usize")
}

/// A paged Fixed Array data block: its address, entry size, and where its
/// pages start.
struct FixedBlock {
    addr: usize,
    entry_size: usize,
    first_page: usize,
}

impl FixedBlock {
    /// The data block of the Fixed Array whose header is the `nth` `FAHD`
    /// in the file: 8-byte addresses and lengths, so the header's entry
    /// size is byte 6, its entry count bytes 8 to 16 and its data block's
    /// address bytes 16 to 24.
    fn nth(file: &[u8], nth: usize) -> Self {
        let fahd = signatures(file, b"FAHD")[nth];
        let entry_size = usize::from(file[fahd + 6]);
        let entries = le(file, fahd + 8, 8);
        let addr = le(file, fahd + 16, 8);
        let npages = entries.div_ceil(PAGE);
        // Signature, version, client id, header address, the bitmap and
        // the prefix's checksum.
        let first_page = addr + 6 + 8 + npages.div_ceil(8) + 4;
        Self {
            addr,
            entry_size,
            first_page,
        }
    }

    /// The bytes of page `p`, a full one, without its checksum.
    fn page(&self, p: usize) -> Range<usize> {
        let start = self.first_page + p * (PAGE * self.entry_size + 4);
        start..start + PAGE * self.entry_size
    }

    /// The bitmap's first byte.
    fn bitmap(&self) -> usize {
        self.addr + 6 + 8
    }
}

/// A paged Extensible Array secondary block and its data blocks.
struct SecondaryBlock {
    addr: usize,
    element_size: usize,
    /// The data-block addresses, undefined (all ones) where a block is
    /// not allocated.
    dblocks: Vec<u64>,
}

impl SecondaryBlock {
    /// The `nth` `EASB` in the file, of super block 13: 64 data blocks of
    /// two pages, so a one-byte bitmap per data block. The element size is
    /// byte 6 of the `nth` `EAHD`.
    fn nth(file: &[u8], nth: usize) -> Self {
        let element_size = usize::from(file[signatures(file, b"EAHD")[nth] + 6]);
        let addr = signatures(file, b"EASB")[nth];
        // Signature, version, client id, header address, a 4-byte block
        // offset, then 64 bitmap bytes before the addresses.
        let at = addr + 6 + 8 + 4 + 64;
        let dblocks = (0..64).map(|k| le64(file, at + 8 * k, 8)).collect();
        Self {
            addr,
            element_size,
            dblocks,
        }
    }

    /// The bytes of page `p` of data block `k`, without its checksum.
    fn page(&self, k: usize, p: usize) -> Range<usize> {
        let start = self.dblock(k) + 6 + 8 + 4 + 4 + p * (PAGE * self.element_size + 4);
        start..start + PAGE * self.element_size
    }

    /// The bitmap's first byte.
    fn bitmap(&self) -> usize {
        self.addr + 6 + 8 + 4
    }

    /// The address of data block `k`, which the fixture allocates.
    fn dblock(&self, k: usize) -> usize {
        usize::try_from(self.dblocks[k]).expect("an allocated data block")
    }
}

/// How many of `bytes` the reads the recording saw fetched, counting a byte
/// once for each read that covers it.
fn fetched(source: &Recording<&[u8]>, bytes: &Range<usize>) -> u64 {
    source
        .reads()
        .iter()
        .map(|r: &ByteRange| {
            let start = r.start.max(bytes.start as u64);
            let end = r.start.saturating_add(r.len).min(bytes.end as u64);
            end.saturating_sub(start)
        })
        .sum()
}

/// Whether `bytes` were fetched whole, as reading a page's entries does.
fn touched(source: &Recording<&[u8]>, bytes: &Range<usize>) -> bool {
    fetched(source, bytes) >= bytes.len() as u64
}

/// The most of a page never written a read may fetch: the 64-byte first
/// window of the cursor that reads the block's prefix
/// (`fieldglass_core::bytes::FIRST_WINDOW_BYTES`), which can run into the
/// first page.
const READ_AHEAD: u64 = 64;

/// A page whose init bit is clear is not read, past the cursor's read-ahead,
/// and every written one is read whole.
#[test]
fn a_page_never_written_is_not_read() {
    let v = FixedBlock::nth(FIXED, 0);
    let source = Recording::new(FIXED);
    {
        let reader = NetcdfReader::from_source(&source).expect("recognized NetCDF");
        let values = reader
            .decode_variable_raw(dataset_index(&reader, "v"))
            .expect("v reads");
        assert_eq!(values, fixed_v());
    }
    assert!(touched(&source, &v.page(0)), "page 0 is read");
    assert_eq!(fetched(&source, &v.page(1)), 0, "page 1 is not");
    let last = v.page(2).start..v.page(2).start + 52 * v.entry_size;
    assert!(touched(&source, &last), "page 2 is read");

    let e = SecondaryBlock::nth(EXTENSIBLE, 0);
    let source = Recording::new(EXTENSIBLE);
    {
        let reader = NetcdfReader::from_source(&source).expect("recognized NetCDF");
        let values = reader
            .decode_variable_raw(dataset_index(&reader, "e"))
            .expect("e reads");
        assert_eq!(values, extensible_e());
    }
    assert!(
        fetched(&source, &e.page(0, 0)) <= READ_AHEAD,
        "block 0 page 0 is not read"
    );
    assert!(touched(&source, &e.page(0, 1)), "block 0 page 1 is");
    assert!(touched(&source, &e.page(1, 0)), "block 1 page 0 is");
    assert_eq!(fetched(&source, &e.page(1, 1)), 0, "block 1 page 1 is not");
}

/// `file` with byte `at` changed.
fn flipped(file: &[u8], at: usize, mask: u8) -> Vec<u8> {
    let mut out = file.to_vec();
    out[at] ^= mask;
    out
}

/// `name` in `file` is refused as the block `block`'s checksum mismatch.
fn refused(file: &[u8], name: &str, block: &str) {
    let err = read(file, name).expect_err(name);
    assert!(
        matches!(err, FieldglassError::Parse(_))
            && err
                .to_string()
                .contains(&format!("{block} checksum mismatch")),
        "{name}: {err}"
    );
}

/// Every written page's checksum is checked, and so is the prefix that
/// holds the page bitmap. A byte changed in a page never written changes
/// nothing, as that page is not read (#2518).
#[test]
fn every_page_read_is_checked_against_its_checksum() {
    let page = "Fixed Array data block page";
    for (nth, name, written, unwritten, want) in [
        (0, "v", vec![0, 2], 1, fixed_v()),
        (1, "f", vec![1], 0, fixed_f()),
    ] {
        let block = FixedBlock::nth(FIXED, nth);
        for p in written {
            refused(&flipped(FIXED, block.page(p).start + 1, 0x01), name, page);
        }
        let damaged = flipped(FIXED, block.page(unwritten).start + 1, 0x01);
        assert_eq!(read(&damaged, name).expect(name), want, "{name}");
        // The page that was not written marked as written: the prefix's
        // checksum no longer matches.
        let marked = flipped(FIXED, block.bitmap(), 0x80 >> unwritten);
        refused(&marked, name, "Fixed Array data block");
    }

    let page = "Extensible Array data block page";
    let e = SecondaryBlock::nth(EXTENSIBLE, 0);
    refused(&flipped(EXTENSIBLE, e.page(0, 1).start, 0x01), "e", page);
    refused(&flipped(EXTENSIBLE, e.page(1, 0).start, 0x01), "e", page);
    for (k, p) in [(0, 0), (1, 1)] {
        let damaged = flipped(EXTENSIBLE, e.page(k, p).start, 0x01);
        assert_eq!(read(&damaged, "e").expect("e"), extensible_e(), "{k} {p}");
    }
    refused(
        &flipped(EXTENSIBLE, e.bitmap(), 0x80),
        "e",
        "Extensible Array secondary block",
    );
    // The paged data block's prefix holds no elements, and its checksum
    // covers its block offset.
    refused(
        &flipped(EXTENSIBLE, e.dblock(0) + 6 + 8, 0x01),
        "e",
        "Extensible Array data block",
    );
    let ef = SecondaryBlock::nth(EXTENSIBLE, 1);
    refused(&flipped(EXTENSIBLE, ef.page(0, 1).start, 0x01), "ef", page);
    let damaged = flipped(EXTENSIBLE, ef.page(0, 0).start, 0x01);
    assert_eq!(read(&damaged, "ef").expect("ef"), extensible_ef());
}

//! An HDF5 structure whose checksum was verified is read from the bytes the
//! checksum covered, not from a later request for the same bytes (#2494), and
//! a field the reader checked is used as it was checked (#2540).
//!
//! A source whose bytes can change between requests, such as a remote object
//! rewritten while it is read, would otherwise open a gap between the check
//! and the use. Each test here serves a file whose bytes change after the
//! first request that holds a checksummed structure whole, and holds what a
//! `Session` makes of it to a clean open of the same file: the structure as
//! first read, or an error saying it changed. Never the second version's
//! addresses or lengths under the first version's checksum.
//!
//! The structures are the version-2 and -3 superblock, whose root and
//! extension addresses the traversal follows; a version-2 object header's
//! prefix, whose flags and chunk-0 size frame the chunk read after it; and a
//! filtered fractal heap header, whose filter length sizes a second read of
//! the header. A version-0 or -1 superblock has no checksum, but the probe
//! checks its group B-tree K values are not zero, and the walkers use them,
//! and the root group's address the walk starts from is read with them.

#![cfg(feature = "netcdf")]

use std::borrow::Cow;
use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use fieldglass::{Selection, Session};
use fieldglass_core::FieldglassError;
use fieldglass_core::bytes::{ByteRange, ByteSource};

/// HDF5's format signature.
const SIGNATURE: &[u8; 8] = b"\x89HDF\r\n\x1a\n";

/// `file`, serving `rewritten` in place of the bytes at `at` once `after`
/// reads have held all of `trigger`: those reads, and every read before
/// them, get the file as it was.
struct Rewritten {
    bytes: Arc<Vec<u8>>,
    trigger: Range<usize>,
    after: usize,
    at: usize,
    rewritten: Vec<u8>,
    whole_reads: AtomicUsize,
}

impl Rewritten {
    fn new(
        bytes: &Arc<Vec<u8>>,
        trigger: Range<usize>,
        after: usize,
        at: usize,
        rewritten: Vec<u8>,
    ) -> Self {
        Self {
            bytes: Arc::clone(bytes),
            trigger,
            after,
            at,
            rewritten,
            whole_reads: AtomicUsize::new(0),
        }
    }

    /// How many reads have held all of the trigger range.
    fn whole_reads(&self) -> usize {
        self.whole_reads.load(Ordering::Relaxed)
    }
}

impl ByteSource for Rewritten {
    fn size(&self) -> u64 {
        self.bytes.len() as u64
    }

    fn read(&self, range: ByteRange) -> Result<Cow<'_, [u8]>, FieldglassError> {
        let got = self.bytes.as_slice().read(range)?;
        let start = usize::try_from(range.start).unwrap();
        let end = start + got.len();
        let (at, until) = (self.at, self.at + self.rewritten.len());
        let served = if self.whole_reads() >= self.after && start < until && at < end {
            let mut out = got.into_owned();
            let (from, to) = (at.max(start), until.min(end));
            out[from - start..to - start].copy_from_slice(&self.rewritten[from - at..to - at]);
            Cow::Owned(out)
        } else {
            got
        };
        if start <= self.trigger.start && self.trigger.end <= end {
            self.whole_reads.fetch_add(1, Ordering::Relaxed);
        }
        Ok(served)
    }
}

/// What a `Session` lists of the file, drawable or not, and the first plane
/// of every 2-D variable, as text to compare.
fn seen(session: Result<Session, fieldglass::Error>) -> String {
    let session = match session {
        Ok(session) => session,
        Err(err) => return format!("open failed: {}: {}", err.code(), err.message()),
    };
    let mut seen = format!(
        "{:?}\n{:?}\n{:?}\n",
        session.variables(),
        session.undrawable(),
        session.left_out()
    );
    for v in session.variables().iter().filter(|v| v.dims.len() == 2) {
        match session.decode_slice_cells(v.index, 0, 1, &Selection::new()) {
            Ok(cells) => seen.push_str(&format!("{}: {cells:?}\n", v.name)),
            Err(err) => seen.push_str(&format!("{}: {}: {}\n", v.name, err.code(), err.message())),
        }
    }
    seen
}

fn fixture(name: &str) -> Arc<Vec<u8>> {
    let path = format!("../fieldglass-netcdf/tests/fixtures/{name}");
    Arc::new(std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}")))
}

/// Jenkins lookup3 `hashlittle` with an initial value of 0, HDF5's metadata
/// checksum (`H5_checksum_lookup3`), so a rewritten structure carries a
/// checksum of its own and is a consistent file in itself.
fn lookup3(data: &[u8]) -> u32 {
    fn mix(a: &mut u32, b: &mut u32, c: &mut u32) {
        *a = a.wrapping_sub(*c);
        *a ^= c.rotate_left(4);
        *c = c.wrapping_add(*b);
        *b = b.wrapping_sub(*a);
        *b ^= a.rotate_left(6);
        *a = a.wrapping_add(*c);
        *c = c.wrapping_sub(*b);
        *c ^= b.rotate_left(8);
        *b = b.wrapping_add(*a);
        *a = a.wrapping_sub(*c);
        *a ^= c.rotate_left(16);
        *c = c.wrapping_add(*b);
        *b = b.wrapping_sub(*a);
        *b ^= a.rotate_left(19);
        *a = a.wrapping_add(*c);
        *c = c.wrapping_sub(*b);
        *c ^= b.rotate_left(4);
        *b = b.wrapping_add(*a);
    }
    fn last(a: &mut u32, b: &mut u32, c: &mut u32) {
        *c ^= *b;
        *c = c.wrapping_sub(b.rotate_left(14));
        *a ^= *c;
        *a = a.wrapping_sub(c.rotate_left(11));
        *b ^= *a;
        *b = b.wrapping_sub(a.rotate_left(25));
        *c ^= *b;
        *c = c.wrapping_sub(b.rotate_left(16));
        *a ^= *c;
        *a = a.wrapping_sub(c.rotate_left(4));
        *b ^= *a;
        *b = b.wrapping_sub(a.rotate_left(14));
        *c ^= *b;
        *c = c.wrapping_sub(b.rotate_left(24));
    }
    let word = |s: &[u8]| {
        let mut w = [0u8; 4];
        w[..s.len()].copy_from_slice(s);
        u32::from_le_bytes(w)
    };
    let init = 0xdead_beef_u32.wrapping_add(data.len() as u32);
    let (mut a, mut b, mut c) = (init, init, init);
    let mut rest = data;
    while rest.len() > 12 {
        a = a.wrapping_add(word(&rest[0..4]));
        b = b.wrapping_add(word(&rest[4..8]));
        c = c.wrapping_add(word(&rest[8..12]));
        mix(&mut a, &mut b, &mut c);
        rest = &rest[12..];
    }
    if rest.is_empty() {
        return c;
    }
    let mut tail = [0u8; 12];
    tail[..rest.len()].copy_from_slice(rest);
    a = a.wrapping_add(word(&tail[0..4]));
    b = b.wrapping_add(word(&tail[4..8]));
    c = c.wrapping_add(word(&tail[8..12]));
    last(&mut a, &mut b, &mut c);
    c
}

/// Where the file's superblock is and its 48 bytes, whose stored checksum
/// [`lookup3`] is checked against, so a superblock rewritten with it is one
/// that verifies.
fn superblock_of(bytes: &[u8]) -> (usize, Vec<u8>) {
    let base = (0..bytes.len())
        .step_by(512)
        .find(|&at| bytes[at..].starts_with(SIGNATURE))
        .expect("an HDF5 signature");
    let block = bytes[base..base + 48].to_vec();
    assert!(matches!(block[8], 2 | 3), "a version-2 or -3 superblock");
    assert_eq!(block[9], 8, "8-byte offsets");
    assert_eq!(
        lookup3(&block[..44]).to_le_bytes(),
        block[44..48],
        "the test's lookup3 is HDF5's"
    );
    (base, block)
}

/// The superblock in `block`, with its extension address at `extension` and
/// its root group's at `root`, and a fresh checksum.
fn with_addresses(block: &[u8], extension: u64, root: u64) -> Vec<u8> {
    let mut block = block.to_vec();
    block[20..28].copy_from_slice(&extension.to_le_bytes());
    block[36..44].copy_from_slice(&root.to_le_bytes());
    let sum = lookup3(&block[..44]);
    block[44..48].copy_from_slice(&sum.to_le_bytes());
    block
}

/// The address of the `n`th `OHDR` signature in the file, relative to its
/// superblock.
fn nth_header(bytes: &[u8], base: usize, n: usize) -> u64 {
    let at = bytes[base..]
        .windows(4)
        .enumerate()
        .filter(|(_, w)| *w == b"OHDR")
        .map(|(i, _)| i)
        .nth(n)
        .expect("enough object headers");
    at as u64
}

/// Open `name` with its superblock rewritten to `rewritten` after each read
/// that holds the whole superblock in turn.
///
/// A rewrite before the probe's read is a file that changed before it was
/// opened, and reads as the rewritten file does. A rewrite after it must not
/// be seen at all: the root and extension the open follows are the ones the
/// probe's checksum covered. The last read that holds the superblock is the
/// probe's, so a rewrite after it reads as the clean file.
fn superblock_rewritten(name: &str, rewrite: impl Fn(&[u8], usize, &[u8]) -> Vec<u8>) {
    let bytes = fixture(name);
    let (base, block) = superblock_of(&bytes);
    let rewritten = rewrite(&bytes, base, &block);
    assert_ne!(
        rewritten, block,
        "{name}: the rewrite changes the superblock"
    );
    held_to_the_first_read(name, &bytes, base..base + 48, base, rewritten);
}

/// Open `name`, whose `bytes` hold `rewritten` at `at` after each read that
/// holds all of `trigger` in turn, and hold each open to the file as the
/// last such read saw it.
///
/// A rewrite before that read is a file that changed before it was opened,
/// and reads as the rewritten file does. A rewrite after it must not be seen
/// at all, so it reads as the clean file.
fn held_to_the_first_read(
    name: &str,
    bytes: &Arc<Vec<u8>>,
    trigger: Range<usize>,
    at: usize,
    rewritten: Vec<u8>,
) {
    let clean = seen(Session::open(bytes.to_vec()));
    assert!(!clean.starts_with("open failed"), "{name}: {clean}");
    let mut changed = bytes.to_vec();
    changed[at..at + rewritten.len()].copy_from_slice(&rewritten);
    let changed = seen(Session::open(changed));
    assert_ne!(
        changed, clean,
        "{name}: the rewrite reads as the clean file"
    );

    let counted = Rewritten::new(bytes, trigger.clone(), usize::MAX, at, Vec::new());
    let counted = Arc::new(counted);
    let _ = seen(Session::open_source(Arc::clone(&counted)));
    let whole = counted.whole_reads();
    assert!(whole > 0, "{name}: no read held {trigger:?}");
    for after in 0..whole {
        let source = Rewritten::new(bytes, trigger.clone(), after, at, rewritten.clone());
        assert_eq!(
            seen(Session::open_source(source)),
            changed,
            "{name}: rewritten before read {after} of {whole} that hold {trigger:?}"
        );
    }
    let source = Rewritten::new(bytes, trigger.clone(), whole, at, rewritten);
    assert_eq!(
        seen(Session::open_source(source)),
        clean,
        "{name}: the open used {trigger:?} as a later read served it"
    );
}

/// A version-1 superblock with the group B-tree K at `k_at` zeroed after
/// each read that holds the superblock's K values (bytes 16 to 26).
///
/// Stored in the file, a zero group K is damage the probe refuses: "HDF5
/// superblock at byte 0 is damaged". Served only to a later read, it must
/// not reach the walkers, which would then refuse every node of the group
/// B-tree or symbol table it bounds as holding more than 2K = 0 entries.
fn group_k_rewritten(k_at: usize) {
    let name = "hdf5_btree_k_sb1.h5";
    let bytes = fixture(name);
    assert!(bytes.starts_with(SIGNATURE), "{name}: no userblock");
    assert_eq!(bytes[8], 1, "{name}: a version-1 superblock");
    let mut fields = bytes[16..26].to_vec();
    assert_ne!(fields[k_at - 16..k_at - 14], [0, 0], "{name}: K is not 0");
    fields[k_at - 16..k_at - 14].fill(0);
    let mut damaged = bytes.to_vec();
    damaged[16..26].copy_from_slice(&fields);
    let Err(err) = Session::open(damaged) else {
        panic!("{name}: a zero group K is refused");
    };
    assert!(
        err.message()
            .contains("HDF5 superblock at byte 0 is damaged"),
        "{name}: {}",
        err.message()
    );
    held_to_the_first_read(name, &bytes, 16..26, 16, fields);
}

/// Group Leaf Node K, which bounds a symbol-table node.
#[test]
fn a_group_leaf_k_is_the_one_the_probe_checked() {
    group_k_rewritten(16);
}

/// Group Internal Node K, which bounds a group B-tree node.
#[test]
fn a_group_internal_k_is_the_one_the_probe_checked() {
    group_k_rewritten(18);
}

/// A version-0 or -1 superblock at 8-byte sizes with its root group's
/// object header address made undefined after each read that holds the
/// superblock from its signature through that address (#2552).
///
/// Stored in the file, an undefined root is "HDF5 superblock has no
/// root-group address". Served only to a later read, it must not be seen:
/// the root the walk starts from is the one in the probe's read, with the K
/// values it checked. Before, no read held both: the probe read 48 bytes and
/// the root was read on its own.
fn root_rewritten(name: &str, version: u8) {
    let bytes = fixture(name);
    assert!(bytes.starts_with(SIGNATURE), "{name}: no userblock");
    assert_eq!(bytes[8], version, "{name}: superblock version");
    assert_eq!((bytes[13], bytes[14]), (8, 8), "{name}: 8-byte sizes");
    // 24 fixed bytes (28 in version 1), four addresses and the root entry's
    // link-name offset.
    let at = if version == 1 { 28 } else { 24 } + 4 * 8 + 8;
    let Err(err) = Session::open({
        let mut damaged = bytes.to_vec();
        damaged[at..at + 8].fill(0xFF);
        damaged
    }) else {
        panic!("{name}: an undefined root is refused");
    };
    assert!(
        err.message().contains("has no root-group address"),
        "{name}: {}",
        err.message()
    );
    held_to_the_first_read(name, &bytes, 0..at + 8, at, vec![0xFF; 8]);
}

/// A version-0 superblock, whose root address is at bytes 64 to 72.
#[test]
fn a_version_0_root_is_the_one_the_probe_read() {
    root_rewritten("hdf5_no_userblock_earliest.h5", 0);
}

/// A version-1 superblock, whose root address is at bytes 68 to 76.
#[test]
fn a_version_1_root_is_the_one_the_probe_read() {
    root_rewritten("hdf5_btree_k_sb1.h5", 1);
}

/// A version-2 superblock with an extension that holds the file's shared
/// message table. Rewritten, the root is the extension's own header, which
/// is no group, dataset or named datatype, so the file fails to open
/// (#2526), and the extension is gone.
#[test]
fn the_root_and_extension_are_the_ones_the_checksum_covered() {
    superblock_rewritten("hdf5_sohm.h5", |_, _, block| {
        let extension = u64::from_le_bytes(block[20..28].try_into().unwrap());
        with_addresses(block, u64::MAX, extension)
    });
}

/// The same file with only the extension rewritten away: without its shared
/// message table, the datasets that share their messages through it are
/// left out.
#[test]
fn the_extension_is_the_one_the_checksum_covered() {
    superblock_rewritten("hdf5_sohm.h5", |_, _, block| {
        let root = u64::from_le_bytes(block[36..44].try_into().unwrap());
        with_addresses(block, u64::MAX, root)
    });
}

/// A version-3 superblock after a 512-byte userblock. Rewritten, its root is
/// a dataset's header.
#[test]
fn the_root_after_a_userblock_is_the_one_the_checksum_covered() {
    superblock_rewritten("hdf5_userblock_latest.h5", |bytes, base, block| {
        let root = u64::from_le_bytes(block[36..44].try_into().unwrap());
        let other = (1..)
            .map(|n| nth_header(bytes, base, n))
            .find(|&at| at != root)
            .unwrap();
        with_addresses(block, u64::MAX, other)
    });
}

/// Every array `outcome` lists, drawable or not, is listed as `clean` lists
/// it, and `missing` is not listed: it is left out, for a reason `why`
/// accepts.
fn left_out_and_nothing_else_changed(
    name: &str,
    clean: &Session,
    outcome: &Session,
    missing: &[&str],
    why: impl Fn(&str) -> bool,
) {
    let arrays = |s: &Session| {
        let mut all: Vec<(String, String)> = s
            .variables()
            .into_iter()
            .map(|v| (v.name.clone(), format!("{v:?}")))
            .collect();
        all.extend(
            s.undrawable()
                .into_iter()
                .map(|a| (a.name.clone(), format!("{a:?}"))),
        );
        all
    };
    let clean_arrays = arrays(clean);
    for (array, debug) in arrays(outcome) {
        assert!(
            !missing
                .iter()
                .any(|m| array == *m || array.starts_with(&format!("{m}/"))),
            "{name}: {array} is listed from bytes its checksum did not cover: {debug}"
        );
        assert!(
            clean_arrays.iter().any(|(_, c)| *c == debug),
            "{name}: {array} is listed differently from a clean open: {debug}"
        );
    }
    let left_out = outcome.left_out();
    for m in missing {
        let entry = left_out
            .iter()
            .find(|l| l.name == *m || l.name.starts_with(&format!("{m}/")))
            .unwrap_or_else(|| panic!("{name}: {m} is neither listed nor left out: {left_out:?}"));
        assert!(why(&entry.reason), "{name}: {m}: {}", entry.reason);
    }
}

/// A version-2 object header's prefix is read on its own, 64 bytes, and
/// says how long chunk 0 is; chunk 0 is then read whole and its checksum
/// verified. Here chunk 0 changes between the two reads: the second version
/// states another chunk-0 size, and a units attribute of `J` where the first
/// says `K`, under a checksum at the first version's length. The flags and
/// size the first read gave must not frame the second's messages.
#[test]
fn an_object_header_prefix_is_the_one_its_checksum_covered() {
    let name = "hdf5_no_userblock_latest.h5";
    let bytes = fixture(name);
    let start = bytes
        .windows(5)
        .position(|w| w == b"units")
        .and_then(|units| {
            (0..4)
                .map(|n| nth_header(&bytes, 0, n) as usize)
                .filter(|&h| h < units)
                .max()
        })
        .expect("the header holding the units attribute");
    let flags = bytes[start + 5];
    assert_eq!(flags & 0x30, 0, "no times or phase-change fields");
    let width = 1usize << (flags & 0x03);
    let pos = 6 + width;
    let size = usize::try_from(u64::from_le_bytes({
        let mut w = [0u8; 8];
        w[..width].copy_from_slice(&bytes[start + 6..start + pos]);
        w
    }))
    .unwrap();
    let checksum_at = start + pos + size;
    assert_eq!(
        lookup3(&bytes[start..checksum_at]).to_le_bytes(),
        bytes[checksum_at..checksum_at + 4],
        "{name}: chunk 0 is where the prefix says"
    );
    let units = bytes[start..checksum_at]
        .windows(5)
        .position(|w| w == b"units")
        .unwrap()
        + start;
    let value = (units..checksum_at)
        .find(|&i| bytes[i] == b'K')
        .expect("the units value");

    let mut image = bytes[start..checksum_at + 4].to_vec();
    // Another chunk-0 size, in the prefix's last byte, and another value,
    // under a checksum at the first version's length: as a file of its own,
    // its checksum is not where its size says.
    image[pos - 1] = image[pos - 1].wrapping_sub(1);
    image[value - start] = b'J';
    let sum = lookup3(&image[..pos + size]);
    image[pos + size..].copy_from_slice(&sum.to_le_bytes());

    let clean = Session::open(bytes.to_vec()).expect("the file opens");
    assert!(
        format!("{:?}", clean.variables()).contains("units: Some(\"K\")"),
        "{name}: v's units are K"
    );
    let source = Rewritten::new(&bytes, start..start + 64, 1, start, image);
    let outcome = Session::open_source(source).expect("the file opens");
    left_out_and_nothing_else_changed(name, &clean, &outcome, &["v"], |reason| {
        reason.contains("changed between two reads")
    });
}

/// A filtered fractal heap's header is peeked twice: once at its unfiltered
/// length, which holds the filter length, and once at the length that gives.
/// Here the header changes between the two: the second version states a
/// filter length six bytes longer, and a pipeline of two filters, under a
/// checksum at the first version's length. The length the first read gave
/// must not decide what the second's checksum covers.
#[test]
fn a_fractal_heap_header_is_the_one_its_checksum_covered() {
    let name = "hdf5_filtered_link_heap.h5";
    let bytes = fixture(name);
    let addr = bytes
        .windows(4)
        .position(|w| w == b"FRHP")
        .expect("a fractal heap");
    let unfiltered = 22 + 12 * 8 + 3 * 8;
    let filter_len = usize::from(u16::from_le_bytes([bytes[addr + 7], bytes[addr + 8]]));
    assert_ne!(filter_len, 0, "{name}: the heap is filtered");
    let len = unfiltered + 8 + 4 + filter_len;
    assert_eq!(
        lookup3(&bytes[addr..addr + len]).to_le_bytes(),
        bytes[addr + len..addr + len + 4],
        "{name}: the header is as long as its filter length says"
    );
    let pipeline = addr + unfiltered + 8 + 4;
    assert_eq!(bytes[pipeline], 2, "{name}: a version-2 pipeline");

    // The second version: a filter length six bytes longer and a second
    // filter in the pipeline, under a checksum at the first version's
    // length. Parsed at its own length, the second filter's entry would
    // start at that checksum, which nothing checks.
    let mut image = bytes[addr..addr + len + 4].to_vec();
    image[7..9].copy_from_slice(&u16::try_from(filter_len + 6).unwrap().to_le_bytes());
    image[pipeline - addr + 1] = 2;
    let sum = lookup3(&image[..len]);
    image[len..].copy_from_slice(&sum.to_le_bytes());

    let clean = Session::open(bytes.to_vec()).expect("the file opens");
    assert!(
        clean.undrawable().iter().any(|a| a.name == "g/d00"),
        "{name}: g's datasets are listed"
    );
    let source = Rewritten::new(&bytes, addr..addr + unfiltered + 4, 1, addr, image);
    let outcome = Session::open_source(source).expect("the file opens");
    left_out_and_nothing_else_changed(name, &clean, &outcome, &["g"], |reason| {
        reason.contains("changed between two reads")
    });
}

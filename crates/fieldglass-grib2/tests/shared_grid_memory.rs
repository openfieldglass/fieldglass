//! A §3 that many fields of one message inherit is held once, not once per
//! field (#1840).
//!
//! FM 92 code form, Note 4, lets a message repeat sections 4 to 7 after one §3, and
//! every one of those fields is on that grid. A hostile message can make the
//! §3 large (a reduced grid's `PL` list, one octet per row in the file and a
//! `u32` per row once parsed) and repeat a small §4 to §7 hundreds of times
//! after it. Copying the parsed §3 into each field turned a megabyte of file
//! into a gigabyte of heap. This binary counts the heap the scan allocates, so
//! the test fails if the grid is copied again.
//!
//! It is its own test binary because the counter is the process's global
//! allocator, and a second test running beside it would count into it.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};

use fieldglass_grib2::Grib2Reader;

struct Counting;

static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

// SAFETY: every method forwards to `System` with the same arguments, and only
// adds bookkeeping on atomics around it.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the caller's contract for `alloc` is passed through unchanged.
        let p = unsafe { System.alloc(layout) };
        if !p.is_null() {
            let now = LIVE.fetch_add(layout.size(), Ordering::Relaxed) + layout.size();
            PEAK.fetch_max(now, Ordering::Relaxed);
        }
        p
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: the caller's contract for `dealloc` is passed through unchanged.
        unsafe { System.dealloc(ptr, layout) };
        LIVE.fetch_sub(layout.size(), Ordering::Relaxed);
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        // SAFETY: the caller's contract for `realloc` is passed through unchanged.
        let p = unsafe { System.realloc(ptr, layout, new_size) };
        if !p.is_null() {
            LIVE.fetch_sub(layout.size(), Ordering::Relaxed);
            let now = LIVE.fetch_add(new_size, Ordering::Relaxed) + new_size;
            PEAK.fetch_max(now, Ordering::Relaxed);
        }
        p
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// Sections from offset 16 to the `7777`, as `(number, bytes)`.
fn sections(message: &[u8]) -> Vec<(u8, &[u8])> {
    let mut pos = 16;
    let mut out = Vec::new();
    while &message[pos..pos + 4] != b"7777" {
        let len = u32::from_be_bytes(message[pos..pos + 4].try_into().unwrap()) as usize;
        out.push((message[pos + 4], &message[pos..pos + len]));
        pos += len;
    }
    out
}

/// The two-field 4-to-7 fixture rebuilt with a `PL` list of `rows` one-octet
/// entries on its §3 and its second field repeated `repeats` times.
fn hostile(rows: usize, repeats: usize) -> Vec<u8> {
    let base = std::fs::read("tests/fixtures/multi_field_repeat_4_7.grib2").expect("fixture");
    let secs = sections(&base);
    let ids = secs.iter().find(|(n, _)| *n == 1).unwrap().1;
    let mut gds = secs.iter().find(|(n, _)| *n == 3).unwrap().1.to_vec();
    // Octet 11: one octet per entry of the optional list. Octet 12: the list
    // is the number of points in each row (Code Table 3.11, 1).
    gds[10] = 1;
    gds[11] = 1;
    gds.extend(std::iter::repeat_n(4u8, rows));
    let len = u32::try_from(gds.len()).unwrap();
    gds[..4].copy_from_slice(&len.to_be_bytes());
    let fours: Vec<usize> = secs
        .iter()
        .enumerate()
        .filter(|(_, (n, _))| *n == 4)
        .map(|(i, _)| i)
        .collect();
    let field = |from: usize, to: usize| -> Vec<u8> {
        secs[from..to]
            .iter()
            .flat_map(|(_, b)| b.iter().copied())
            .collect()
    };
    let first = field(fours[0], fours[1]);
    let second = field(fours[1], secs.len());

    let mut message = base[..16].to_vec();
    message.extend_from_slice(ids);
    message.extend_from_slice(&gds);
    message.extend_from_slice(&first);
    for _ in 0..repeats {
        message.extend_from_slice(&second);
    }
    message.extend_from_slice(b"7777");
    let total = message.len() as u64;
    message[8..16].copy_from_slice(&total.to_be_bytes());
    message
}

#[test]
fn a_grid_many_fields_inherit_is_held_once() {
    const ROWS: usize = 256 * 1024;
    const REPEATS: usize = 255;
    let bytes = hostile(ROWS, REPEATS);
    let file_len = bytes.len();

    let before = LIVE.load(Ordering::Relaxed);
    PEAK.store(before, Ordering::Relaxed);
    let reader = Grib2Reader::from_bytes(bytes).expect("the message is valid");
    let peak = PEAK.load(Ordering::Relaxed) - before;

    assert_eq!(reader.message_count(), REPEATS + 1);
    assert_eq!(reader.messages()[0].gds().row_widths.len(), ROWS);
    // The file, one parsed `PL` list (four bytes a row) and the entries
    // themselves, with room to spare. A copy of the grid per field is
    // 256 × 1 MiB, past this many times over.
    let bound = file_len + 4 * ROWS + 8 * 1024 * 1024;
    assert!(
        peak < bound,
        "scanning a {file_len}-byte message peaked at {peak} bytes of heap, past {bound}"
    );
    assert!(
        reader
            .messages()
            .iter()
            .all(|m| std::ptr::eq(m.gds(), reader.messages()[0].gds())),
        "every field holds the one parsed §3"
    );
}

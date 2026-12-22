//! What a reader keeps of the expansions it has worked out (#2289): a file
//! of many large lists keeps a bounded share of them, and the rest are
//! expanded again on each call, as they read the same.
//!
//! The test binary counts the bytes it holds, so this file has one test.
#![cfg(feature = "wmo-tables")]

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};

use fieldglass_bufr::{BufrReader, Descriptor};

/// The system allocator, counting the bytes held.
struct Counting;

static HELD: AtomicUsize = AtomicUsize::new(0);

// SAFETY: each call forwards to `System` with the same arguments, and only
// adds to or takes from a counter.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        HELD.fetch_add(layout.size(), Ordering::Relaxed);
        // SAFETY: the caller's contract is `System`'s.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        HELD.fetch_sub(layout.size(), Ordering::Relaxed);
        // SAFETY: the caller's contract is `System`'s.
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static COUNTING: Counting = Counting;

/// Section 4's data, most significant bit first.
#[derive(Default)]
struct Bits(Vec<bool>);

impl Bits {
    fn put(mut self, value: u64, width: u32) -> Self {
        for i in (0..width).rev() {
            self.0.push((value >> i) & 1 == 1);
        }
        self
    }

    fn text(mut self, text: &str, chars: usize) -> Self {
        let mut bytes = text.as_bytes().to_vec();
        bytes.resize(chars, b' ');
        for b in bytes {
            self = self.put(u64::from(b), 8);
        }
        self
    }

    fn octets(&self) -> Vec<u8> {
        self.0
            .chunks(8)
            .map(|c| {
                c.iter()
                    .chain(std::iter::repeat(&false))
                    .take(8)
                    .fold(0u8, |a, &b| (a << 1) | u8::from(b))
            })
            .collect()
    }
}

fn section(body: &[u8]) -> Vec<u8> {
    let mut out = u32::try_from(body.len() + 3).unwrap().to_be_bytes()[1..].to_vec();
    out.extend_from_slice(body);
    out
}

/// An edition 4 message of NCEP's, master table version 38; a DX tables
/// message for data category 11.
fn message(category: u8, descriptors: &[u32], data: &Bits) -> Vec<u8> {
    let mut s1 = vec![0, 0, 7, 0, 3, 0, 0, category, 0, 0, 38, 0, 0x07, 0xEA];
    s1.extend_from_slice(if category == 11 {
        &[0, 0, 0, 0, 0]
    } else {
        &[12, 14, 6, 0, 0]
    });
    let mut s3 = vec![0, 0, 1, 0x80];
    for &n in descriptors {
        let descriptor = Descriptor::from_fxxyyy(n).unwrap();
        s3.extend_from_slice(&descriptor.bits().to_be_bytes());
    }
    let mut s4 = vec![0];
    s4.extend(data.octets());
    let body = [section(&s1), section(&s3), section(&s4)].concat();
    let mut out = b"BUFR".to_vec();
    out.extend_from_slice(&u32::try_from(8 + body.len() + 4).unwrap().to_be_bytes()[1..]);
    out.push(4);
    out.extend(body);
    out.extend_from_slice(b"7777");
    out
}

/// A DX tables message defining 0 63 000 and `sequences`, in BUFRLIB's
/// layout.
fn tables_message(sequences: &[(String, Vec<String>)]) -> Vec<u8> {
    let mut bits = Bits::default()
        .put(1, 8)
        .text("0", 1)
        .text("63", 2)
        .text("000", 3)
        .text("TEST    AN ELEMENT", 32)
        .text("", 32)
        .text("M", 24)
        .text("+", 1)
        .text("1", 3)
        .text("-", 1)
        .text("100", 10)
        .text("16", 3)
        .put(sequences.len() as u64, 8);
    for (number, members) in sequences {
        bits = bits
            .text(&number[..1], 1)
            .text(&number[1..3], 2)
            .text(&number[3..], 3)
            .text("TESTSEQ", 64)
            .put(members.len() as u64, 8);
        for m in members {
            bits = bits.text(m, 6);
        }
    }
    message(
        11,
        &[
            101000, 31001, 300004, 105000, 31001, 300003, 205064, 101000, 31001, 30,
        ],
        &bits,
    )
}

/// How many lists the file names.
const LISTS: usize = 8;

/// 3 63 000 to 3 63 008 each name the next four times and 3 63 009 names
/// 0 63 000, so 3 63 000 expands to 4^9 elements. Each data message names
/// it three times and 0 63 000 a few times more, so each of the `LISTS`
/// lists is distinct and expands to about 786,000 nodes, about 25 MB.
/// Kept, they would hold about 200 MB.
#[test]
fn a_file_of_many_large_lists_keeps_a_bounded_share() {
    let names: Vec<String> = (0..=9).map(|k| format!("3630{k:02}")).collect();
    let mut sequences: Vec<(String, Vec<String>)> = (0..9)
        .map(|k| (names[k].clone(), vec![names[k + 1].clone(); 4]))
        .collect();
    sequences.push((names[9].clone(), vec!["063000".to_owned()]));
    let mut parts = vec![tables_message(&sequences)];
    for k in 0..LISTS {
        let mut list = vec![363000; 3];
        list.extend(std::iter::repeat_n(63000, k));
        parts.push(message(2, &list, &Bits::default()));
    }
    let reader = BufrReader::from_bytes(parts.concat()).unwrap();
    assert!(reader.messages().iter().all(|m| m.refusal().is_none()));

    let before = HELD.load(Ordering::Relaxed);
    for index in 1..=LISTS {
        let first = reader.expanded_descriptors(index).unwrap();
        assert_eq!(
            first.nodes().len(),
            3 * 4usize.pow(9) + index - 1,
            "message {index}"
        );
        let again = reader.expanded_descriptors(index).unwrap();
        assert!(first == again, "message {index}");
    }
    let kept = HELD.load(Ordering::Relaxed).saturating_sub(before);
    // Two of the lists fit in 2^21 nodes, 32 bytes each on a 64-bit
    // target with no spare capacity: 48 MiB, and a little for the rest.
    assert!(kept < 56 << 20, "the reader keeps {kept} bytes");
}

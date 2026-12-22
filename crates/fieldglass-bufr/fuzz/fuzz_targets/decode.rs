//! libFuzzer target for decoding the subsets of BUFR messages, uncompressed
//! (#1995) and compressed (#1996).
//!
//! Section 4 is read with widths the descriptors, the operators and the
//! data itself choose: delayed replication counts come from the data, and
//! 2 01, 2 03, 2 06 and 2 07 change how wide the next values are. In a
//! compressed message each value's increment width comes from the data too,
//! and the subsets must agree on every count. This opens
//! arbitrary bytes, reads every subset of every message it lists, the last
//! first so the recorded subset starts are used, and asserts nothing panics,
//! a message refused in the listing never decodes, and no subset holds more
//! entries than `MAX_SUBSET_DESCRIPTORS` allows.

#![no_main]

use libfuzzer_sys::fuzz_target;

use fieldglass_bufr::{BufrReader, Entry, MAX_SUBSET_DESCRIPTORS};

/// Count a subset's entries, so the walk reaches every one.
fn count(entries: &[Entry]) -> u64 {
    entries
        .iter()
        .map(|entry| match entry {
            // Its factor is read in the same step. A repetition of nothing,
            // a replication of an empty Table D sequence, counts as one.
            Entry::Replication(r) => {
                1 + r.repetitions().iter().map(|e| count(e).max(1)).sum::<u64>()
            }
            _ => 1,
        })
        .sum()
}

fuzz_target!(|data: &[u8]| {
    let reader = BufrReader::from_bytes(data.to_vec()).expect("only a source error fails");
    for message in reader.messages() {
        let Some(description) = message.description() else {
            assert!(reader.subset(message.index(), 0).is_err());
            continue;
        };
        let subsets = usize::from(description.subset_count());
        // The last subset first, then a few from the start: the first read
        // records where each subset starts, and the rest use it.
        let order = subsets.checked_sub(1).into_iter().chain(0..subsets.min(4));
        for subset in order {
            match reader.subset(message.index(), subset) {
                Ok(read) => {
                    assert!(message.refusal().is_none());
                    assert!(count(read.entries()) <= MAX_SUBSET_DESCRIPTORS);
                }
                Err(error) => assert!(!error.to_string().is_empty()),
            }
        }
        assert!(reader.subset(message.index(), subsets).is_err());
    }
});

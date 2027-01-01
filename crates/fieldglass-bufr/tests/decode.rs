//! Section 4 of uncompressed (#1995) and compressed (#1996) messages, read
//! subset by subset, against each fixture's `.values.json`.
//!
//! The oracles are written by `tools/build_bufr_decode_fixtures.py`: eccodes
//! 2.48.0's values at full precision for the real fixtures (which the pinned
//! 2.34.1 agrees with as far as `bufr_dump -jf` prints) and for the messages
//! eccodes encodes, and the specification's values for the messages built by
//! hand. `fixtures/NOTICE.md` says which is which, and where eccodes reads a
//! case differently. The code and flag meanings of the real fixtures are
//! checked against `.meanings.json` oracles, which
//! `tools/build_bufr_meanings_oracle.py` writes from eccodes' code and flag
//! tables. The fixtures are embedded, so the tests run under wasm32 as well.
#![cfg(feature = "wmo-tables")]

use fieldglass_bufr::{
    BufrReader, Descriptor, ElementEntry, Entry, FieldglassError, RefusalKind, Value,
};
use serde_json::Value as Json;

fn d(number: u32) -> Descriptor {
    Descriptor::from_fxxyyy(number).unwrap()
}

fn fixture(name: &str) -> (&'static [u8], &'static str) {
    match name {
        "dwd_temp" => (
            include_bytes!("fixtures/dwd_temp.bufr"),
            include_str!("fixtures/dwd_temp.bufr.values.json"),
        ),
        "ecmwf_tc_tracks" => (
            include_bytes!("fixtures/ecmwf_tc_tracks.bufr"),
            include_str!("fixtures/ecmwf_tc_tracks.bufr.values.json"),
        ),
        "operators" => (
            include_bytes!("fixtures/operators.bufr"),
            include_str!("fixtures/operators.bufr.values.json"),
        ),
        "replications" => (
            include_bytes!("fixtures/replications.bufr"),
            include_str!("fixtures/replications.bufr.values.json"),
        ),
        "divergences" => (
            include_bytes!("fixtures/divergences.bufr"),
            include_str!("fixtures/divergences.bufr.values.json"),
        ),
        "ecmwf_tc_ensemble" => (
            include_bytes!("fixtures/ecmwf_tc_ensemble.bufr"),
            include_str!("fixtures/ecmwf_tc_ensemble.bufr.values.json"),
        ),
        "synop_compressed" => (
            include_bytes!("fixtures/synop_compressed.bufr"),
            include_str!("fixtures/synop_compressed.bufr.values.json"),
        ),
        "compressed" => (
            include_bytes!("fixtures/compressed.bufr"),
            include_str!("fixtures/compressed.bufr.values.json"),
        ),
        "flags" => (
            include_bytes!("fixtures/flags.bufr"),
            include_str!("fixtures/flags.bufr.values.json"),
        ),
        _ => panic!("no fixture {name}"),
    }
}

fn reader(name: &str) -> BufrReader {
    let bytes: &[u8] = match name {
        // Its values are checked in `local.rs`, with the local tables.
        "dwd_synop" => include_bytes!("fixtures/dwd_synop.bufr"),
        _ => fixture(name).0,
    };
    BufrReader::from_bytes(bytes.to_vec()).unwrap()
}

/// One entry as the oracle flattens it: the descriptor, and the entry.
fn flatten<'a>(entries: &'a [Entry], out: &mut Vec<&'a ElementEntry>) {
    for entry in entries {
        match entry {
            Entry::Element(element) => out.push(element),
            Entry::Replication(replication) => {
                out.extend(replication.factor());
                for repetition in replication.repetitions() {
                    flatten(repetition, out);
                }
            }
            // `bufr_dump -jf` doesn't list them.
            Entry::NewReference(_) => {}
            other => panic!("an entry this test doesn't know: {other:?}"),
        }
    }
}

/// Whether `entry` is what the oracle's `[code, value]` says.
fn same(entry: &ElementEntry, code: &Json, value: &Json) -> Result<(), String> {
    let found = entry.descriptor().fxxyyy();
    if code.as_u64() != Some(u64::from(found)) && !(code == "text" && found / 1000 == 205) {
        return Err(format!("descriptor {found}, oracle {code}"));
    }
    let ok = match (entry.value(), value) {
        (Value::Missing, Json::Null) => true,
        (Value::Text(text), Json::String(expected)) => {
            // eccodes drops trailing spaces from what it prints, and pads
            // a compressed text with NULs, which it stops reading at.
            let trim = |t: &str| t.trim_end_matches([' ', '\0']).to_owned();
            text == expected || trim(text) == trim(expected)
        }
        (Value::Number(number), Json::Number(expected)) => {
            // Half a unit of the last place: two different stored values
            // never fall within it.
            let expected = expected.as_f64().unwrap();
            let unit = 10f64.powi(-entry.scale());
            (number - expected).abs() < unit / 2.0 || number == &expected
        }
        (Value::Skipped, Json::Object(skipped)) => {
            skipped.get("skipped").and_then(Json::as_u64) == Some(u64::from(entry.width()))
        }
        _ => false,
    };
    if ok {
        Ok(())
    } else {
        Err(format!(
            "{} is {:?}, oracle {value}",
            entry.descriptor(),
            entry.value()
        ))
    }
}

/// Every subset of message `index` of fixture `name` against its oracle.
fn check_message(name: &str, index: usize) {
    let reader = reader(name);
    let oracle: Json = serde_json::from_str(fixture(name).1).unwrap();
    let expected = &oracle["messages"][index];
    let subsets = expected["subsets"].as_array().unwrap();
    let message = reader.message(index).unwrap();
    assert_eq!(
        usize::from(message.description().unwrap().subset_count()),
        subsets.len(),
        "{name} message {index}"
    );
    for (s, values) in subsets.iter().enumerate() {
        let subset = reader
            .subset(index, s)
            .unwrap_or_else(|e| panic!("{name} message {index} subset {s}: {e}"));
        let mut flat = Vec::new();
        flatten(subset.entries(), &mut flat);
        let values = values.as_array().unwrap();
        for (at, (entry, pair)) in flat.iter().zip(values).enumerate() {
            if let Err(why) = same(entry, &pair[0], &pair[1]) {
                panic!("{name} message {index} subset {s} entry {at}: {why}");
            }
        }
        assert_eq!(
            flat.len(),
            values.len(),
            "{name} message {index} subset {s}: entry count"
        );
    }
}

fn check_all(name: &str) {
    let count = reader(name).message_count();
    assert!(count > 0);
    for index in 0..count {
        check_message(name, index);
    }
}

/// The DWD radiosonde: 2035 values in one subset, through 3 09 056's two
/// delayed replications (0 31 002 and 0 31 001), against eccodes.
#[test]
fn the_temp_values_match_eccodes() {
    check_all("dwd_temp");
    // A spot check that doesn't go through the oracle file: the station,
    // its position, and the first level's pressure.
    let subset = reader("dwd_temp").subset(0, 0).unwrap();
    let mut flat = Vec::new();
    flatten(subset.entries(), &mut flat);
    let value = |code: u32| {
        flat.iter()
            .find(|e| e.descriptor() == d(code))
            .map(|e| e.value().clone())
    };
    assert_eq!(value(1002), Some(Value::Number(618.0)));
    // Twenty characters, the serial number's eight and twelve spaces.
    assert_eq!(
        value(1081),
        Some(Value::Text(format!("X1312122{}", " ".repeat(12))))
    );
    assert_eq!(value(31002), Some(Value::Number(198.0)));
    let Some(Value::Number(latitude)) = value(5001) else {
        panic!("no latitude");
    };
    assert!((latitude - 48.70488).abs() < 1e-9, "{latitude}");
}

/// ECMWF's cyclone tracks: eleven messages of one subset each.
#[test]
fn the_cyclone_track_values_match_eccodes() {
    check_all("ecmwf_tc_tracks");
}

/// ECC-2189: 2 01 and 2 02 change an element's width and scale, a missing
/// value at the changed width is all ones of it, and 2 01 000 then 2 02 000
/// cancel them one at a time.
#[test]
fn operators_201_and_202_change_width_and_scale_until_cancelled() {
    check_message("operators", 0);
    let subset = reader("operators").subset(0, 0).unwrap();
    let Entry::Element(first) = &subset.entries()[0] else {
        panic!()
    };
    assert_eq!((first.width(), first.scale()), (16 + 6, 2 + 2));
    let Entry::Element(third) = &subset.entries()[2] else {
        panic!()
    };
    assert_eq!((third.width(), third.scale()), (16, 4));
}

/// 2 03: the elements between 2 03 012 and 2 03 255 define new reference
/// values, 12 bits with a sign bit, which apply until 2 03 000.
#[test]
fn operator_203_defines_reference_values_until_cancelled() {
    check_message("operators", 1);
    let subset = reader("operators").subset(1, 0).unwrap();
    let references: Vec<_> = subset
        .entries()
        .iter()
        .filter_map(|e| match e {
            Entry::NewReference(r) => Some((r.descriptor().fxxyyy(), r.width(), r.reference())),
            _ => None,
        })
        .collect();
    assert_eq!(references, [(12101, 12, -2000), (7004, 12, -1000)]);
}

/// 2 07 002: scale + 2, reference x 100, width + (10 x 2 + 2) / 3 = 7.
#[test]
fn operator_207_increases_scale_reference_and_width() {
    check_message("operators", 2);
    let subset = reader("operators").subset(2, 0).unwrap();
    let Entry::Element(first) = &subset.entries()[0] else {
        panic!()
    };
    assert_eq!((first.width(), first.scale()), (23, 4));
}

/// 2 08 030: a character element is 30 characters wide until 2 08 000, and
/// all ones in every octet is missing.
#[test]
fn operator_208_changes_a_character_width() {
    check_message("operators", 3);
}

/// 2 05 004: four characters with no descriptor of their own, kept with
/// their trailing space.
#[test]
fn operator_205_inserts_characters() {
    check_message("operators", 4);
}

/// 2 06 020 before 0 63 255, which no table defines: its 20 bits are
/// skipped and it is listed with no value. 2 06 012 before 0 12 101, which
/// Table B defines: read at 12 bits, reference 0, scale 0.
#[test]
fn operator_206_skips_a_local_element_and_describes_a_known_one() {
    check_message("operators", 5);
    let subset = reader("operators").subset(5, 0).unwrap();
    let Entry::Element(local) = &subset.entries()[0] else {
        panic!()
    };
    assert_eq!(local.element(), None);
    assert_eq!(local.value(), &Value::Skipped);
}

/// All ones is missing for a number, a code table, a flag table and text,
/// at the element's width; at a width of 1 bit it is the value 1.
#[test]
fn missing_values_are_all_ones_except_at_one_bit() {
    check_message("operators", 6);
}

/// ECC-971: a fixed replication nested in a fixed replication.
#[test]
fn fixed_replications_nest() {
    check_message("replications", 0);
}

/// 0 31 000 (1 bit), 0 31 001 (8 bits) and 0 31 002 (16 bits), each giving
/// its count from the data.
#[test]
fn each_delayed_replication_factor_reads_its_count() {
    check_message("replications", 1);
    let subset = reader("replications").subset(1, 0).unwrap();
    let counts: Vec<_> = subset
        .entries()
        .iter()
        .filter_map(|e| match e {
            Entry::Replication(r) => {
                let factor = r.factor().unwrap();
                Some((
                    factor.descriptor().fxxyyy(),
                    factor.width(),
                    r.repetitions().len(),
                ))
            }
            _ => None,
        })
        .collect();
    assert_eq!(counts, [(31000, 1, 1), (31001, 8, 3), (31002, 16, 5)]);
}

/// ECC-2195: 3 06 017 ends with 0 08 034 after its delayed replication.
#[test]
fn a_descriptor_after_a_delayed_replication_in_a_sequence_is_read() {
    check_message("replications", 2);
}

/// ECC-2300: a delayed factor of 0 reads nothing, and the descriptors after
/// the replication read on from there.
#[test]
fn a_delayed_factor_of_zero_reads_nothing() {
    check_message("replications", 3);
}

/// ECC-2153: nested delayed replications whose inner factor is 0, two and
/// three levels deep. eccodes 2.34.1 loses the rest of the subset in the
/// second.
#[test]
fn nested_delayed_replications_with_an_empty_inner_one() {
    check_message("replications", 4);
    check_message("replications", 5);
}

/// Three subsets with their own factors, read in any order. A 2 01 left in
/// force at the end of one subset ends with it (Table C note 1).
#[test]
fn subsets_read_in_any_order_and_each_starts_afresh() {
    check_message("replications", 6);
    let reader = reader("replications");
    let last = reader.subset(6, 2).unwrap();
    let first = reader.subset(6, 0).unwrap();
    assert_eq!(reader.subset(6, 2).unwrap(), last);
    assert_eq!(reader.subset(6, 0).unwrap(), first);
    assert!(matches!(
        reader.subset(6, 3),
        Err(FieldglassError::OutOfRange { index: 3, bound: 3 })
    ));
}

/// Table C note 10: operators aren't applied to class 31, so the 0 31 001
/// factor read under 2 01 130 is 8 bits, as Table B gives it. eccodes
/// 2.34.1 widens it; 2.48.0 reads it as here.
#[test]
fn a_replication_factor_keeps_its_width_under_201() {
    check_message("divergences", 0);
}

/// Table B note 127: 0 31 011 reads its single element once and repeats
/// it. 0 31 012 does the same for two descriptors, which generalizes the
/// note. eccodes reads them as replications, the data once per repetition.
#[test]
fn delayed_repetition_reads_the_data_once() {
    check_message("divergences", 1);
}

/// Table C, 2 06: YYY bits are described by the one descriptor after it, a
/// code table element here, and the element after that reads as Table B
/// gives it. eccodes reads that next element at the 2 06 width too.
#[test]
fn operator_206_describes_a_code_table_element_at_its_width() {
    check_message("divergences", 2);
}

/// A message refused in the listing, such as a DWD SYNOP with a local
/// descriptor and no 2 06 under a local table version this reader has no
/// table for, fails a subset read with that refusal.
#[test]
fn a_refused_message_fails_with_its_refusal() {
    let mut bytes = include_bytes!("fixtures/dwd_synop.bufr").to_vec();
    let offsets: Vec<_> = BufrReader::from_bytes(bytes.clone())
        .unwrap()
        .messages()
        .iter()
        .map(|m| usize::try_from(m.offset()).unwrap())
        .collect();
    for offset in offsets {
        // Edition 4: section 1's octet 15 is the local table version.
        assert_eq!(bytes[offset + 8 + 14], 8);
        bytes[offset + 8 + 14] = 9;
    }
    let reader = BufrReader::from_bytes(bytes).unwrap();
    for message in reader.messages() {
        let refusal = message.refusal().unwrap();
        assert_eq!(refusal.kind(), RefusalKind::Unsupported);
        assert_eq!(refusal.descriptor(), Some(d(20237)));
        let error = reader.subset(message.index(), 0).unwrap_err();
        assert!(error.to_string().contains("0 20 237"), "{error}");
    }
}

/// The value of `code`'s first entry in each subset of message `index`.
fn per_subset(name: &str, index: usize, code: u32) -> Vec<Value> {
    let reader = reader(name);
    let count = reader
        .message(index)
        .unwrap()
        .description()
        .unwrap()
        .subset_count();
    (0..usize::from(count))
        .map(|s| {
            let subset = reader.subset(index, s).unwrap();
            let mut flat = Vec::new();
            flatten(subset.entries(), &mut flat);
            flat.iter()
                .find(|e| e.descriptor() == d(code))
                .unwrap()
                .value()
                .clone()
        })
        .collect()
}

/// ECMWF's ensemble cyclone track: one compressed message, a subset per
/// ensemble member, against eccodes. Each subset is its own member.
#[test]
fn the_ensemble_track_values_match_eccodes() {
    let reader = reader("ecmwf_tc_ensemble");
    assert!(reader.messages()[0].description().unwrap().compressed());
    check_all("ecmwf_tc_ensemble");
    assert_eq!(
        per_subset("ecmwf_tc_ensemble", 0, 1091),
        [5.0, 26.0, 44.0].map(Value::Number)
    );
}

/// A compressed SYNOP of 13 stations (3 07 080), against eccodes: station
/// names that differ by subset, values missing in some subsets and not
/// others, and delayed replications whose counts the subsets share.
#[test]
fn the_compressed_synop_values_match_eccodes() {
    let reader = reader("synop_compressed");
    let description = reader.messages()[0].description().unwrap();
    assert!(description.compressed());
    assert_eq!(description.subset_count(), 13);
    check_all("synop_compressed");
    let names = per_subset("synop_compressed", 0, 1015);
    assert_eq!(names[0], Value::Text("ASHOTSK ".into()));
    assert_eq!(names[12], Value::Text("GORIS   ".into()));
    // 0 10 051, mean sea level pressure: reported by one station of the 13.
    let pressures = per_subset("synop_compressed", 0, 10051);
    assert_eq!(
        pressures.iter().filter(|v| **v != Value::Missing).count(),
        1
    );
    assert_eq!(pressures[7], Value::Number(102480.0));
}

/// Regulation 94.6.3 note 2, numbers: R0 then NBINC then the increments,
/// all ones in an increment missing in that subset, R0 all ones with no
/// increments missing in all, and NBINC 0 the same value in all. Text
/// counts its NBINC in octets. eccodes encoded it.
#[test]
fn compressed_values_are_a_reference_and_increments() {
    check_message("compressed", 0);
    assert_eq!(
        per_subset("compressed", 0, 12101),
        [Value::Number(280.1), Value::Missing, Value::Number(270.25)]
    );
    assert_eq!(per_subset("compressed", 0, 12103), vec![Value::Missing; 3]);
    assert_eq!(
        per_subset("compressed", 0, 7004),
        vec![Value::Number(85000.0); 3]
    );
    let names = per_subset("compressed", 0, 1015);
    assert!(matches!(&names[0], Value::Text(t) if t.starts_with("ALPHA")));
    assert_eq!(names[2], Value::Missing);
}

/// 2 01, 2 02, 2 07 and 2 08 change the width, scale and reference of
/// each subset's value as they do uncompressed.
#[test]
fn compressed_values_read_under_operators() {
    check_message("compressed", 1);
}

/// Delayed replications in a compressed message, each count shared by
/// every subset.
#[test]
fn compressed_delayed_replications_share_their_counts() {
    check_message("compressed", 2);
}

/// 2 05's characters count their NBINC in octets, and a 1-bit element is
/// never missing: a 1-bit increment of 1 is the value 1. eccodes agrees.
#[test]
fn compressed_inserted_characters_and_a_one_bit_element() {
    check_message("compressed", 3);
    assert_eq!(
        per_subset("compressed", 3, 31031),
        [0.0, 1.0, 1.0].map(Value::Number)
    );
}

/// 2 06 before a local element: its R0, NBINC and increments are stepped
/// over in every subset.
#[test]
fn compressed_local_element_is_skipped() {
    check_message("compressed", 4);
}

/// ECC-2136: 2 03 in a compressed message. Each new reference value is a
/// field of section 4 like any other, R0 then NBINC, as BUFRLIB and
/// pybufrkit read it. eccodes reads the 12 bits alone and runs out of data.
#[test]
fn compressed_new_reference_values_have_an_increment_width() {
    check_message("compressed", 5);
}

/// A delayed factor whose increments are all the same breaks Regulation
/// 94.6.3 note 2 (ix), which codes the count with no increments, but every
/// subset gets one count, so the reader repairs it and reads that count.
/// eccodes refuses any factor with increments.
#[test]
fn a_compressed_factor_with_equal_increments_is_one_count() {
    check_message("compressed", 6);
}

/// A local reference value of all ones is missing in every subset, whatever
/// increments follow it (Regulation 94.1.7), number and text alike, and the
/// increments are stepped over. eccodes adds the increments to it.
#[test]
fn a_compressed_reference_of_all_ones_is_missing_in_every_subset() {
    check_message("compressed", 8);
}

/// Subsets that disagree on a delayed replication count can't share one
/// layout: refused as malformed, naming the factor and the counts.
#[test]
fn subsets_that_disagree_on_a_replication_count_are_refused() {
    let reader = reader("compressed");
    let oracle: Json = serde_json::from_str(fixture("compressed").1).unwrap();
    let names = oracle["messages"][7]["refused"].as_str().unwrap();
    for subset in 0..2 {
        let error = reader.subset(7, subset).unwrap_err();
        assert!(matches!(error.kind(), FieldglassError::Parse(_)), "{error}");
        let text = error.to_string();
        assert!(text.contains(names), "{text}");
        assert!(
            text.contains("subset 0 1") && text.contains("subset 1 2"),
            "{text}"
        );
    }
}

/// Code and flag table meanings, for an element whose table the build has.
#[cfg(feature = "code-tables")]
#[test]
fn code_and_flag_values_carry_their_meanings() {
    use fieldglass_bufr::tables::Figure;
    let subset = reader("dwd_temp").subset(0, 0).unwrap();
    let mut flat = Vec::new();
    flatten(subset.entries(), &mut flat);
    let find = |code: u32| *flat.iter().find(|e| e.descriptor() == d(code)).unwrap();
    // 0 02 013, solar and infrared radiation correction, 4.
    let correction = find(2013);
    assert_eq!(correction.value(), &Value::Number(4.0));
    let meanings = correction.meanings();
    assert_eq!(meanings.len(), 1);
    assert!(matches!(
        meanings[0].figure(),
        Figure::Code {
            first: 4,
            last: 4,
            ..
        }
    ));
    assert_eq!(
        meanings[0].name(),
        "Solar and infrared corrected automatically by radiosonde system"
    );
    // 0 02 011, radiosonde type, is in Common Code Table C-2, which the
    // build doesn't hold.
    assert!(find(2011).meanings().is_empty());
    // 0 08 042, extended vertical sounding significance, 18 bits: 14336 is
    // bits 5, 6 and 7 counted from the most significant.
    let significance = flat
        .iter()
        .find(|e| e.descriptor() == d(8042) && e.value() == &Value::Number(14336.0))
        .unwrap();
    let bits: Vec<_> = significance
        .meanings()
        .iter()
        .map(|m| match m.figure() {
            Figure::Bits { first, last, .. } => (first, last),
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(bits, [(5, 5), (6, 6), (7, 7)]);
    // A number has none.
    assert!(find(1002).meanings().is_empty());
}

/// The meaning oracle of a real fixture, written by
/// `tools/build_bufr_meanings_oracle.py` from eccodes' code and flag tables.
#[cfg(feature = "code-tables")]
fn meanings_oracle(name: &str) -> &'static str {
    match name {
        "dwd_synop" => include_str!("fixtures/dwd_synop.bufr.meanings.json"),
        "dwd_temp" => include_str!("fixtures/dwd_temp.bufr.meanings.json"),
        "ecmwf_tc_tracks" => include_str!("fixtures/ecmwf_tc_tracks.bufr.meanings.json"),
        "ecmwf_tc_ensemble" => include_str!("fixtures/ecmwf_tc_ensemble.bufr.meanings.json"),
        "synop_compressed" => include_str!("fixtures/synop_compressed.bufr.meanings.json"),
        _ => panic!("no meaning oracle for {name}"),
    }
}

/// The meaning of every coded value in the real SYNOPs, the TEMP and the
/// cyclone tracks, entry by entry, against eccodes 2.48.0's code and flag
/// tables at the latest master table version it has (46; the reader's are
/// 47): the entry for a code
/// figure, and the entry for each flag bit set. `bufr_dump` prints no
/// meanings, so its tables are the oracle. The words are compared without
/// case, since eccodes writes them in capitals.
///
/// The three elements whose tables the WMO publishes elsewhere (Common Code
/// Tables C-1, C-2 and C-7) have no meanings here, and eccodes' tables have
/// them; that is the only difference.
#[cfg(feature = "code-tables")]
#[test]
fn code_and_flag_meanings_match_eccodes_tables_on_the_real_reports() {
    use fieldglass_bufr::tables::{self, Figure, ValueKind};
    use std::collections::{BTreeMap, BTreeSet};

    let words = |text: &str| {
        text.split_whitespace()
            .map(str::to_uppercase)
            .collect::<Vec<_>>()
            .join(" ")
    };
    let mut elsewhere = BTreeSet::new();
    let mut cleared = Vec::new();
    let mut checked = 0;
    for name in [
        "dwd_synop",
        "dwd_temp",
        "ecmwf_tc_tracks",
        "ecmwf_tc_ensemble",
        "synop_compressed",
    ] {
        let reader = reader(name);
        let oracle: Json = serde_json::from_str(meanings_oracle(name)).unwrap();
        let messages = oracle["messages"].as_array().unwrap();
        assert_eq!(messages.len(), reader.message_count(), "{name}");
        for (index, message) in messages.iter().enumerate() {
            let subsets = message["subsets"].as_array().unwrap();
            let count = reader
                .message(index)
                .unwrap()
                .description()
                .unwrap()
                .subset_count();
            assert_eq!(subsets.len(), usize::from(count), "{name} message {index}");
            for (s, rows) in subsets.iter().enumerate() {
                let mut rows: BTreeMap<usize, &Json> = rows
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|row| (usize::try_from(row[0].as_u64().unwrap()).unwrap(), row))
                    .collect();
                let subset = reader.subset(index, s).unwrap();
                let mut flat = Vec::new();
                flatten(subset.entries(), &mut flat);
                for (at, entry) in flat.iter().enumerate() {
                    let place = format!("{name} message {index} subset {s} entry {at}");
                    let coded = entry.element().is_some_and(|e| {
                        !e.is_local()
                            && matches!(e.kind(), ValueKind::CodeTable | ValueKind::FlagTable)
                    });
                    let Value::Number(value) = entry.value() else {
                        assert!(entry.meanings().is_empty(), "{place}");
                        assert!(!rows.contains_key(&at), "{place}: the oracle has a value");
                        continue;
                    };
                    let row = rows.remove(&at);
                    assert_eq!(
                        coded,
                        row.is_some(),
                        "{place}: coded here, or in the oracle"
                    );
                    let Some(row) = row else {
                        assert!(entry.meanings().is_empty(), "{place}");
                        continue;
                    };
                    let fxxyyy = entry.descriptor().fxxyyy();
                    assert_eq!(row[1].as_u64(), Some(u64::from(fxxyyy)), "{place}");
                    assert_eq!(row[2].as_f64(), Some(*value), "{place}");
                    let expected: Vec<(u64, String)> = row[3]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|m| (m[0].as_u64().unwrap(), words(m[1].as_str().unwrap())))
                        .collect();
                    // One (figure, words) per code figure or flag bit set,
                    // as eccodes' tables list them. An entry the reader
                    // gives for a clear flag, because its text gives both
                    // states or is a key (`FlagStates`, #2754), names no
                    // bit set and so adds
                    // nothing here: eccodes' flag tables give the meaning
                    // of a bit set and nothing for one clear, so there is
                    // no oracle for it. These fixtures have no such entry
                    // (`cleared` holds that); `flags.bufr` and
                    // `compressed.bufr` test them below.
                    let figure = *value as u64;
                    let width = entry.width();
                    let found: Vec<(u64, String)> = entry
                        .meanings()
                        .iter()
                        .flat_map(|m| {
                            let figures: Vec<u64> = match m.figure() {
                                Figure::Code { first, last, .. } => {
                                    assert!((first..=last).contains(&(figure as u32)), "{place}");
                                    vec![figure]
                                }
                                Figure::Bits { first, last, .. } => (first..=last)
                                    .map(u32::from)
                                    .filter(|&bit| {
                                        (1..=width).contains(&bit)
                                            && (figure >> (width - bit)) & 1 == 1
                                    })
                                    .map(u64::from)
                                    .collect(),
                                other => panic!("{place}: {other:?}"),
                            };
                            if figures.is_empty() {
                                cleared.push(place.clone());
                            }
                            figures.into_iter().map(|f| (f, words(m.name())))
                        })
                        .collect();
                    if found.is_empty()
                        && !expected.is_empty()
                        && tables::code_table(entry.descriptor()).is_none()
                    {
                        elsewhere.insert(fxxyyy);
                        continue;
                    }
                    assert_eq!(found, expected, "{place}: {}", entry.descriptor());
                    checked += 1;
                }
                assert!(
                    rows.is_empty(),
                    "{name} message {index} subset {s}: {rows:?} left"
                );
            }
        }
    }
    // 0 01 033, the originating center (C-1); 0 02 011, the radiosonde type
    // (C-2); 0 02 014, the tracking technique (C-7).
    assert_eq!(elsewhere, BTreeSet::from([1033, 2011, 2014]));
    assert!(
        cleared.is_empty(),
        "clear flag entries eccodes can't check: {cleared:?}"
    );
    assert!(checked > 1500, "{checked}");
}

/// A flag table's 0 gives the entries whose text says what a cleared flag
/// means (#2677): 0 31 031's one entry is "0 = Data present, 1 = Data not
/// present", so 0 reads as data present rather than as no meaning. Its 1
/// sets the flag, and gives the same entry. `compressed.bufr`'s fourth
/// message has a 0 31 031 of 0 in subset 0 and of 1 in subset 1.
#[cfg(feature = "code-tables")]
#[test]
fn a_flag_table_zero_gives_the_entries_that_say_what_a_clear_flag_means() {
    let reader = reader("compressed");
    let indicator = |s: usize| {
        let subset = reader.subset(3, s).unwrap();
        let mut flat = Vec::new();
        flatten(subset.entries(), &mut flat);
        let entry = flat
            .into_iter()
            .find(|e| e.descriptor().to_string() == "0 31 031")
            .expect("a 0 31 031");
        let names: Vec<&str> = entry.meanings().iter().map(|m| m.name()).collect();
        (entry.value().clone(), names)
    };
    for (s, value) in [(0, 0.0), (1, 1.0)] {
        let (got, names) = indicator(s);
        assert_eq!(got, Value::Number(value), "subset {s}");
        assert_eq!(
            names,
            ["0 = Data present, 1 = Data not present"],
            "subset {s}"
        );
    }
}

/// A flag table value bit by bit (#2754). An entry of one bit whose text
/// gives both states (0 40 023's four, 0 40 011's bits 2 to 4, 0 25 096's
/// four) is a `State` at every value, with its bit; one that means only
/// "set" (0 40 011's bit 1) is a `Set` when its bit is; 0 33 052's key to
/// bits 1 to 20 is a `Legend` at every value; and a set bit no entry covers
/// (0 40 023's bit 5, 0 40 011's bit 8, 0 33 052's bit 21) is `Unlisted`,
/// at its place in bit order. All ones is missing and has none.
/// eccodes 2.48.0 wrote `flags.bufr`, and its values are checked against
/// eccodes first.
#[cfg(feature = "code-tables")]
#[test]
fn a_flag_value_reads_bit_by_bit_whatever_the_other_bits_are() {
    use fieldglass_bufr::FlagMeaning;
    use fieldglass_bufr::tables::Figure;
    check_message("flags", 0);
    let reader = reader("flags");
    let subset = reader.subset(0, 0).unwrap();
    let mut flat = Vec::new();
    flatten(subset.entries(), &mut flat);
    // Each meaning as (first bit, 'S'et / 'B'oth / 'L'egend / 'U'nlisted,
    // the bit's value for a `State`).
    type Read = Vec<(u32, char, Option<bool>)>;
    let got: Vec<(String, Read)> = flat
        .iter()
        .map(|e| {
            let first = |m: &FlagMeaning| match m.entry().map(|e| e.figure()) {
                Some(Figure::Bits { first, .. }) => u32::from(first),
                other => panic!("{other:?}"),
            };
            let meanings = e
                .flag_meanings()
                .iter()
                .map(|m| match *m {
                    FlagMeaning::Set(_) => (first(m), 'S', None),
                    FlagMeaning::State { set, .. } => (first(m), 'B', Some(set)),
                    FlagMeaning::Legend(_) => (first(m), 'L', None),
                    FlagMeaning::Unlisted { bit } => (bit, 'U', None),
                    other => panic!("{other:?}"),
                })
                .collect();
            (e.descriptor().to_string(), meanings)
        })
        .collect();
    let states = |bits: &[u8]| -> Read {
        bits.iter()
            .enumerate()
            .map(|(i, &b)| (i as u32 + 1, 'B', Some(b == 1)))
            .collect()
    };
    let with = |mut v: Read, extra: (u32, char, Option<bool>)| {
        v.push(extra);
        v.sort_by_key(|m| m.0);
        v
    };
    let tides = |b: [u8; 3]| -> Read {
        b.iter()
            .enumerate()
            .map(|(i, &b)| (i as u32 + 2, 'B', Some(b == 1)))
            .collect()
    };
    let row = |d: &str, m: Read| (d.to_string(), m);
    let expected = vec![
        row("0 40 023", states(&[1, 0, 0, 0])),
        row("0 40 023", states(&[0, 1, 0, 1])),
        row("0 40 023", states(&[0, 0, 0, 0])),
        row("0 40 023", states(&[1, 1, 1, 1])),
        row("0 40 023", with(states(&[0, 1, 1, 1]), (5, 'U', None))),
        row("0 40 023", states(&[0, 1, 0, 0])),
        row("0 40 023", with(states(&[0, 0, 0, 0]), (5, 'U', None))),
        row("0 40 023", vec![]),
        row("0 40 011", with(tides([0, 0, 0]), (1, 'S', None))),
        row("0 40 011", tides([1, 0, 0])),
        row("0 40 011", tides([0, 0, 0])),
        row("0 40 011", with(tides([0, 0, 0]), (8, 'U', None))),
        row("0 33 052", vec![(1, 'L', None), (21, 'U', None)]),
        row("0 33 052", vec![(1, 'L', None)]),
        row("0 25 096", states(&[1, 0, 1, 0])),
        row("0 25 096", states(&[0, 0, 0, 0])),
    ];
    assert_eq!(got, expected);
    // `meanings` is the entries of those, in the same order.
    for e in &flat {
        let entries: Vec<_> = e
            .flag_meanings()
            .iter()
            .filter_map(FlagMeaning::entry)
            .collect();
        assert_eq!(e.meanings(), entries, "{}", e.descriptor());
    }
}

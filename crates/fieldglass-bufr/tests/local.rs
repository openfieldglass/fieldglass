//! Local tables (#2054): the bundled DWD and ECMWF tables, and a file's own
//! tables messages, as NCEP's DX tables use them.
//!
//! The oracles are written by `tools/build_bufr_local_fixtures.py`, and
//! `fixtures/NOTICE.md` says where each comes from: eccodes 2.48.0 for the
//! DWD SYNOP (the pinned 2.34.1 agrees) and the ECMWF messages it encodes,
//! and eccodes 2.48.0 reading the NCEP data messages with the file's own
//! tables written as an eccodes local table, which is how NCEP's BUFRLIB
//! reads them. The fixtures are embedded, so the tests run under wasm32 as
//! well.
#![cfg(feature = "wmo-tables")]

use std::time::{Duration, Instant};

use fieldglass_bufr::{
    BufrReader, Descriptor, ElementEntry, Entry, FieldglassError, MAX_SCAN_DESCRIPTORS,
    MAX_SUBSET_DESCRIPTORS, MAX_TABLES_MESSAGE_DESCRIPTORS, RefusalKind, Value,
};
use serde_json::Value as Json;

fn d(number: u32) -> Descriptor {
    Descriptor::from_fxxyyy(number).unwrap()
}

fn fixture(name: &str) -> (&'static [u8], &'static str) {
    match name {
        "dwd_synop" => (
            include_bytes!("fixtures/dwd_synop.bufr"),
            include_str!("fixtures/dwd_synop.bufr.values.json"),
        ),
        "dwd_local" => (
            include_bytes!("fixtures/dwd_local.bufr"),
            include_str!("fixtures/dwd_local.bufr.values.json"),
        ),
        "ecmwf_local" => (
            include_bytes!("fixtures/ecmwf_local.bufr"),
            include_str!("fixtures/ecmwf_local.bufr.values.json"),
        ),
        "ncep_dx" => (
            include_bytes!("fixtures/ncep_dx.bufr"),
            include_str!("fixtures/ncep_dx.bufr.values.json"),
        ),
        _ => panic!("no fixture {name}"),
    }
}

fn reader(name: &str) -> BufrReader {
    BufrReader::from_bytes(fixture(name).0.to_vec()).unwrap()
}

/// The entries in the order `bufr_dump -jf` lists them.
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
            text == expected || text.trim_end_matches(' ') == expected.trim_end_matches(' ')
        }
        (Value::Number(number), Json::Number(expected)) => {
            let expected = expected.as_f64().unwrap();
            let unit = 10f64.powi(-entry.scale());
            (number - expected).abs() < unit / 2.0 || number == &expected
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

fn check_reader(name: &str, reader: &BufrReader) {
    let oracle: Json = serde_json::from_str(fixture(name).1).unwrap();
    let messages = oracle["messages"].as_array().unwrap();
    assert_eq!(reader.message_count(), messages.len(), "{name}");
    for (index, expected) in messages.iter().enumerate() {
        let message = reader.message(index).unwrap();
        assert_eq!(message.refusal(), None, "{name} message {index}");
        let subsets = expected["subsets"].as_array().unwrap();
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
                "{name} message {index} subset {s}"
            );
        }
    }
}

fn check_all(name: &str) {
    check_reader(name, &reader(name));
}

fn entries(reader: &BufrReader, index: usize, subset: usize) -> Vec<ElementEntry> {
    let subset = reader.subset(index, subset).unwrap();
    let mut flat = Vec::new();
    flatten(subset.entries(), &mut flat);
    flat.into_iter().cloned().collect()
}

/// Every message of the real DWD SYNOP uses DWD's local elements 0 20 237
/// to 0 20 239 under local table version 8, with no 2 06 before them, and
/// decodes with DWD's table to eccodes' values.
#[test]
fn the_dwd_synop_decodes_with_dwds_local_table() {
    check_all("dwd_synop");
    let reader = reader("dwd_synop");
    for message in reader.messages() {
        let visibility = entries(&reader, message.index(), 0)
            .into_iter()
            .find(|e| e.descriptor() == d(20237))
            .expect("0 20 237 in every message");
        let element = visibility.element().unwrap();
        assert!(element.is_local());
        assert_eq!((element.width(), element.unit()), (18, "m"));
    }
}

/// DWD's local 0 20 237 to 0 20 239 with values present, which the real
/// SYNOP's are not, and local elements with a scale or reference value,
/// against eccodes 2.48.0's decode.
#[test]
fn dwd_local_elements_with_values_decode() {
    check_all("dwd_local");
    let reader = reader("dwd_local");
    let values = entries(&reader, 0, 0);
    assert!(values.iter().all(|e| e.element().unwrap().is_local()));
    assert_eq!(values[0].value(), &Value::Number(5000.0));
}

/// ECMWF's local tables: local elements and a local sequence under version
/// 1, version 101's own 0 07 065 in the WMO's range, and version 0.
#[test]
fn ecmwf_messages_decode_with_ecmwfs_local_tables() {
    check_all("ecmwf_local");
    let reader = reader("ecmwf_local");
    let first = entries(&reader, 0, 0);
    assert!(first[0].element().unwrap().is_local());
    // 0 01 007 and 0 01 031 inside local sequence 3 01 193 are the WMO's.
    let satellite = first.iter().find(|e| e.descriptor() == d(1007)).unwrap();
    assert!(!satellite.element().unwrap().is_local());
    // Version 101 defines 0 07 065 as a 16-bit height in metres, where the
    // WMO's is a 17-bit pressure in pascals: the local definition reads.
    let second = entries(&reader, 1, 0);
    let element = second[0].element().unwrap();
    assert_eq!(element.descriptor(), d(7065));
    assert!(element.is_local());
    assert_eq!((element.width(), element.unit()), (16, "m"));
}

/// The NCEP dump: two runs of DX tables messages, each read for the data
/// messages after it, against eccodes reading them with those tables.
#[test]
fn ncep_data_messages_decode_with_the_files_dx_tables() {
    check_all("ncep_dx");
    let reader = reader("ncep_dx");
    let tables: Vec<_> = reader.messages().iter().map(|m| m.file_tables()).collect();
    // Tables messages 0 to 3 and their end, 4, read with none; the two
    // dump-time messages and data messages 7 to 9 read with 0 to 3. The
    // second run, 10 to 12 and its end, 13, then data messages 14 and 15.
    let mut expected = vec![None; 5];
    expected.extend(vec![Some(0..=3); 5]);
    expected.extend(vec![None; 4]);
    expected.extend(vec![Some(10..=12); 2]);
    assert_eq!(tables, expected);
    // The bit-pad 0 63 255 after 2 06 001 is in the DX tables, so it reads.
    let first = entries(&reader, 7, 0);
    assert_eq!(first[0].descriptor(), d(63000));
    assert!(first[0].element().unwrap().is_local());
}

/// NCEP's files may be FORTRAN-blocked: each message between two four-octet
/// record lengths. The scan steps over them as over any bytes between
/// messages, so the same messages read the same values.
#[test]
fn a_fortran_blocked_dx_file_reads_the_same() {
    let plain = reader("ncep_dx");
    let bytes = fixture("ncep_dx").0;
    let mut blocked = Vec::new();
    for message in plain.messages() {
        let start = usize::try_from(message.offset()).unwrap();
        let len = usize::try_from(message.length().unwrap()).unwrap();
        let marker = u32::try_from(len).unwrap().to_be_bytes();
        blocked.extend_from_slice(&marker);
        blocked.extend_from_slice(&bytes[start..start + len]);
        blocked.extend_from_slice(&marker);
    }
    check_reader("ncep_dx", &BufrReader::from_bytes(blocked).unwrap());
}

/// A run of DX tables applies to every message after it, whatever its
/// center, as BUFRLIB applies it. A category 11 message whose date isn't
/// zeroed is data, not DX tables: it doesn't replace NCEP's tables.
#[test]
fn a_dx_run_applies_to_every_center_and_only_dx_messages_are_tables() {
    let plain = reader("ncep_dx");
    let mut bytes = fixture("ncep_dx").0.to_vec();
    // Edition 3: section 1's sixth octet is the center.
    let at = usize::try_from(plain.message(7).unwrap().offset()).unwrap() + 8 + 5;
    assert_eq!(bytes[at], 7);
    bytes[at] = 8;
    let reader = BufrReader::from_bytes(bytes).unwrap();
    let message = reader.message(7).unwrap();
    assert_eq!(message.file_tables(), Some(0..=3));
    assert_eq!(message.refusal(), None);
    // A category 11 message from center 8, dated, carrying tables that
    // would redefine 0 63 000: it is data, so NCEP's tables stay.
    let wider = Entry0 {
        width: "20",
        ..VALID
    };
    let mut dated = tables_message(&[wider], &[]);
    // Edition 4: section 1's octets 5 and 6 are the center, 18 to 20 the
    // month, day and hour.
    dated[8 + 5] = 8;
    dated[8 + 17..8 + 20].copy_from_slice(&[12, 14, 6]);
    let reader = open(&[tables_message(&[VALID], &[]), dated, data_message()]);
    let dated = reader.message(1).unwrap();
    assert_eq!(dated.file_tables(), Some(0..=0));
    assert_eq!(reader.message(2).unwrap().file_tables(), Some(0..=0));
    assert_eq!(entries(&reader, 2, 0)[0].width(), 16);
    // A tables message with any of its month, day or hour set defines
    // nothing.
    for at in [17, 18, 19] {
        let mut dated = tables_message(&[VALID], &[]);
        dated[8 + at] = 1;
        let reader = open(&[dated, data_message()]);
        assert_eq!(reader.message(1).unwrap().file_tables(), None, "octet {at}");
        assert!(reader.message(1).unwrap().refusal().is_some());
    }
}

// ---- hand-built messages --------------------------------------------------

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

/// An edition 4 message of master table version 38.
fn message(
    centre: u16,
    sub_centre: u16,
    local_version: u8,
    category: u8,
    descriptors: &[u32],
    subsets: u16,
    data: &Bits,
) -> Vec<u8> {
    let mut s1 = vec![0];
    s1.extend_from_slice(&centre.to_be_bytes());
    s1.extend_from_slice(&sub_centre.to_be_bytes());
    // BUFRLIB reads a category 11 message as DX tables when its month, day
    // and hour are 0.
    let (month, day, hour) = if category == 11 {
        (0, 0, 0)
    } else {
        (12, 14, 6)
    };
    s1.extend_from_slice(&[
        0,
        0,
        category,
        0,
        0,
        38,
        local_version,
        0x07,
        0xEA,
        month,
        day,
        hour,
        0,
        0,
    ]);
    let mut s3 = vec![0];
    s3.extend_from_slice(&subsets.to_be_bytes());
    s3.push(0x80);
    for &n in descriptors {
        s3.extend_from_slice(&d(n).bits().to_be_bytes());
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

/// One Table B entry as 3 00 004 spells it.
#[derive(Clone, Copy)]
struct Entry0<'a> {
    f: &'a str,
    x: &'a str,
    y: &'a str,
    unit: &'a str,
    scale: (&'a str, &'a str),
    reference: (&'a str, &'a str),
    width: &'a str,
}

const VALID: Entry0<'static> = Entry0 {
    f: "0",
    x: "63",
    y: "000",
    unit: "M",
    scale: ("+", "1"),
    reference: ("-", "100"),
    width: "16",
};

/// A tables message defining `entries` (Table B) and `sequences` (Table D,
/// each its `FXXYYY` and members), in BUFRLIB's DX layout.
fn tables_message(entries: &[Entry0<'_>], sequences: &[(&str, &[&str])]) -> Vec<u8> {
    let mut bits = Bits::default().put(entries.len() as u64, 8);
    for e in entries {
        bits = bits
            .text(e.f, 1)
            .text(e.x, 2)
            .text(e.y, 3)
            .text("TEST    AN ELEMENT", 32)
            .text("", 32)
            .text(e.unit, 24)
            .text(e.scale.0, 1)
            .text(e.scale.1, 3)
            .text(e.reference.0, 1)
            .text(e.reference.1, 10)
            .text(e.width, 3);
    }
    bits = bits.put(sequences.len() as u64, 8);
    for (number, members) in sequences {
        bits = bits
            .text(&number[..1], 1)
            .text(&number[1..3], 2)
            .text(&number[3..], 3)
            .text("TESTSEQ", 64)
            .put(members.len() as u64, 8);
        for m in *members {
            bits = bits.text(m, 6);
        }
    }
    message(
        7,
        3,
        1,
        11,
        &[
            101000, 31001, 300004, 105000, 31001, 300003, 205064, 101000, 31001, 30,
        ],
        1,
        &bits,
    )
}

/// A data message of NCEP's: 0 63 000, 16 bits, holding 1234.
fn data_message() -> Vec<u8> {
    message(7, 3, 0, 2, &[63000], 1, &Bits::default().put(1234, 16))
}

fn open(parts: &[Vec<u8>]) -> BufrReader {
    BufrReader::from_bytes(parts.concat()).unwrap()
}

fn number(reader: &BufrReader, index: usize) -> f64 {
    match entries(reader, index, 0)[0].value() {
        Value::Number(n) => *n,
        other => panic!("{other:?}"),
    }
}

/// A tables message's element reads in the message after it, with its
/// scale and reference value: (1234 - 100) / 10.
#[test]
fn a_tables_message_defines_an_element_for_the_messages_after_it() {
    let reader = open(&[tables_message(&[VALID], &[]), data_message()]);
    assert_eq!(reader.message(0).unwrap().refusal(), None);
    assert_eq!(reader.message(1).unwrap().file_tables(), Some(0..=0));
    assert!((number(&reader, 1) - 113.4).abs() < 1e-9);
    // Before any tables message, the element is unknown.
    let reader = open(&[data_message(), tables_message(&[VALID], &[])]);
    let refusal = reader.message(0).unwrap().refusal().unwrap();
    assert!(
        refusal
            .reason()
            .contains("no local table version 0 of center 7, sub-center 3"),
        "{}",
        refusal.reason()
    );
}

/// A sequence a tables message defines expands, and BUFRLIB's replication
/// sequence, a replication and its factor alone, repeats what follows it.
#[test]
fn a_tables_sequence_and_an_open_replication_expand() {
    let tables = tables_message(
        &[VALID],
        &[
            ("360002", &["101000", "031001"]),
            ("363001", &["360002", "063000"]),
        ],
    );
    let data = message(
        7,
        3,
        0,
        2,
        &[363001],
        1,
        &Bits::default().put(2, 8).put(1100, 16).put(1200, 16),
    );
    let reader = open(&[tables, data]);
    assert_eq!(reader.message(1).unwrap().refusal(), None);
    let subset = reader.subset(1, 0).unwrap();
    let [Entry::Replication(replication)] = subset.entries() else {
        panic!("{:?}", subset.entries());
    };
    assert_eq!(replication.repetitions().len(), 2);
    let values = entries(&reader, 1, 0);
    assert_eq!(values[1].value(), &Value::Number(100.0));
    assert_eq!(values[2].value(), &Value::Number(110.0));
}

/// A replication a tables sequence holds some, but not all, of the
/// descriptors for is the table's fault, as for a bundled table.
#[test]
fn a_tables_sequence_short_of_its_replication_is_refused() {
    let tables = tables_message(&[VALID], &[("363001", &["102000", "031001", "063000"])]);
    let data = message(7, 3, 0, 2, &[363001, 63000], 1, &Bits::default().put(0, 8));
    let reader = open(&[tables, data]);
    let refusal = reader.message(1).unwrap().refusal().unwrap();
    assert_eq!(refusal.kind(), RefusalKind::Unsupported);
    assert_eq!(refusal.descriptor(), Some(d(363001)));
    assert!(
        refusal
            .reason()
            .contains("the tables message 0 of this file"),
        "{}",
        refusal.reason()
    );
    // A delayed replication that ends its sequence without its factor is
    // the table's fault too: only a replication and factor together reach
    // past the sequence.
    let tables = tables_message(
        &[VALID],
        &[
            ("360001", &["101000"]),
            ("363001", &["360001", "031001", "063000"]),
        ],
    );
    let data = message(
        7,
        3,
        0,
        2,
        &[363001],
        1,
        &Bits::default().put(1, 8).put(0, 16),
    );
    let reader = open(&[tables, data]);
    let refusal = reader.message(1).unwrap().refusal().unwrap();
    assert_eq!(refusal.kind(), RefusalKind::Unsupported);
    assert_eq!(refusal.descriptor(), Some(d(360001)));
    assert!(
        refusal.reason().contains("delayed replication factor"),
        "{}",
        refusal.reason()
    );
}

/// A file's definition of a WMO element that reads a value exactly as the
/// WMO's does gives way to the WMO's, name and all; one that reads it
/// differently is the file's, and local.
#[test]
fn a_file_definition_coded_as_the_wmos_keeps_the_wmos() {
    // 0 12 101, temperature: K, scale 2, reference 0, 16 bits.
    let same = Entry0 {
        x: "12",
        y: "101",
        unit: "K",
        scale: ("+", "2"),
        reference: ("+", "0"),
        width: "16",
        ..VALID
    };
    let wider = Entry0 {
        width: "17",
        ..same
    };
    for (entry, width, local) in [(same, 16, false), (wider, 17, true)] {
        let reader = open(&[
            tables_message(&[entry], &[]),
            message(7, 3, 0, 2, &[12101], 1, &Bits::default().put(27315, width)),
        ]);
        let values = entries(&reader, 1, 0);
        let element = values[0].element().unwrap();
        assert_eq!(element.is_local(), local);
        assert_eq!(element.width(), width);
        assert_eq!(
            element.name() == "TEST    AN ELEMENT",
            local,
            "{}",
            element.name()
        );
        assert_eq!(values[0].value(), &Value::Number(273.15));
    }
}

/// A local element has no code meanings, even where the WMO's element of
/// the same descriptor has a code table: the local table's own code
/// tables aren't bundled.
#[cfg(feature = "code-tables")]
#[test]
fn a_local_code_table_element_has_no_meanings() {
    // 0 20 003, present weather: the WMO's is a 10-bit code table.
    let weather = Entry0 {
        x: "20",
        y: "003",
        unit: "CODE TABLE",
        scale: ("+", "0"),
        reference: ("+", "0"),
        width: "12",
        ..VALID
    };
    let reader = open(&[
        tables_message(&[weather], &[]),
        message(7, 3, 0, 2, &[20003], 1, &Bits::default().put(5, 12)),
    ]);
    let values = entries(&reader, 1, 0);
    assert!(values[0].element().unwrap().is_local());
    assert_eq!(values[0].value(), &Value::Number(5.0));
    assert!(values[0].meanings().is_empty());
    // The WMO's reads 5 as a code figure with a meaning.
    let reader = open(&[message(
        7,
        3,
        0,
        2,
        &[20003],
        1,
        &Bits::default().put(5, 10),
    )]);
    assert!(!entries(&reader, 0, 0)[0].meanings().is_empty());
}

/// Consecutive tables messages add up; a later run replaces the earlier;
/// a tables message of no subsets ends a run.
#[test]
fn runs_of_tables_messages_add_up_and_replace() {
    let other = Entry0 { y: "001", ..VALID };
    let wider = Entry0 {
        width: "20",
        ..VALID
    };
    let end = message(7, 3, 1, 11, &[101000, 31001, 300004], 0, &Bits::default());
    let reader = open(&[
        tables_message(&[VALID], &[]),
        tables_message(&[other], &[]),
        data_message(),
        end.clone(),
        tables_message(&[wider], &[]),
        end,
        message(7, 3, 0, 2, &[63000], 1, &Bits::default().put(1234, 20)),
    ]);
    assert_eq!(reader.message(2).unwrap().file_tables(), Some(0..=1));
    assert!((number(&reader, 2) - 113.4).abs() < 1e-9);
    // A tables message of no subsets with a list that reads isn't refused.
    assert_eq!(reader.message(3).unwrap().refusal(), None);
    assert_eq!(reader.message(6).unwrap().file_tables(), Some(4..=4));
    assert_eq!(entries(&reader, 6, 0)[0].width(), 20);
    // Tables messages of two centers in a row are one run, which applies
    // to both centers' messages after it, as BUFRLIB applies it.
    let centre_8 = |mut bytes: Vec<u8>| {
        // Edition 4: section 1's octets 5 and 6 are the center.
        bytes[8 + 5] = 8;
        bytes
    };
    let reader = open(&[
        tables_message(&[VALID], &[]),
        centre_8(tables_message(&[other], &[])),
        data_message(),
        centre_8(data_message()),
    ]);
    assert_eq!(reader.message(2).unwrap().file_tables(), Some(0..=1));
    assert_eq!(reader.message(3).unwrap().file_tables(), Some(0..=1));
    // The same list read with two runs' tables is worked out for each: the
    // second run doesn't define 0 63 000.
    let reader = open(&[
        tables_message(&[VALID], &[]),
        data_message(),
        tables_message(&[other], &[]),
        data_message(),
    ]);
    assert_eq!(reader.message(1).unwrap().refusal(), None);
    let refusal = reader.message(3).unwrap().refusal().expect("refused");
    assert_eq!(refusal.descriptor(), Some(d(63000)));
}

/// A DX message refused for its structure, or for a master table other
/// than 0, leaves its run incomplete, as one whose entries can't be read
/// does: the run goes on, and the messages that read with it are refused.
#[test]
fn a_dx_message_refused_for_its_structure_or_master_table_leaves_its_run_incomplete() {
    let wider = Entry0 {
        width: "20",
        ..VALID
    };
    let broken_end = |mut bytes: Vec<u8>| {
        let end = bytes.len() - 1;
        bytes[end] = b'8';
        bytes
    };
    let master_1 = |mut bytes: Vec<u8>| {
        // Edition 4: section 1's fourth octet is the master table.
        bytes[8 + 3] = 1;
        bytes
    };
    let data_20 = message(7, 3, 0, 2, &[63000], 1, &Bits::default().put(1234, 20));
    for (case, middle) in [
        ("bad 7777", broken_end(tables_message(&[VALID], &[]))),
        ("master table 1", master_1(tables_message(&[VALID], &[]))),
    ] {
        let reader = open(&[
            tables_message(&[wider], &[]),
            middle.clone(),
            tables_message(&[VALID], &[]),
            data_20.clone(),
        ]);
        let refused = reader.message(1).unwrap();
        assert!(refused.refusal().is_some(), "{case}");
        let data = reader.message(3).unwrap();
        assert_eq!(data.file_tables(), Some(0..=2), "{case}");
        let refusal = data.refusal().expect(case);
        assert!(
            refusal.reason().contains("tables message 1 can't be read"),
            "{case}: {}",
            refusal.reason()
        );
        // With no run open, it starts one, refused.
        let reader = open(&[middle, data_message()]);
        let data = reader.message(1).unwrap();
        assert_eq!(data.file_tables(), Some(0..=0), "{case}");
        assert!(
            data.refusal()
                .expect(case)
                .reason()
                .contains("tables message 0 can't be read"),
            "{case}"
        );
    }
    // A message whose section 1 can't be read, inside a run, may be one of
    // its DX messages: the run is incomplete too.
    let edition = |edition: u8| {
        move |mut bytes: Vec<u8>| {
            bytes[7] = edition;
            bytes
        }
    };
    let short_section_1 = |mut bytes: Vec<u8>| {
        bytes[8..11].copy_from_slice(&[0, 0, 3]);
        bytes
    };
    for (case, middle) in [
        ("edition 5", edition(5)(tables_message(&[VALID], &[]))),
        ("edition 1", edition(1)(tables_message(&[VALID], &[]))),
        (
            "section 1 of 3 octets",
            short_section_1(tables_message(&[VALID], &[])),
        ),
    ] {
        let reader = open(&[
            tables_message(&[wider], &[]),
            middle,
            tables_message(&[VALID], &[]),
            data_20.clone(),
        ]);
        let data = reader.message(3).expect(case);
        assert_eq!(data.file_tables(), Some(0..=2), "{case}");
        assert!(
            data.refusal()
                .expect(case)
                .reason()
                .contains("tables message 1 can't be read"),
            "{case}"
        );
    }
    // With no run open, it doesn't start one.
    let reader = open(&[edition(5)(tables_message(&[VALID], &[])), data_message()]);
    assert_eq!(reader.message(1).unwrap().file_tables(), None);
}

/// Hostile tables messages are refused, naming why. The run they are in
/// goes on, and every message that reads with it is refused, naming the
/// tables message that can't be read: its tables are incomplete.
#[test]
fn a_malformed_tables_message_is_refused_and_applies_nothing() {
    let cases: [(Entry0<'_>, &str, RefusalKind); 8] = [
        (
            Entry0 { f: "9", ..VALID },
            "not a descriptor",
            RefusalKind::Malformed,
        ),
        (
            Entry0 { f: "1", ..VALID },
            "neither a Table B nor a Table D",
            RefusalKind::Malformed,
        ),
        (
            Entry0 { x: "6A", ..VALID },
            "not a descriptor",
            RefusalKind::Malformed,
        ),
        (
            Entry0 {
                width: "000",
                ..VALID
            },
            "0 bits wide",
            RefusalKind::Malformed,
        ),
        (
            Entry0 {
                width: "X",
                ..VALID
            },
            "not a number",
            RefusalKind::Malformed,
        ),
        (
            Entry0 {
                scale: ("*", "1"),
                ..VALID
            },
            "neither + nor -",
            RefusalKind::Malformed,
        ),
        (
            Entry0 {
                scale: ("-", "999"),
                ..VALID
            },
            "-128 to 127",
            RefusalKind::Unsupported,
        ),
        (
            Entry0 {
                unit: "CCITT IA5",
                width: "12",
                ..VALID
            },
            "whole number of characters",
            RefusalKind::Malformed,
        ),
    ];
    for (entry, says, kind) in cases {
        let reader = open(&[tables_message(&[entry], &[]), data_message()]);
        let refusal = reader.message(0).unwrap().refusal().expect("refused");
        assert_eq!(refusal.kind(), kind, "{}", refusal.reason());
        assert!(refusal.reason().contains(says), "{}", refusal.reason());
        let data = reader.message(1).unwrap();
        assert_eq!(data.file_tables(), Some(0..=0));
        let refusal = data.refusal().expect("refused");
        assert!(
            refusal.reason().contains("tables message 0 can't be read"),
            "{}",
            refusal.reason()
        );
    }
    // A member that isn't a descriptor.
    let reader = open(&[
        tables_message(&[], &[("363001", &["06300X"])]),
        data_message(),
    ]);
    assert!(reader.message(0).unwrap().refusal().is_some());
    // An entry defined twice, differently.
    let wider = Entry0 {
        width: "20",
        ..VALID
    };
    let reader = open(&[
        tables_message(&[VALID], &[]),
        tables_message(&[wider], &[]),
        data_message(),
    ]);
    let refusal = reader.message(1).unwrap().refusal().expect("refused");
    assert!(
        refusal
            .reason()
            .contains("again, differently from in tables message 0"),
        "{}",
        refusal.reason()
    );
    let data = reader.message(2).unwrap();
    assert_eq!(data.file_tables(), Some(0..=1));
    assert!(
        data.refusal()
            .expect("refused")
            .reason()
            .contains("tables message 1 can't be read")
    );
    // A refused message between two that read: the run is still incomplete,
    // so its data isn't read with the entries the others gave.
    let reader = open(&[
        tables_message(&[VALID], &[]),
        tables_message(&[wider], &[]),
        tables_message(&[VALID], &[]),
        data_message(),
    ]);
    let data = reader.message(3).unwrap();
    assert_eq!(data.file_tables(), Some(0..=2));
    assert!(data.refusal().is_some());
    // Within one message, differently, is refused; the same way twice is
    // one definition.
    let reader = open(&[tables_message(&[VALID, wider], &[]), data_message()]);
    let refusal = reader.message(0).unwrap().refusal().expect("refused");
    assert!(
        refusal.reason().contains("earlier in the same message"),
        "{}",
        refusal.reason()
    );
    let reader = open(&[tables_message(&[VALID, VALID], &[]), data_message()]);
    assert_eq!(reader.message(0).unwrap().refusal(), None);
    assert!((number(&reader, 1) - 113.4).abs() < 1e-9);
}

/// An empty Table D entry expands to nothing, in place of the master
/// table's, as BUFRLIB stores it: NCEP's tables list 3 03 051 and 3 03 054
/// so.
#[test]
fn an_empty_tables_sequence_expands_to_nothing() {
    let reader = open(&[
        tables_message(&[VALID], &[("301001", &[])]),
        message(
            7,
            3,
            0,
            2,
            &[301001, 63000],
            1,
            &Bits::default().put(1234, 16),
        ),
    ]);
    assert_eq!(reader.message(1).unwrap().refusal(), None);
    let values = entries(&reader, 1, 0);
    assert_eq!(values.len(), 1);
    assert_eq!(values[0].descriptor(), d(63000));
    assert!((number(&reader, 1) - 113.4).abs() < 1e-9);
}

/// Only NCEP's replication sequences, 3 60 001 to 3 60 004, a delayed
/// replication and its factor alone, repeat what follows them, and only one
/// level up. A fixed replication at the end of a sequence, or one that
/// would have to reach two levels up, is the table's fault.
#[test]
fn only_nceps_replication_sequences_reach_one_level_past_themselves() {
    // A fixed replication ending a sequence, even one of 3 60 001 to 004.
    for sequence in ["363001", "360001"] {
        let tables = tables_message(&[VALID], &[(sequence, &["063000", "101002"])]);
        let number = sequence.parse().unwrap();
        let data = message(7, 3, 0, 2, &[number, 63000], 1, &Bits::default());
        let reader = open(&[tables, data]);
        let refusal = reader.message(1).unwrap().refusal().expect("refused");
        assert_eq!(refusal.kind(), RefusalKind::Unsupported);
        assert_eq!(refusal.descriptor(), Some(d(number)));
    }
    // A delayed replication and its factor ending a sequence that isn't
    // 3 60 001 to 3 60 004.
    let tables = tables_message(&[VALID], &[("363001", &["101000", "031001"])]);
    let data = message(7, 3, 0, 2, &[363001, 63000], 1, &Bits::default());
    let reader = open(&[tables, data]);
    let refusal = reader.message(1).unwrap().refusal().expect("refused");
    assert_eq!(refusal.descriptor(), Some(d(363001)));
    // 3 60 002 ending 3 63 001, which ends 3 63 002: what follows is two
    // levels up.
    let tables = tables_message(
        &[VALID],
        &[
            ("360002", &["101000", "031001"]),
            ("363001", &["063000", "360002"]),
            ("363002", &["363001"]),
        ],
    );
    let data = message(7, 3, 0, 2, &[363002, 63000], 1, &Bits::default());
    let reader = open(&[tables, data]);
    let refusal = reader.message(1).unwrap().refusal().expect("refused");
    assert_eq!(refusal.kind(), RefusalKind::Unsupported);
    assert!(
        refusal.reason().contains("only 0 follow it"),
        "{}",
        refusal.reason()
    );
}

/// A tables message whose subsets visit more than this reader's limit is
/// refused, and opening a file of them stops at the scan's budget: a
/// 119-byte message of 65535 subsets, each of nested replications.
#[test]
fn a_tables_message_that_visits_too_much_is_refused_and_the_scan_is_bounded() {
    let hostile = message(
        7,
        3,
        1,
        11,
        &[104007, 103255, 102255, 201129, 201000, 31001, 30],
        65535,
        &Bits::default().put(0, 64),
    );
    let one = open(std::slice::from_ref(&hostile));
    let refusal = one.message(0).unwrap().refusal().expect("refused");
    assert_eq!(refusal.kind(), RefusalKind::Unsupported);
    assert!(
        refusal.reason().contains(&format!(
            "more than {MAX_TABLES_MESSAGE_DESCRIPTORS} descriptors in all"
        )),
        "{}",
        refusal.reason()
    );
    // Each takes the most a tables message may, so the scan's budget runs
    // out after a known number of them.
    let fits = usize::try_from(MAX_SCAN_DESCRIPTORS / MAX_TABLES_MESSAGE_DESCRIPTORS).unwrap();
    let many = open(&vec![hostile; fits + 2]);
    let scan = format!("more than {MAX_SCAN_DESCRIPTORS} descriptor visits");
    // Each spends no more than a tables message's limit, since the
    // replication that would pass it is refused before it repeats, so all
    // `fits` are refused at that limit, and the scan's limit refuses the
    // ones after them.
    for index in 0..fits + 2 {
        let reason = many
            .message(index)
            .unwrap()
            .refusal()
            .expect("refused")
            .reason();
        assert_eq!(reason.contains(&scan), index >= fits, "{index}: {reason}");
    }
}

/// A file's tables can define a sequence that expands to far more than its
/// size: here 3 63 000 to 3 63 017 each name the next twice, 2^18 elements
/// in all. Opening a file of messages that each use it with a different
/// list stops at the scan's budget.
#[test]
fn a_sequence_tree_in_a_files_tables_is_bounded_by_the_scan() {
    let names: Vec<String> = (0..=18).map(|k| format!("3630{k:02}")).collect();
    let mut sequences: Vec<(&str, Vec<&str>)> = (0..18)
        .map(|k| (names[k].as_str(), vec![names[k + 1].as_str(); 2]))
        .collect();
    sequences.push((names[18].as_str(), vec!["063000"]));
    let sequences: Vec<(&str, &[&str])> =
        sequences.iter().map(|(n, m)| (*n, m.as_slice())).collect();
    let mut parts = vec![tables_message(&[VALID], &sequences)];
    // Each walk visits about 2^19 descriptors.
    let messages = usize::try_from(MAX_SCAN_DESCRIPTORS >> 19).unwrap() + 2;
    for extra in 0..messages {
        let mut list = vec![363000];
        list.extend(std::iter::repeat_n(63000, extra));
        parts.push(message(7, 3, 0, 2, &list, 1, &Bits::default()));
    }
    let reader = open(&parts);
    assert_eq!(reader.message(1).unwrap().refusal(), None);
    let last = reader
        .message(messages)
        .unwrap()
        .refusal()
        .expect("refused");
    assert!(
        last.reason().contains(&format!(
            "more than {MAX_SCAN_DESCRIPTORS} descriptor visits"
        )),
        "{}",
        last.reason()
    );
}

/// A local descriptor from a center or version this reader has no table for
/// is refused, naming the center and the local table version.
#[test]
fn a_local_table_this_reader_lacks_is_named() {
    let cases = [(78, 0, 9), (78, 999, 8), (254, 0, 1), (7, 0, 0)];
    // One file of them all, whose messages share one descriptor list: each
    // is still named for its own center and version.
    let all: Vec<_> = cases
        .iter()
        .map(|&(centre, sub_centre, version)| {
            message(
                centre,
                sub_centre,
                version,
                0,
                &[20237],
                1,
                &Bits::default().put(0, 18),
            )
        })
        .collect();
    // DWD's version 8 defines 0 20 237: the same list, read first with that
    // table, reads, and doesn't answer for the messages after it.
    let dwd = message(78, 0, 8, 0, &[20237], 1, &Bits::default().put(0, 18));
    let together = open(&[std::slice::from_ref(&dwd), &all].concat());
    assert_eq!(together.message(0).unwrap().refusal(), None);
    for (index, (centre, sub_centre, version)) in cases.into_iter().enumerate() {
        let refusal = together.message(index + 1).unwrap().refusal().unwrap();
        let expected =
            format!("no local table version {version} of center {centre}, sub-center {sub_centre}");
        assert!(refusal.reason().contains(&expected), "{}", refusal.reason());
    }
    for (centre, sub_centre, version) in cases {
        let bytes = message(
            centre,
            sub_centre,
            version,
            0,
            &[20237],
            1,
            &Bits::default().put(0, 18),
        );
        let reader = open(&[bytes]);
        let refusal = reader.message(0).unwrap().refusal().expect("refused");
        assert_eq!(refusal.kind(), RefusalKind::Unsupported);
        assert_eq!(refusal.descriptor(), Some(d(20237)));
        let expected =
            format!("no local table version {version} of center {centre}, sub-center {sub_centre}");
        assert!(refusal.reason().contains(&expected), "{}", refusal.reason());
    }
    // DWD's own key reads.
    let bytes = message(78, 0, 8, 0, &[20237], 1, &Bits::default().put(5000, 18));
    let reader = open(&[bytes]);
    assert_eq!(reader.message(0).unwrap().refusal(), None);
    assert_eq!(entries(&reader, 0, 0)[0].value(), &Value::Number(5000.0));
}

/// A tables message's own list reads with the bundled tables alone, so it
/// costs what its length does, and it is expanded with a budget of its own
/// even when a data message has spent the whole file's: it still lists.
#[test]
fn a_tables_messages_list_expands_after_the_budget_is_spent() {
    let reader = open(&[
        empty_sequence_tree(),
        message(7, 3, 0, 2, &[363000], 1, &Bits::default()),
    ]);
    assert_eq!(reader.message(0).unwrap().refusal(), None);
    let listed = reader.message(1).unwrap().refusal().expect("refused");
    assert!(
        listed.reason().contains(&format!(
            "more than {MAX_SCAN_DESCRIPTORS} descriptor visits"
        )),
        "{}",
        listed.reason()
    );
    let expansion = reader.expanded_descriptors(0).unwrap();
    assert!(!expansion.nodes().is_empty());
    assert!(reader.subset(0, 0).is_ok());
}

/// Messages of different centers that share a list share its expansion,
/// and a refusal of it still names each message's own local table.
#[test]
fn a_shared_lists_refusal_names_each_local_table() {
    let cases = [(78, 0, 9), (78, 999, 8), (254, 0, 1)];
    let parts: Vec<_> = cases
        .iter()
        .map(|&(centre, sub_centre, version)| {
            message(
                centre,
                sub_centre,
                version,
                0,
                &[363255],
                1,
                &Bits::default(),
            )
        })
        .collect();
    let reader = open(&parts);
    for (index, (centre, sub_centre, version)) in cases.into_iter().enumerate() {
        let error = reader.expanded_descriptors(index).unwrap_err().to_string();
        let expected =
            format!("no local table version {version} of center {centre}, sub-center {sub_centre}");
        assert!(error.contains(&expected), "{error}");
        assert!(
            error.contains("363255") || error.contains("3 63 255"),
            "{error}"
        );
    }
}

// ---- empty sequences under replication (#2243) -----------------------------

/// `message`, with section 3's compressed flag set.
fn compressed(mut bytes: Vec<u8>) -> Vec<u8> {
    // Sections 0 (8 octets) and 1 (22), then section 3's length, its
    // reserved octet and the subset count: the flags are octet 36.
    assert_eq!(bytes[36], 0x80);
    bytes[36] = 0xC0;
    bytes
}

/// `read()`, which must take under a second: a count of empty repetitions
/// is refused before anything is repeated, not after.
fn at_once<T>(what: &str, read: impl FnOnce() -> T) -> T {
    let start = Instant::now();
    let out = read();
    let took = start.elapsed();
    assert!(took < Duration::from_secs(1), "{what} took {took:?}");
    out
}

/// An error past one subset's limit, which names it.
fn past_the_subset_limit(what: &str, error: &FieldglassError) {
    assert!(
        matches!(error.kind(), FieldglassError::UnsupportedSection(_)),
        "{what}: {error:?}"
    );
    assert!(
        error
            .to_string()
            .contains(&MAX_SUBSET_DESCRIPTORS.to_string()),
        "{what}: {error}"
    );
}

/// 3 63 000 to 3 63 029 each naming the next four times, and 3 63 030 with
/// no members: 3 63 000 alone takes 4^30 visits to expand, and holds
/// nothing.
fn empty_sequence_tree() -> Vec<u8> {
    let names: Vec<String> = (0..=30).map(|k| format!("3630{k:02}")).collect();
    let mut sequences: Vec<(&str, Vec<&str>)> = (0..30)
        .map(|k| (names[k].as_str(), vec![names[k + 1].as_str(); 4]))
        .collect();
    sequences.push((names[30].as_str(), vec![]));
    let sequences: Vec<(&str, &[&str])> =
        sequences.iter().map(|(n, m)| (*n, m.as_slice())).collect();
    tables_message(&[VALID], &sequences)
}

/// A file's tables may define a Table D sequence with no members, as NCEP's
/// do, and a replication of it repeats nothing. In a compressed message a
/// delayed replication count is the local reference value plus an
/// increment of up to 63 bits, so one subset can ask for 2^63 repetitions.
/// Each repetition counts as a visit, and a count past one subset's limit
/// is refused before the first, for every factor.
#[test]
fn a_compressed_count_of_empty_repetitions_is_refused_at_once() {
    let tables = tables_message(&[VALID], &[("363001", &[])]);
    for (factor, width) in [(31000, 1), (31001, 8), (31002, 16), (31011, 8), (31012, 16)] {
        // R0 = 0, NBINC = 63, and one increment of 63 bits, all ones.
        let bits = Bits::default()
            .put(0, width)
            .put(63, 6)
            .put(u64::MAX >> 1, 63);
        let data = compressed(message(7, 3, 0, 2, &[101000, factor, 363001], 1, &bits));
        let reader = open(&[tables.clone(), data]);
        assert_eq!(reader.message(1).unwrap().refusal(), None, "{factor}");
        let error = at_once("the subset", || reader.subset(1, 0)).unwrap_err();
        past_the_subset_limit(&format!("factor {factor}"), &error);
    }
}

/// Uncompressed, nested delayed repetitions of an empty sequence: 65535 x
/// 65535 repetitions from four octets, each repetition a vector of its own,
/// about 100 GB. Each repetition counts as a visit, and the outer one is
/// refused before it copies anything.
#[test]
fn nested_delayed_repetitions_of_an_empty_sequence_are_refused_before_they_copy() {
    let tables = tables_message(&[VALID], &[("363001", &[])]);
    let bits = Bits::default().put(0xFFFF, 16).put(0xFFFF, 16);
    let data = message(
        7,
        3,
        0,
        2,
        &[103000, 31012, 101000, 31012, 363001],
        1,
        &bits,
    );
    let reader = open(&[tables, data]);
    assert_eq!(reader.message(1).unwrap().refusal(), None);
    let error = at_once("the subset", || reader.subset(1, 0)).unwrap_err();
    past_the_subset_limit("nested repetition", &error);
}

/// Nested delayed replications of an empty sequence read a factor for each
/// outer repetition, so the data runs out after 17 of them. Counted as
/// nothing, the inner repetitions would run on to that parse error, 65535
/// for each. Counted as a visit each, they pass one subset's limit first.
#[test]
fn nested_delayed_replications_of_an_empty_sequence_count_each_repetition() {
    let tables = tables_message(&[VALID], &[("363001", &[])]);
    let mut bits = Bits::default();
    for _ in 0..17 {
        bits = bits.put(0xFFFF, 16);
    }
    let data = message(
        7,
        3,
        0,
        2,
        &[103000, 31002, 101000, 31002, 363001],
        1,
        &bits,
    );
    let reader = open(&[tables, data]);
    assert_eq!(reader.message(1).unwrap().refusal(), None);
    let error = at_once("the subset", || reader.subset(1, 0)).unwrap_err();
    past_the_subset_limit("nested replication", &error);
}

/// Fixed replications of an empty sequence count each repetition too:
/// 255 x 255 x 255 is past one subset's limit. One level reads, as 255
/// repetitions of nothing.
#[test]
fn fixed_replications_of_an_empty_sequence_count_each_repetition() {
    let tables = tables_message(&[VALID], &[("363001", &[])]);
    let data = message(
        7,
        3,
        0,
        2,
        &[103255, 102255, 101255, 363001],
        1,
        &Bits::default(),
    );
    let reader = open(&[tables.clone(), data]);
    assert_eq!(reader.message(1).unwrap().refusal(), None);
    let error = at_once("the subset", || reader.subset(1, 0)).unwrap_err();
    past_the_subset_limit("fixed replication", &error);

    let data = message(
        7,
        3,
        0,
        2,
        &[101255, 363001, 63000],
        1,
        &Bits::default().put(1234, 16),
    );
    let reader = open(&[tables, data]);
    let subset = reader.subset(1, 0).unwrap();
    let Entry::Replication(replication) = &subset.entries()[0] else {
        panic!("{:?}", subset.entries()[0]);
    };
    assert_eq!(replication.repetitions().len(), 255);
    assert!(replication.repetitions().iter().all(Vec::is_empty));
    assert!((number(&reader, 1) - 113.4).abs() < 1e-9);
}

/// The scan refuses a message that names the tree of
/// [`empty_sequence_tree`] at its budget, and `expanded_descriptors`
/// returns that refusal at once rather than expanding it again.
#[test]
fn expanded_descriptors_returns_the_scans_refusal_at_once() {
    let reader = open(&[
        empty_sequence_tree(),
        message(7, 3, 0, 2, &[363000], 1, &Bits::default()),
    ]);
    let listed = reader.message(1).unwrap().refusal().expect("refused");
    let scan = format!("more than {MAX_SCAN_DESCRIPTORS} descriptor visits");
    assert!(listed.reason().contains(&scan), "{}", listed.reason());
    let error = at_once("expanded_descriptors", || reader.expanded_descriptors(1)).unwrap_err();
    assert!(
        matches!(error.kind(), FieldglassError::UnsupportedSection(_)),
        "{error:?}"
    );
    assert!(error.to_string().contains(&scan), "{error}");
    let error = at_once("the subset", || reader.subset(1, 0)).unwrap_err();
    assert!(error.to_string().contains(&scan), "{error}");
}

/// A message refused before the scan expands it, here because a tables
/// message of its run can't be read, still has a list `expanded_descriptors`
/// expands: the same tree. It spends what the scan left of the file's
/// budget, and past it returns the message's refusal.
#[test]
fn expanded_descriptors_is_bounded_when_the_scan_did_not_expand() {
    let mut broken = tables_message(&[VALID], &[]);
    let end = broken.len() - 1;
    broken[end] = b'8';
    let reader = open(&[
        empty_sequence_tree(),
        broken,
        tables_message(&[VALID], &[]),
        message(7, 3, 0, 2, &[363000], 1, &Bits::default()),
    ]);
    let data = reader.message(3).unwrap();
    assert_eq!(data.file_tables(), Some(0..=2));
    let listed = data.refusal().expect("refused").reason();
    assert!(
        listed.contains("tables message 1 can't be read"),
        "{listed}"
    );
    let error = reader.expanded_descriptors(3).unwrap_err();
    assert!(
        error.to_string().contains("tables message 1 can't be read"),
        "{error}"
    );
}

// ---- one expansion per distinct list (#2289) --------------------------------

/// 3 63 000 to 3 63 010 each naming the next four times, and 3 63 011 with
/// no members: 3 63 000 takes about 5.6 million visits to expand, well
/// inside the scan's budget, and holds nothing.
fn costly_empty_sequence() -> Vec<u8> {
    let names: Vec<String> = (0..=11).map(|k| format!("3630{k:02}")).collect();
    let mut sequences: Vec<(&str, Vec<&str>)> = (0..11)
        .map(|k| (names[k].as_str(), vec![names[k + 1].as_str(); 4]))
        .collect();
    sequences.push((names[11].as_str(), vec![]));
    let sequences: Vec<(&str, &[&str])> =
        sequences.iter().map(|(n, m)| (*n, m.as_slice())).collect();
    tables_message(&[VALID], &sequences)
}

/// How many messages the tests below give one list.
const SHARING: usize = 20;

/// `SHARING` messages name two lists that are costly to expand, together
/// two thirds of the scan's budget. The scan expands each once, and every
/// later read of every message shares one expansion of its list: listing,
/// reading every subset, and reading one subset each cost about one
/// expansion of each in all, not one per message per call. Each list is
/// expanded again within a budget of its own, not what the scan left,
/// which is less than one of them costs.
#[test]
fn messages_sharing_a_costly_list_expand_it_once() {
    let mut parts = vec![costly_empty_sequence()];
    for index in 0..SHARING {
        let (list, bits): (&[u32], _) = if index % 2 == 0 {
            (&[363000, 63000], Bits::default().put(1234, 16))
        } else {
            (
                &[363000, 63000, 63000],
                Bits::default().put(1234, 16).put(1234, 16),
            )
        };
        parts.push(message(7, 3, 0, 2, list, 1, &bits));
    }
    let bytes = parts.concat();
    let start = Instant::now();
    let reader = BufrReader::from_bytes(bytes).unwrap();
    let open = start.elapsed();
    assert!(reader.messages().iter().all(|m| m.refusal().is_none()));

    let start = Instant::now();
    for index in 1..=SHARING {
        let expansion = reader.expanded_descriptors(index).unwrap();
        let elements = 1 + (index + 1) % 2;
        assert_eq!(expansion.nodes().len(), elements, "message {index}");
        let mut read = 0;
        reader
            .each_subset(index, |_, subset| {
                assert_eq!(subset.entries().len(), elements);
                read += 1;
                std::ops::ControlFlow::Continue(())
            })
            .unwrap();
        assert_eq!(read, 1);
        assert!((number(&reader, index) - 113.4).abs() < 1e-9);
    }
    let reads = start.elapsed();
    // Master expanded the list again on each of the 3 x SHARING calls.
    assert!(
        reads < open * 4,
        "the reads took {reads:?}, opening {open:?}"
    );
}

/// 3 62 000 to 3 62 009 each naming the next four times and 3 62 010
/// naming 0 63 000, so 3 62 000 expands to 4^10 elements in about 2.4
/// million visits and 3 62 001 to 4^9; and the chain of
/// `costly_empty_sequence`, 3 63 000 to 3 63 011, which holds nothing.
fn two_chains() -> Vec<u8> {
    let mut names: Vec<String> = (0..=10).map(|k| format!("3620{k:02}")).collect();
    let mut sequences: Vec<(String, Vec<String>)> = (0..10)
        .map(|k| (names[k].clone(), vec![names[k + 1].clone(); 4]))
        .collect();
    sequences.push((names[10].clone(), vec!["063000".to_owned()]));
    names = (0..=11).map(|k| format!("3630{k:02}")).collect();
    sequences.extend((0..11).map(|k| (names[k].clone(), vec![names[k + 1].clone(); 4])));
    sequences.push((names[11].clone(), vec![]));
    let sequences: Vec<(&str, Vec<&str>)> = sequences
        .iter()
        .map(|(n, m)| (n.as_str(), m.iter().map(String::as_str).collect()))
        .collect();
    let sequences: Vec<(&str, &[&str])> =
        sequences.iter().map(|(n, m)| (*n, m.as_slice())).collect();
    tables_message(&[VALID], &sequences)
}

/// `SHARING` messages naming `list`, after `before`, take under four times
/// opening the file to list, read twice through after `before` is: a list
/// read again doesn't push out one worth more.
fn listing_costs_about_one_expansion(before: &[&[u32]], list: &[u32], nodes: usize) {
    let mut parts = vec![two_chains()];
    for list in before {
        parts.push(message(7, 3, 0, 2, list, 1, &Bits::default()));
    }
    for _ in 0..SHARING {
        parts.push(message(7, 3, 0, 2, list, 1, &Bits::default()));
    }
    let start = Instant::now();
    let reader = BufrReader::from_bytes(parts.concat()).unwrap();
    let open = start.elapsed();
    assert!(reader.messages().iter().all(|m| m.refusal().is_none()));
    let start = Instant::now();
    for _ in 0..2 {
        for index in 1..=before.len() {
            drop(reader.expanded_descriptors(index).unwrap());
        }
        for index in 1 + before.len()..parts.len() {
            assert_eq!(
                reader.expanded_descriptors(index).unwrap().nodes().len(),
                nodes
            );
        }
    }
    let reads = start.elapsed();
    assert!(
        reads < open * 4,
        "the reads took {reads:?}, opening {open:?}"
    );
}

/// A large list that costs about 13 visits a node, after one of 4^10
/// elements has been read, is still kept: what a reader keeps holds both.
#[test]
fn a_large_list_costly_for_its_size_is_kept_after_another() {
    listing_costs_about_one_expansion(&[&[362000]], &[363000, 363000, 362000], 1 << 20);
}

/// When lists that cost little for their size have filled what a reader
/// keeps, a list that costs more for its size takes the place of one of
/// them.
#[test]
fn a_costly_list_takes_the_place_of_a_cheap_one() {
    listing_costs_about_one_expansion(
        &[&[362000], &[362001, 362001, 362001, 63000]],
        &[363000, 363000, 362001],
        1 << 18,
    );
}

/// A list that is costly for its size is kept beside a large one: here
/// one of 4^10 elements is read first, and the costly list of
/// `costly_empty_sequence` still costs one expansion for all the messages
/// that name it.
#[test]
fn a_costly_small_list_is_kept_after_large_ones_fill_the_cache() {
    let mut parts = vec![
        two_chains(),
        message(7, 3, 0, 2, &[362000], 1, &Bits::default()),
    ];
    for _ in 0..SHARING {
        parts.push(message(
            7,
            3,
            0,
            2,
            &[363000, 63000],
            1,
            &Bits::default().put(1234, 16),
        ));
    }
    let start = Instant::now();
    let reader = BufrReader::from_bytes(parts.concat()).unwrap();
    let open = start.elapsed();
    assert!(reader.messages().iter().all(|m| m.refusal().is_none()));
    let start = Instant::now();
    let large = reader.expanded_descriptors(1).unwrap();
    assert_eq!(large.nodes().len(), 1 << 20);
    drop(large);
    for index in 2..2 + SHARING {
        assert_eq!(reader.expanded_descriptors(index).unwrap().nodes().len(), 1);
        assert!((number(&reader, index) - 113.4).abs() < 1e-9);
    }
    let reads = start.elapsed();
    assert!(
        reads < open * 4,
        "the reads took {reads:?}, opening {open:?}"
    );
}

/// Messages a hostile list puts past the file's budget are refused once,
/// by the scan, and every read of each returns that refusal at once.
#[test]
fn messages_sharing_a_list_past_the_budget_are_refused_at_once() {
    let mut parts = vec![empty_sequence_tree()];
    for _ in 0..SHARING {
        parts.push(message(7, 3, 0, 2, &[363000], 1, &Bits::default()));
    }
    let reader = open(&parts);
    let scan = format!(
        "opening the file takes more than {MAX_SCAN_DESCRIPTORS} descriptor visits to expand its descriptor lists and read its tables messages, this reader's limit"
    );
    at_once("every read", || {
        for index in 1..=SHARING {
            let listed = reader.message(index).unwrap().refusal().expect("refused");
            assert_eq!(listed.reason(), scan);
            let error = reader.expanded_descriptors(index).unwrap_err();
            assert!(error.to_string().contains(&scan), "{error}");
            let error = reader.subset(index, 0).unwrap_err();
            assert!(error.to_string().contains(&scan), "{error}");
        }
    });
}

/// Messages the scan didn't expand, because a tables message of their run
/// can't be read, share what the scan left of the file's budget: the first
/// `expanded_descriptors` of a hostile list spends it and returns the
/// message's refusal, and every later call returns it at once, for that
/// list and for the other lists, each the hostile one and a few elements
/// more.
#[test]
fn messages_the_scan_did_not_expand_share_what_it_left() {
    let mut broken = tables_message(&[VALID], &[]);
    let end = broken.len() - 1;
    broken[end] = b'8';
    let mut parts = vec![empty_sequence_tree(), broken, tables_message(&[VALID], &[])];
    for index in 0..SHARING {
        let mut list = vec![363000];
        list.extend(std::iter::repeat_n(63000, index / 2));
        parts.push(message(7, 3, 0, 2, &list, 1, &Bits::default()));
    }
    let reader = open(&parts);
    let error = reader.expanded_descriptors(3).unwrap_err();
    assert!(
        error.to_string().contains("tables message 1 can't be read"),
        "{error}"
    );
    at_once("the later calls", || {
        for index in 3..3 + SHARING {
            let error = reader.expanded_descriptors(index).unwrap_err();
            assert!(
                error.to_string().contains("tables message 1 can't be read"),
                "{error}"
            );
        }
    });
}

/// The bytes of the fuzz seed `empty_sequence.bufr`, under both
/// `fuzz/corpus/scan` and `fuzz/corpus/decode`: a DX tables message
/// defining 3 63 001 with no members, then a compressed message counting
/// 2^63 repetitions of it, nested delayed repetitions of it, and a fixed
/// replication of it that reads.
fn empty_sequence_seed() -> Vec<u8> {
    let huge = Bits::default().put(0, 8).put(63, 6).put(u64::MAX >> 1, 63);
    [
        tables_message(&[VALID], &[("363001", &[])]),
        compressed(message(7, 3, 0, 2, &[101000, 31001, 363001], 1, &huge)),
        message(
            7,
            3,
            0,
            2,
            &[103000, 31012, 101000, 31012, 363001],
            1,
            &Bits::default().put(0xFFFF, 16).put(0xFFFF, 16),
        ),
        message(
            7,
            3,
            0,
            2,
            &[101255, 363001, 63000],
            1,
            &Bits::default().put(1234, 16),
        ),
    ]
    .concat()
}

/// The fuzz seed reads as the tests above say: the two hostile counts are
/// refused at once, and the fixed replication reads.
#[test]
fn the_empty_sequence_fuzz_seed_reads_bounded() {
    let reader = BufrReader::from_bytes(empty_sequence_seed()).unwrap();
    assert_eq!(reader.message_count(), 4);
    assert!(reader.messages().iter().all(|m| m.refusal().is_none()));
    for index in [1, 2] {
        let error = at_once("the subset", || reader.subset(index, 0)).unwrap_err();
        past_the_subset_limit(&format!("message {index}"), &error);
    }
    assert!((number(&reader, 3) - 113.4).abs() < 1e-9);
}

// ---- a tables message of no subsets is checked too (#2430) -----------------

/// Checks that message `index`, of no subsets, is refused with `wanted`, by
/// its listing and by every read of it.
fn refused_with_no_subsets(reader: &BufrReader, index: usize, wanted: &str) {
    let message = reader.message(index).unwrap();
    assert_eq!(message.description().unwrap().subset_count(), 0);
    let refusal = message.refusal().expect("refused");
    assert!(refusal.reason().contains(wanted), "{}", refusal.reason());
    let mut handed_over = 0;
    let each = reader
        .each_subset(index, |_, _| {
            handed_over += 1;
            std::ops::ControlFlow::Continue(())
        })
        .unwrap_err();
    assert_eq!(handed_over, 0);
    for error in [
        each,
        reader.subset(index, 0).unwrap_err(),
        reader.expanded_descriptors(index).unwrap_err(),
    ] {
        assert!(error.to_string().contains(wanted), "{error}");
    }
}

/// The bytes of the fuzz seed `dx_no_subsets.bufr`, under both
/// `fuzz/corpus/scan` and `fuzz/corpus/decode`, as the `scan` target found
/// and minimized them: a DX tables message of no subsets whose list ends
/// inside a replication. They are held here because `fuzz/` is not in the
/// published crate.
#[rustfmt::skip]
const DX_NO_SUBSETS_SEED: [u8; 76] = [
    0x42, 0x55, 0x46, 0x52, 0x00, 0x00, 0x4C, 0x03, 0x00, 0x00, 0x12, 0x00,
    0x03, 0x07, 0x00, 0x00, 0x0B, 0x01, 0x24, 0x01, 0x01, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x26, 0x00, 0x00, 0x00, 0x00, 0x37, 0x37, 0x37,
    0x37, 0x00, 0x00, 0x00, 0x30, 0x30, 0x30, 0x30, 0x30, 0x30, 0x30, 0x30,
    0x30, 0x30, 0x37, 0x37, 0x00, 0xC0, 0x03, 0x7F, 0x40, 0x41, 0x00, 0x1F,
    0x01, 0x00, 0x1E, 0x00, 0x00, 0x00, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x37, 0x37, 0x37, 0x37,
];

/// The input the `scan` fuzz target found is refused. It had no refusal.
#[test]
fn the_dx_no_subsets_fuzz_seed_is_refused() {
    let reader = BufrReader::from_bytes(DX_NO_SUBSETS_SEED.to_vec()).unwrap();
    assert_eq!(reader.message_count(), 1);
    refused_with_no_subsets(
        &reader,
        0,
        "replication 1 63 064 repeats the next 63 descriptors",
    );
    let refusal = reader.message(0).unwrap().refusal().unwrap();
    assert_eq!(refusal.kind(), RefusalKind::Malformed);
}

/// A refused tables message of no subsets defines nothing, so the run it
/// ends still applies, and the same list is refused each time it is met.
#[test]
fn a_refused_tables_message_of_no_subsets_leaves_its_run_whole() {
    let broken = message(7, 3, 1, 11, &[101000], 0, &Bits::default());
    let reader = open(&[
        tables_message(&[VALID], &[]),
        broken.clone(),
        data_message(),
        broken,
    ]);
    let wanted = "replication 1 01 000";
    refused_with_no_subsets(&reader, 1, wanted);
    refused_with_no_subsets(&reader, 3, wanted);
    assert_eq!(reader.message(2).unwrap().refusal(), None);
    assert_eq!(reader.message(2).unwrap().file_tables(), Some(0..=0));
    assert!((number(&reader, 2) - 113.4).abs() < 1e-9);
}

/// A list is checked once however many tables messages of no subsets carry
/// it: 400 checks of this one would be more visits than the checks are
/// allowed.
#[test]
fn repeated_tables_messages_of_no_subsets_spend_the_budget_once() {
    let long = message(7, 3, 1, 11, &[309052; 1000], 0, &Bits::default());
    let mut parts = vec![long; 400];
    parts.push(message(
        7,
        3,
        0,
        2,
        &[12101],
        1,
        &Bits::default().put(1, 16),
    ));
    let reader = open(&parts);
    assert!(reader.messages().iter().all(|m| m.refusal().is_none()));
}

/// The message NCEP ends a run with: DX tables, no subsets, the list its
/// tables messages use.
fn end_of_run() -> Vec<u8> {
    message(7, 3, 1, 11, &[101000, 31001, 300004], 0, &Bits::default())
}

/// A data message that spends the scan's budget leaves the tables message of
/// no subsets after it as it was: not refused, and its list expands.
#[test]
fn a_tables_message_of_no_subsets_lists_after_the_budget_is_spent() {
    let reader = open(&[
        empty_sequence_tree(),
        message(7, 3, 0, 2, &[363000], 1, &Bits::default()),
        end_of_run(),
    ]);
    assert!(reader.message(1).unwrap().refusal().is_some());
    assert_eq!(reader.message(2).unwrap().refusal(), None);
    assert!(!reader.expanded_descriptors(2).unwrap().nodes().is_empty());
    reader
        .each_subset(2, |_, _| std::ops::ControlFlow::Continue(()))
        .unwrap();
}

/// A tables message of no subsets reads with the bundled local table it
/// names, as its expansion does, and the same list under a center without
/// that table is refused, whichever comes first.
#[test]
fn a_tables_message_of_no_subsets_reads_with_its_local_table() {
    let dwd = message(78, 0, 8, 11, &[20237], 0, &Bits::default());
    let other = message(7, 3, 8, 11, &[20237], 0, &Bits::default());
    for (parts, has, lacks) in [([dwd.clone(), other.clone()], 0, 1), ([other, dwd], 1, 0)] {
        let reader = open(&parts);
        assert_eq!(reader.message(has).unwrap().refusal(), None);
        assert_eq!(reader.expanded_descriptors(has).unwrap().nodes().len(), 1);
        reader
            .each_subset(has, |_, _| std::ops::ControlFlow::Continue(()))
            .unwrap();
        refused_with_no_subsets_listing(&reader, lacks, "center 7, sub-center 3");
    }
}

/// The same list is checked for each master table version: 0 12 073 is in
/// version 13 and not in version 38.
#[test]
fn a_tables_message_of_no_subsets_reads_with_its_master_version() {
    let new = message(7, 3, 1, 11, &[12073], 0, &Bits::default());
    let mut old = new.clone();
    // Section 1's octet 14, after section 0: the master table version.
    assert_eq!(old[8 + 13], 38);
    old[8 + 13] = 13;
    for (parts, has, lacks) in [([old.clone(), new.clone()], 0, 1), ([new, old], 1, 0)] {
        let reader = open(&parts);
        assert_eq!(reader.message(has).unwrap().refusal(), None);
        refused_with_no_subsets_listing(&reader, lacks, "master table version 38");
    }
}

/// The checks of tables messages of no subsets have a limit of their own.
/// Past it a message is refused with that reason, its list still expands,
/// and the file's data messages are read as before.
#[test]
fn the_checks_of_tables_messages_of_no_subsets_are_bounded() {
    let mut parts: Vec<_> = (0..400)
        .map(|k| {
            let list = vec![309052; 1000 - k];
            message(7, 3, 1, 11, &list, 0, &Bits::default())
        })
        .collect();
    parts.push(message(
        7,
        3,
        0,
        2,
        &[12101],
        1,
        &Bits::default().put(1, 16),
    ));
    let reader = open(&parts);
    assert_eq!(reader.message(0).unwrap().refusal(), None);
    refused_with_no_subsets_listing(&reader, 399, "tables messages of no subsets");
    assert!(reader.expanded_descriptors(399).is_ok());
    assert_eq!(reader.message(400).unwrap().refusal(), None);
}

/// Message `index` is refused with `wanted`, and so is its subset read.
fn refused_with_no_subsets_listing(reader: &BufrReader, index: usize, wanted: &str) {
    let refusal = reader.message(index).unwrap().refusal().expect("refused");
    assert!(refusal.reason().contains(wanted), "{}", refusal.reason());
    let error = reader.subset(index, 0).unwrap_err().to_string();
    assert!(error.contains(wanted), "{error}");
}

// ---- a code, flag or class 31 element wider than 64 bits (#2246) -----------

/// Checks the message refusal and the subset read's error for an element a
/// file's tables make wider than the reader reads (#2246).
fn refused_as_too_wide(reader: &BufrReader, index: usize, element: u32, width: u32) {
    let wanted = format!("element {} is {width} bits wide", d(element));
    // The read first: before the fix, a debug build panicked here and a
    // release one read a wrong number.
    let error = reader.subset(index, 0).unwrap_err();
    assert!(error.to_string().contains(&wanted), "{error}");
    let refusal = reader.message(index).unwrap().refusal().unwrap();
    assert_eq!(
        refusal.kind(),
        RefusalKind::Unsupported,
        "{}",
        refusal.reason()
    );
    assert_eq!(refusal.descriptor(), Some(d(element)));
    assert!(refusal.reason().contains(&wanted), "{}", refusal.reason());
}

/// A code or flag table element of a file's tables more than 64 bits wide
/// is refused as unsupported, naming it, in a debug build (which panicked)
/// and a release one (which read a wrong number). 64 bits reads.
#[test]
fn a_files_code_or_flag_element_wider_than_64_bits_is_refused() {
    for unit in ["CODE TABLE", "FLAG TABLE"] {
        let entry = |width| Entry0 {
            unit,
            width,
            scale: ("+", "0"),
            reference: ("+", "0"),
            ..VALID
        };
        let bits = Bits::default().put(u64::MAX, 64).put(0, 36);
        let reader = open(&[
            tables_message(&[entry("100")], &[]),
            message(7, 3, 0, 2, &[63000], 1, &bits),
        ]);
        refused_as_too_wide(&reader, 1, 63000, 100);
        let reader = open(&[
            tables_message(&[entry("64")], &[]),
            message(7, 3, 0, 2, &[63000], 1, &Bits::default().put(5, 64)),
        ]);
        assert_eq!(reader.message(1).unwrap().refusal(), None);
        assert_eq!(number(&reader, 1), 5.0);
    }
}

/// A file may redefine a class 31 element, which operators don't widen.
/// More than 64 bits wide, it is refused as unsupported when it is read
/// as an element (0 31 031) and as a delayed replication factor (0 31 001).
#[test]
fn a_files_class_31_element_wider_than_64_bits_is_refused() {
    let class_31 = |y, width| Entry0 {
        x: "31",
        y,
        unit: "NUMERIC",
        width,
        scale: ("+", "0"),
        reference: ("+", "0"),
        ..VALID
    };
    let wide = Bits::default().put(1, 64).put(0, 36).put(1234, 16);
    for (descriptors, y, element) in [
        (&[31031, 63000][..], "031", 31031),
        (&[101000, 31001, 63000], "001", 31001),
    ] {
        let reader = open(&[
            tables_message(&[class_31(y, "100"), VALID], &[]),
            message(7, 3, 0, 2, descriptors, 1, &wide),
        ]);
        refused_as_too_wide(&reader, 1, element, 100);
    }
    // At 64 bits each reads.
    let reader = open(&[
        tables_message(&[class_31("031", "64"), class_31("001", "64"), VALID], &[]),
        message(
            7,
            3,
            0,
            2,
            &[31031, 101000, 31001, 63000],
            1,
            &Bits::default().put(0, 64).put(1, 64).put(1234, 16),
        ),
    ]);
    assert_eq!(reader.message(1).unwrap().refusal(), None);
    let subset = reader.subset(1, 0).unwrap();
    let mut values = Vec::new();
    flatten(subset.entries(), &mut values);
    let values: Vec<_> = values
        .iter()
        .map(|e| (e.descriptor(), e.width(), e.value().clone()))
        .collect();
    assert_eq!(
        values,
        [
            (d(31031), 64, Value::Number(0.0)),
            (d(31001), 64, Value::Number(1.0)),
            (d(63000), 16, Value::Number(113.4)),
        ]
    );
}

/// The bytes of the fuzz seed `wide_element.bufr` (#2246), under both
/// `fuzz/corpus/scan` and `fuzz/corpus/decode`: a DX tables message
/// defining a code table element 0 63 000 and the class 31 elements 0 31 001
/// and 0 31 031 100 bits wide, then a message that reads each.
fn wide_element_seed() -> Vec<u8> {
    let wide = |x, y, unit| Entry0 {
        x,
        y,
        unit,
        width: "100",
        scale: ("+", "0"),
        reference: ("+", "0"),
        ..VALID
    };
    let bits = Bits::default().put(u64::MAX, 64).put(0, 36);
    [
        tables_message(
            &[
                wide("63", "000", "CODE TABLE"),
                wide("31", "001", "NUMERIC"),
                wide("31", "031", "NUMERIC"),
            ],
            &[],
        ),
        message(7, 3, 0, 2, &[63000], 1, &bits),
        message(7, 3, 0, 2, &[31031], 1, &bits),
        message(7, 3, 0, 2, &[101000, 31001, 31031], 1, &bits),
    ]
    .concat()
}

/// Each data message of the fuzz seed is refused. The test builds the seed
/// rather than reading the corpus copies, because `fuzz/` is not in the
/// published crate.
#[test]
fn the_wide_element_fuzz_seed_is_refused() {
    let seed = wide_element_seed();
    let reader = BufrReader::from_bytes(seed).unwrap();
    assert_eq!(reader.message_count(), 4);
    for (index, element) in [(1, 63000), (2, 31031), (3, 31001)] {
        refused_as_too_wide(&reader, index, element, 100);
    }
}

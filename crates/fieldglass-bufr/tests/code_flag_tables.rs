//! The generated code and flag tables, checked against the `wmo-im/BUFR4`
//! CSVs they were built from (#1993), through the oracle
//! `fixtures/wmo_bufr.ref.json`. Regenerate both with
//! `python3 tools/gen_wmo_bufr_tables.py`.
#![cfg(feature = "code-tables")]

use fieldglass_bufr::tables::{self, CodeEntry, CodeTable, Descriptor, Figure};

/// The lookup, keyed by the `FXXYYY` number the oracle writes.
fn code_table(number: u32) -> Option<CodeTable> {
    tables::code_table(Descriptor::from_fxxyyy(number).unwrap())
}
use serde_json::Value;

const ORACLE: &str = include_str!("fixtures/wmo_bufr.ref.json");

/// Every Table B descriptor: `X` 0 to 63, `Y` 0 to 255.
fn descriptors() -> impl Iterator<Item = u32> {
    (0..64).flat_map(|x| (0..256).map(move |y| x * 1000 + y))
}

/// A figure as the oracle writes it: kind, first, last.
fn parts(figure: Figure) -> (&'static str, u64, u64) {
    match figure {
        Figure::Code { first, last, .. } => ("code", first.into(), last.into()),
        Figure::Bits { first, last, .. } => ("bits", first.into(), last.into()),
        Figure::AllBits(bits) => ("all_bits", bits.into(), bits.into()),
        Figure::Heading => ("heading", 0, 0),
        other => panic!("a figure this test doesn't know: {other:?}"),
    }
}

fn assert_entry(descriptor: u32, shipped: &CodeEntry, row: &[Value]) {
    let expected = (
        row[0].as_str().unwrap(),
        row[1].as_u64().unwrap(),
        row[2].as_u64().unwrap(),
    );
    assert_eq!(parts(shipped.figure()), expected, "{descriptor:06}");
    assert_eq!(shipped.name(), row[3].as_str().unwrap(), "{descriptor:06}");
    let qualifiers: Vec<&str> = row[4]
        .as_array()
        .unwrap()
        .iter()
        .map(|q| q.as_str().unwrap())
        .collect();
    assert_eq!(
        shipped.qualifiers(),
        qualifiers.as_slice(),
        "{descriptor:06}"
    );
}

/// Every code and flag table, entry by entry and in order, as the CSVs give
/// it, and none for an element whose table WMO publishes elsewhere.
#[test]
fn every_code_and_flag_table_matches_the_csvs() {
    let oracle: Value = serde_json::from_str(ORACLE).expect("the oracle is JSON");
    let tables = oracle["code_flag"].as_object().unwrap();
    assert!(tables.len() > 500, "the oracle has few code tables");
    let elsewhere: Vec<&str> = oracle["code_flag_elsewhere"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d.as_str().unwrap())
        .collect();
    assert!(!elsewhere.is_empty());
    let mut entries = 0;
    for descriptor in descriptors() {
        let shipped = code_table(descriptor);
        let Some(rows) = tables.get(&format!("{descriptor:06}")) else {
            assert!(
                shipped.is_none(),
                "{descriptor:06} ships a table the CSVs lack"
            );
            continue;
        };
        let shipped = shipped.unwrap_or_else(|| panic!("{descriptor:06} has no table"));
        assert_eq!(shipped.descriptor().fxxyyy(), descriptor);
        let rows = rows.as_array().unwrap();
        assert_eq!(shipped.entries().len(), rows.len(), "{descriptor:06}");
        for (entry, row) in shipped.entries().iter().zip(rows) {
            assert_entry(descriptor, entry, row.as_array().unwrap());
            entries += 1;
        }
    }
    assert!(entries > 6000, "only {entries} entries checked");
    for descriptor in elsewhere {
        assert!(code_table(descriptor.parse().unwrap()).is_none());
    }
}

/// `for_code` answers every entry whose figure range holds the code, in
/// table order. 0 20 105 has two meanings per code, one under each heading.
#[test]
fn a_code_finds_every_entry_that_holds_it() {
    let station = code_table(2001).expect("0 02 001, type of station");
    let names: Vec<&str> = station.for_code(1).map(CodeEntry::name).collect();
    assert_eq!(names, ["Manned"]);
    assert_eq!(station.for_code(1000).count(), 0);

    let reserved = code_table(2024).expect("0 02 024");
    let names: Vec<&str> = reserved.for_code(9).map(CodeEntry::name).collect();
    assert_eq!(names, ["Reserved"]);

    let locusts = code_table(20105).expect("0 20 105");
    assert_eq!(locusts.for_code(3).count(), 2);

    // A flag table has no code figures to match.
    let flags = code_table(2002).expect("0 02 002, a flag table");
    assert_eq!(flags.for_code(1).count(), 0);
    assert!(
        flags
            .entries()
            .iter()
            .any(|e| e.figure() == Figure::AllBits(4))
    );
}

/// Every flag table entry the generator marks as giving both states or as a
/// key to several bits (#2754), which `ElementEntry::flag_meanings` lists
/// whether its bits are set or clear. The generator reads the mark from the
/// text ("0 = …", "0 if …", "if zero", "set to 0"); this holds the list, so
/// a regeneration that marks one more, or one fewer, fails here.
#[test]
fn the_entries_marked_as_giving_both_states_are_these() {
    use fieldglass_bufr::tables::FlagStates;
    let mut marked = Vec::new();
    for number in descriptors() {
        let Some(table) = code_table(number) else {
            continue;
        };
        for entry in table.entries() {
            let states = entry.states();
            if states != FlagStates::Set {
                let (_, first, last) = parts(entry.figure());
                assert_eq!(parts(entry.figure()).0, "bits", "{number}: {entry:?}");
                marked.push((number, first, last, states));
            }
        }
    }
    let both = |number, bit| (number, bit, bit, FlagStates::Both);
    let legend = |number, last| (number, 1, last, FlagStates::Legend);
    assert_eq!(
        marked,
        [
            both(21069, 9),
            both(21070, 19),
            both(21070, 20),
            legend(25045, 20),
            legend(25046, 4),
            legend(25047, 3),
            legend(25048, 15),
            legend(25049, 5),
            legend(25051, 6),
            both(25095, 1),
            both(25096, 1),
            both(25096, 2),
            both(25096, 3),
            both(25096, 4),
            both(31031, 1),
            legend(33052, 20),
            legend(33053, 20),
            both(33113, 1),
            both(40011, 2),
            both(40011, 3),
            both(40011, 4),
            both(40023, 1),
            both(40023, 2),
            both(40023, 3),
            both(40023, 4),
        ]
    );
}

/// 0 25 096 bit 2 says only what bit 2 means (#2770). BUFR4's cell for it
/// runs on the heading "Bits 3 and 4 indicate active 23.8 GHz channel(s):"
/// after two spaces. Left in bit 2's text, that heading took bit 2's state
/// in a flag cell ("...channel(s): 0"), as if it were bits 3 and 4's. The
/// generator splits it off into a heading row before bit 3, where BUFR4
/// puts its other headings.
#[test]
fn a_heading_for_later_bits_is_not_part_of_an_entry() {
    let radiometer = code_table(25096).expect("0 25 096, radiometer state flag");
    let rows: Vec<((&str, u64, u64), &str)> = radiometer
        .entries()
        .iter()
        .map(|e| (parts(e.figure()), e.name()))
        .collect();
    let bits = |bit| ("bits", bit, bit);
    assert_eq!(
        rows,
        [
            (bits(1), "Mode indicator (0 if mode 2, 1 if mode 1)"),
            (
                bits(2),
                "Mode 1 calibration sequence indicator (0 if normal data taking either mode 1 or 2, 1 if mode 1 calibration sequence)"
            ),
            (
                ("heading", 0, 0),
                "Bits 3 and 4 indicate active 23.8 GHz channel(s):"
            ),
            (bits(3), "Channel 2 (0 if on, 1 if off)"),
            (bits(4), "Channel 3 (0 if on, 1 if off)"),
            (("all_bits", 5, 5), "Missing value"),
        ]
    );
}

/// Every flag table entry whose text reads as a heading for other bits: it
/// ends in a colon, or names a bit after its own (#2770). The one left is
/// 0 33 113 bit 1, "General quality (0 if bits 2 to 11 are all 0, 1
/// otherwise)", which is bit 1's own meaning. The generator stops on any
/// other (`check_no_run_on_heading`); this holds the same list on the
/// shipped tables.
#[test]
fn no_flag_entry_carries_a_heading_for_other_bits() {
    let mut found = Vec::new();
    for number in descriptors() {
        let Some(table) = code_table(number) else {
            continue;
        };
        for entry in table.entries() {
            let ("bits", first, last) = parts(entry.figure()) else {
                continue;
            };
            let name = entry.name();
            let words: Vec<String> = name
                .split(|c: char| !c.is_alphanumeric())
                .map(str::to_lowercase)
                .collect();
            // A number in a "bit N", "bits N and M", "N to M" or "N, M" run.
            let mut later = false;
            let mut in_run = false;
            for word in &words {
                match word.as_str() {
                    "bit" | "bits" => in_run = true,
                    "and" | "to" | "" if in_run => {}
                    number if in_run && number.chars().all(|c| c.is_ascii_digit()) => {
                        later |= number.parse::<u64>().unwrap() > last;
                    }
                    _ => in_run = false,
                }
            }
            if later || name.trim_end().ends_with(':') {
                found.push((number, first, name));
            }
        }
    }
    assert_eq!(
        found,
        [(
            33113,
            1,
            "General quality (0 if bits 2 to 11 are all 0, 1 otherwise)"
        )]
    );
}

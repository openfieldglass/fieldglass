//! The reader over real files, checked against eccodes 2.34.1: the message
//! scan, sections 0 to 3, and the expanded descriptors (#1994).
//!
//! Each fixture's `.eccodes.ref.json` is written by
//! `tools/build_bufr_fixtures.py`. The fixtures are embedded, so the tests
//! run under wasm32 as well, which can't open a path.
#![cfg(feature = "wmo-tables")]

use fieldglass_bufr::{
    BufrReader, Descriptor, Expansion, Message, Node, RefusalKind, ReplicationCount, Year,
};
use serde_json::Value;

const FIXTURES: [(&str, &[u8], &str); 5] = [
    (
        "dwd_synop",
        include_bytes!("fixtures/dwd_synop.bufr"),
        include_str!("fixtures/dwd_synop.bufr.eccodes.ref.json"),
    ),
    (
        "dwd_temp",
        include_bytes!("fixtures/dwd_temp.bufr"),
        include_str!("fixtures/dwd_temp.bufr.eccodes.ref.json"),
    ),
    (
        "ecmwf_tc_tracks",
        include_bytes!("fixtures/ecmwf_tc_tracks.bufr"),
        include_str!("fixtures/ecmwf_tc_tracks.bufr.eccodes.ref.json"),
    ),
    (
        "ecmwf_tc_ensemble",
        include_bytes!("fixtures/ecmwf_tc_ensemble.bufr"),
        include_str!("fixtures/ecmwf_tc_ensemble.bufr.eccodes.ref.json"),
    ),
    (
        "edition3_structure",
        include_bytes!("fixtures/edition3_structure.bufr"),
        include_str!("fixtures/edition3_structure.bufr.eccodes.ref.json"),
    ),
];

fn number(value: &Value) -> u64 {
    value
        .as_u64()
        .unwrap_or_else(|| panic!("{value} is not a number"))
}

/// The expansion written out as eccodes' `expandedDescriptors` writes it, so
/// it can be compared with `bufr_dump -d`.
///
/// eccodes (`ExpandedDescriptors.cc`) leaves out the operators it applies to
/// the elements' definitions, 2 01, 2 02, 2 04, 2 06, 2 07 and 2 08, and keeps
/// the others. It writes a fixed replication out and drops its descriptor.
/// It keeps a delayed replication's descriptor and factor and its members
/// once, and rewrites the descriptor's code to `1 XX 000` with `XX` counting
/// the descriptors that follow the factor once written out. At 2.34.1 it does
/// so whatever the count: 70 is written `170000`, which is no descriptor,
/// since `XX` has six bits. Later releases keep the descriptor's own code
/// from 64 on (ECC-1958). The reader keeps the replication as the message
/// wrote it, `1 02 000`, with its members (`edition3_structure.bufr`, the
/// last replication).
fn eccodes_flat(nodes: &[Node], out: &mut Vec<u32>) {
    for node in nodes {
        match node {
            Node::Element(d) => out.push(d.fxxyyy()),
            Node::Operator(d) => {
                if !matches!(d.x(), 1 | 2 | 4 | 6 | 7 | 8) {
                    out.push(d.fxxyyy());
                }
            }
            Node::Replication(r) => match r.count() {
                ReplicationCount::Fixed(times) => {
                    for _ in 0..times {
                        eccodes_flat(r.members(), out);
                    }
                }
                ReplicationCount::Delayed(factor) => {
                    let mut inner = vec![factor.fxxyyy()];
                    eccodes_flat(r.members(), &mut inner);
                    let after_factor = inner.len() as u32 - 1;
                    out.push(100_000 + after_factor * 1000);
                    out.extend(inner);
                }
                _ => unreachable!("a replication count this test doesn't know"),
            },
            _ => unreachable!("a node this test doesn't know"),
        }
    }
}

fn flat(expansion: &Expansion) -> Vec<u32> {
    let mut out = Vec::new();
    eccodes_flat(expansion.nodes(), &mut out);
    out
}

/// Section 0 to 3 of `message` against the oracle's keys.
fn check_header(name: &str, message: &Message, oracle: &Value) {
    let at = format!("{name} message {}", message.index());
    let header = &oracle["header"];
    let edition = number(&header["edition"]) as u8;
    assert_eq!(message.offset(), number(&oracle["offset"]), "{at}: offset");
    assert_eq!(
        message.length(),
        Some(number(&oracle["totalLength"])),
        "{at}: length"
    );
    assert_eq!(message.edition(), Some(edition), "{at}: edition");
    let id = message.identification().expect("section 1");
    let pairs: [(&str, u64); 8] = [
        ("masterTableNumber", u64::from(id.master_table())),
        ("bufrHeaderCentre", u64::from(id.centre())),
        ("bufrHeaderSubCentre", u64::from(id.sub_centre())),
        ("updateSequenceNumber", u64::from(id.update_sequence())),
        ("dataCategory", u64::from(id.data_category())),
        ("dataSubCategory", u64::from(id.local_subcategory())),
        (
            "masterTablesVersionNumber",
            u64::from(id.master_table_version()),
        ),
        (
            "localTablesVersionNumber",
            u64::from(id.local_table_version()),
        ),
    ];
    for (key, ours) in pairs {
        assert_eq!(ours, number(&header[key]), "{at}: {key}");
    }
    assert_eq!(
        id.international_subcategory().map(u64::from),
        header.get("internationalDataSubCategory").map(number),
        "{at}: internationalDataSubCategory"
    );
    assert_eq!(
        id.has_local_section(),
        number(&oracle["section2Present"]) == 1,
        "{at}: section2Present"
    );
    assert_eq!(message.local_section().is_some(), id.has_local_section());
    let time = id.typical_time();
    match time.year() {
        Year::Full(year) => {
            assert_eq!(edition, 4);
            assert_eq!(u64::from(year), number(&header["typicalYear"]), "{at}");
        }
        Year::OfCentury(year) => {
            assert_eq!(edition, 3);
            assert_eq!(
                u64::from(year),
                number(&header["typicalYearOfCentury"]),
                "{at}"
            );
            // eccodes takes the 21st century for an edition 3 message.
            assert_eq!(
                2000 + u64::from(year),
                number(&header["typicalYear"]),
                "{at}"
            );
        }
        _ => unreachable!(),
    }
    let time_keys = [
        ("typicalMonth", time.month()),
        ("typicalDay", time.day()),
        ("typicalHour", time.hour()),
        ("typicalMinute", time.minute()),
    ];
    for (key, ours) in time_keys {
        assert_eq!(u64::from(ours), number(&header[key]), "{at}: {key}");
    }
    // Edition 3 has no seconds; eccodes reports 0 for them.
    assert_eq!(
        u64::from(time.second().unwrap_or(0)),
        number(&header["typicalSecond"]),
        "{at}: typicalSecond"
    );
    assert_eq!(time.second().is_some(), edition == 4);

    let description = message.description().expect("section 3");
    assert_eq!(
        u64::from(description.subset_count()),
        number(&header["numberOfSubsets"]),
        "{at}"
    );
    assert_eq!(
        description.observed(),
        number(&header["observedData"]) == 1,
        "{at}"
    );
    assert_eq!(
        description.compressed(),
        number(&header["compressedData"]) == 1,
        "{at}"
    );
    let unexpanded: Vec<u64> = description
        .descriptors()
        .expect("a whole message has its list")
        .iter()
        .map(|d| u64::from(d.fxxyyy()))
        .collect();
    // `bufr_dump -js` writes a list of one as the number alone.
    let expected: Vec<u64> = match &header["unexpandedDescriptors"] {
        Value::Array(list) => list.iter().map(number).collect(),
        one => vec![number(one)],
    };
    assert_eq!(unexpanded, expected, "{at}: unexpandedDescriptors");
}

/// Every real file is detected as BUFR as it is committed, DWD's SYNOP file
/// too, whose first `BUFR` is at byte 233 behind WMO bulletin headings
/// (#1998).
#[test]
fn every_fixture_is_detected_as_bufr_as_committed() {
    for (name, bytes, _) in FIXTURES {
        assert_eq!(
            fieldglass_core::detect_from_bytes(bytes),
            fieldglass_core::Format::Bufr,
            "{name}"
        );
    }
    let (_, synop, _) = FIXTURES[0];
    assert_eq!(synop.windows(4).position(|w| w == b"BUFR"), Some(233));
}

/// Every message of every fixture: the scan finds the messages eccodes
/// finds, at the same offsets, and sections 0 to 3 and the expanded
/// descriptors read as eccodes reads them.
#[test]
fn every_fixture_lists_and_expands_as_eccodes_does() {
    let mut messages = 0;
    for (name, bytes, oracle) in FIXTURES {
        let oracle: Value = serde_json::from_str(oracle).unwrap();
        assert_eq!(oracle["eccodes"], "2.34.1");
        let expected = oracle["messages"].as_array().unwrap();
        let reader = BufrReader::from_bytes(bytes.to_vec()).unwrap();
        assert_eq!(reader.message_count(), expected.len(), "{name}");
        for (message, oracle) in reader.messages().iter().zip(expected) {
            check_header(name, message, oracle);
            let expansion = reader.expanded_descriptors(message.index()).unwrap();
            let codes: Vec<u64> = oracle["expandedDescriptors"]
                .as_array()
                .unwrap()
                .iter()
                .map(number)
                .collect();
            assert!(!codes.is_empty());
            let ours: Vec<u64> = flat(&expansion).into_iter().map(u64::from).collect();
            assert_eq!(ours, codes, "{name} message {}", message.index());
            messages += 1;
        }
    }
    assert_eq!(messages, 21);
}

fn reader(name: &str) -> BufrReader {
    let (_, bytes, _) = FIXTURES.iter().find(|(n, _, _)| *n == name).unwrap();
    BufrReader::from_bytes(bytes.to_vec()).unwrap()
}

fn d(number: u32) -> Descriptor {
    Descriptor::from_fxxyyy(number).unwrap()
}

/// DWD's SYNOPs carry three DWD local descriptors, 0 20 237 to 239, with no
/// 2 06 before them, under DWD's local table version 8, which the reader
/// bundles: every message lists with no refusal. Under a local table
/// version it has no table for, every message lists with a refusal naming
/// the first, and still expands.
#[test]
fn the_dwd_synops_list_with_dwds_local_table() {
    let plain = reader("dwd_synop");
    assert_eq!(plain.message_count(), 7);
    let mut bytes = FIXTURES
        .iter()
        .find(|(n, _, _)| *n == "dwd_synop")
        .unwrap()
        .1
        .to_vec();
    for message in plain.messages() {
        assert_eq!(message.refusal(), None);
        let id = message.identification().unwrap();
        assert_eq!((id.centre(), id.local_table_version()), (78, 8));
        // Edition 4: section 1's octet 15 is the local table version.
        bytes[usize::try_from(message.offset()).unwrap() + 8 + 14] = 9;
    }
    let reader = BufrReader::from_bytes(bytes).unwrap();
    for message in reader.messages() {
        let refusal = message.refusal().expect("a refusal");
        assert_eq!(refusal.kind(), RefusalKind::Unsupported);
        assert_eq!(refusal.descriptor(), Some(d(20237)));
        assert!(
            refusal.reason().contains("local use"),
            "{}",
            refusal.reason()
        );
        assert!(
            refusal
                .reason()
                .contains("no local table version 9 of center 78, sub-center 0"),
            "{}",
            refusal.reason()
        );
        let id = message.identification().unwrap();
        assert_eq!(id.master_table_version_used(), Some(31));
        assert!(reader.expanded_descriptors(message.index()).is_ok());
        let error = message.refusal_error().unwrap();
        assert!(
            matches!(
                error.kind(),
                fieldglass_bufr::FieldglassError::UnsupportedSection(_)
            ),
            "{error}"
        );
        assert_eq!(
            error.location().unwrap().message_index,
            Some(message.index())
        );
    }
}

/// The radiosonde, the cyclone tracks and the hand-built message have
/// nothing in sections 0 to 3 that stops a decode.
#[test]
fn the_other_fixtures_list_with_no_refusal() {
    for name in [
        "dwd_temp",
        "ecmwf_tc_tracks",
        "ecmwf_tc_ensemble",
        "edition3_structure",
    ] {
        for message in reader(name).messages() {
            assert_eq!(message.refusal(), None, "{name} {}", message.index());
            assert!(message.data_section().is_some());
        }
    }
    let ensemble = reader("ecmwf_tc_ensemble");
    let description = ensemble.messages()[0].description().unwrap();
    assert!(description.compressed());
    assert_eq!(description.subset_count(), 3);
}

/// The hand-built message names master table version 12, which the tables
/// read as 13; it keeps its replication structure.
#[test]
fn the_edition_3_message_keeps_its_structure() {
    let reader = reader("edition3_structure");
    let message = &reader.messages()[0];
    let id = message.identification().unwrap();
    assert_eq!(id.master_table_version(), 12);
    assert_eq!(id.master_table_version_used(), Some(13));
    assert_eq!(id.international_subcategory(), None);
    assert_eq!(id.typical_time().year(), Year::OfCentury(26));
    let range = message.local_section().unwrap();
    assert_eq!(range.len, 14);
    let expansion = reader.expanded_descriptors(0).unwrap();
    let replications: Vec<_> = expansion
        .nodes()
        .iter()
        .filter_map(|n| match n {
            Node::Replication(r) => Some(r),
            _ => None,
        })
        .collect();
    let counts: Vec<_> = replications.iter().map(|r| r.count()).collect();
    assert_eq!(
        counts,
        [
            ReplicationCount::Fixed(3),
            ReplicationCount::Delayed(d(31001)),
            ReplicationCount::Delayed(d(31011)),
            ReplicationCount::Delayed(d(31002)),
        ]
    );
    // The delayed replication holds 0 07 004 and a fixed replication of
    // 0 12 101, not three copies of it.
    let nested = replications[1].members();
    assert_eq!(nested.len(), 2);
    assert!(matches!(&nested[1], Node::Replication(r)
        if r.count() == ReplicationCount::Fixed(3) && r.members() == [Node::Element(d(12101))]));
    // Operators stay where they are, 2 06 016 among them.
    assert!(expansion.nodes().contains(&Node::Operator(d(206016))));
    assert!(expansion.nodes().contains(&Node::Element(d(63255))));
}

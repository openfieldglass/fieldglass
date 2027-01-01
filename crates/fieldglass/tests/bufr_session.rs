//! A BUFR file through `Session` (#1997, ADR-0020): the listing, a report,
//! the elements and the point feature, checked against eccodes.
//!
//! The oracles are `fieldglass-bufr`'s committed ones: each fixture's
//! `.eccodes.ref.json` (eccodes 2.34.1's header keys) and `.values.json`
//! (eccodes 2.48.0's values, subset by subset, in reading order; see that
//! crate's `tests/fixtures/NOTICE.md`). The points are computed here from the
//! `.values.json` by the rank rule `ElementKey` documents, which differs from
//! eccodes' own `#rank#` in the two ways its doc names, so nothing here reads
//! eccodes' rank. The fixtures are embedded, so this runs under wasm32 too.
#![cfg(feature = "bufr")]

use std::collections::BTreeMap;

use fieldglass::Selection;
use fieldglass::{
    Addressing, ElementKey, Error, FeatureType, PointsRequest, ReportEntry, ReportValue, Session,
    SourceFormat, Values,
};
use serde_json::Value as Json;

/// A fixture's bytes, values oracle and, where it has one, header oracle.
struct Fixture {
    name: &'static str,
    bytes: &'static [u8],
    values: &'static str,
    header: Option<&'static str>,
}

macro_rules! fixture {
    ($name:literal) => {
        Fixture {
            name: $name,
            bytes: include_bytes!(concat!(
                "../../fieldglass-bufr/tests/fixtures/",
                $name,
                ".bufr"
            )),
            values: include_str!(concat!(
                "../../fieldglass-bufr/tests/fixtures/",
                $name,
                ".bufr.values.json"
            )),
            header: None,
        }
    };
    ($name:literal, header) => {
        Fixture {
            header: Some(include_str!(concat!(
                "../../fieldglass-bufr/tests/fixtures/",
                $name,
                ".bufr.eccodes.ref.json"
            ))),
            ..fixture!($name)
        }
    };
}

/// The real files, and the hand-built ones whose oracle is eccodes' decode.
fn fixtures() -> Vec<Fixture> {
    vec![
        fixture!("dwd_synop", header),
        fixture!("dwd_temp", header),
        fixture!("ecmwf_tc_tracks", header),
        fixture!("ecmwf_tc_ensemble", header),
        fixture!("synop_compressed"),
        fixture!("compressed"),
        fixture!("replications"),
        fixture!("operators"),
    ]
}

/// The fixture as committed. DWD's SYNOP file starts with WMO bulletin
/// headings before its first `BUFR`, and is opened as it is (#1998).
fn open(fixture: &Fixture) -> Session {
    Session::open(fixture.bytes.to_vec()).unwrap_or_else(|e| panic!("{}: {e}", fixture.name))
}

/// Each subset of each message, as the oracle lists it: `[descriptor, value]`
/// pairs, with a delayed replication's factor among them.
fn oracle_subsets(fixture: &Fixture) -> Vec<Vec<Vec<(Json, Json)>>> {
    let oracle: Json = serde_json::from_str(fixture.values).unwrap();
    oracle["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|message| {
            // A message eccodes and the reader both refuse has no subsets.
            message["subsets"]
                .as_array()
                .map_or(&[][..], Vec::as_slice)
                .iter()
                .map(|subset| {
                    subset
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|pair| (pair[0].clone(), pair[1].clone()))
                        .collect()
                })
                .collect()
        })
        .collect()
}

/// The messages the oracle records as refused.
fn refused(fixture: &Fixture) -> Vec<u32> {
    let oracle: Json = serde_json::from_str(fixture.values).unwrap();
    oracle["messages"]
        .as_array()
        .unwrap()
        .iter()
        .enumerate()
        .filter(|(_, m)| m.get("refused").is_some())
        .map(|(i, _)| i as u32)
        .collect()
}

/// A report's entries in the oracle's shape: each element, and before a
/// delayed replication's repetitions its factor, whose value is the count.
fn flatten(entries: &[ReportEntry], out: &mut Vec<(u32, ReportValue)>) {
    for entry in entries {
        match entry {
            ReportEntry::Element {
                descriptor, value, ..
            } => out.push((*descriptor, value.clone())),
            ReportEntry::Replication {
                factor,
                count,
                repetitions,
                ..
            } => {
                if let Some(factor) = factor {
                    out.push((
                        *factor,
                        ReportValue::Number {
                            number: f64::from(*count),
                        },
                    ));
                }
                for repetition in repetitions {
                    flatten(repetition, out);
                }
            }
            other => panic!("an entry this test doesn't know: {other:?}"),
        }
    }
}

/// Whether two numbers are one stored value: eccodes prints its own float
/// formatting of the same `(reference + stored) / 10^scale`.
fn same_number(found: f64, expected: f64) -> bool {
    found == expected || (found - expected).abs() <= 1e-9 * expected.abs().max(1.0)
}

/// Whether a report's entry is what the oracle's pair says.
fn same(found: &(u32, ReportValue), expected: &(Json, Json)) -> bool {
    let (descriptor, value) = found;
    let (code, oracle) = expected;
    let code_ok = code.as_u64() == Some(u64::from(*descriptor))
        || (code == "text" && descriptor / 1000 == 205);
    code_ok
        && match (value, oracle) {
            (ReportValue::Missing, Json::Null) => true,
            (ReportValue::Number { number }, Json::Number(n)) => {
                same_number(*number, n.as_f64().unwrap())
            }
            (ReportValue::Text { text }, Json::String(s)) => {
                let trim = |t: &str| t.trim_end_matches([' ', '\0']).to_owned();
                text == s || trim(text) == trim(s)
            }
            (ReportValue::Skipped { bits }, Json::Object(o)) => {
                o.get("skipped").and_then(Json::as_u64) == Some(u64::from(*bits))
            }
            _ => false,
        }
}

#[test]
fn a_bufr_file_opens_addressed_by_features() {
    for fixture in fixtures() {
        let session = open(&fixture);
        assert_eq!(session.format(), SourceFormat::Bufr, "{}", fixture.name);
        assert_eq!(
            session.addressing(),
            Addressing::Features,
            "{}",
            fixture.name
        );
        // Its messages are reports, not fields: `count` has none.
        assert_eq!(session.count(), 0, "{}", fixture.name);
        assert_eq!(
            session.report_messages().unwrap().len(),
            oracle_subsets(&fixture).len(),
            "{}",
            fixture.name
        );
    }
}

#[test]
fn the_listing_is_what_eccodes_reads_from_sections_0_to_3() {
    let edition3 = Fixture {
        name: "edition3_structure",
        bytes: include_bytes!("../../fieldglass-bufr/tests/fixtures/edition3_structure.bufr"),
        values: "",
        header: Some(include_str!(
            "../../fieldglass-bufr/tests/fixtures/edition3_structure.bufr.eccodes.ref.json"
        )),
    };
    let mut checked = 0;
    for fixture in fixtures().into_iter().chain([edition3]) {
        let Some(header) = fixture.header else {
            continue;
        };
        let oracle: Json = serde_json::from_str(header).unwrap();
        let listed = open(&fixture).report_messages().unwrap();
        let expected = oracle["messages"].as_array().unwrap();
        assert_eq!(listed.len(), expected.len(), "{}", fixture.name);
        for (i, (m, e)) in listed.iter().zip(expected).enumerate() {
            let at = format!("{} message {i}", fixture.name);
            let h = &e["header"];
            let n = |key: &str| h[key].as_u64();
            assert_eq!(m.index as usize, i, "{at}");
            assert_eq!(Some(m.offset_bytes), e["offset"].as_u64(), "{at}");
            assert_eq!(m.length_bytes, e["totalLength"].as_u64(), "{at}");
            assert_eq!(m.edition.map(u64::from), n("edition"), "{at}");
            assert_eq!(
                m.master_table.map(u64::from),
                n("masterTableNumber"),
                "{at}"
            );
            assert_eq!(m.centre.map(u64::from), n("bufrHeaderCentre"), "{at}");
            assert_eq!(
                m.sub_centre.map(u64::from),
                n("bufrHeaderSubCentre"),
                "{at}"
            );
            assert_eq!(m.data_category.map(u64::from), n("dataCategory"), "{at}");
            // Edition 3 has no international subcategory, and eccodes lists
            // none for it.
            assert_eq!(
                m.international_subcategory.map(u64::from),
                n("internationalDataSubCategory"),
                "{at}"
            );
            assert_eq!(
                m.local_subcategory.map(u64::from),
                n("dataSubCategory"),
                "{at}"
            );
            assert_eq!(
                m.master_table_version.map(u64::from),
                n("masterTablesVersionNumber"),
                "{at}"
            );
            assert_eq!(
                m.local_table_version.map(u64::from),
                n("localTablesVersionNumber"),
                "{at}"
            );
            let t = m.typical_time.as_ref().unwrap();
            if m.edition == Some(3) {
                // Not the full year eccodes guesses.
                assert_eq!(t.year, None, "{at}");
                assert_eq!(t.year_of_century.map(u64::from), n("typicalYearOfCentury"));
                assert_eq!(t.second, None, "{at}");
            } else {
                assert_eq!(t.year.map(u64::from), n("typicalYear"), "{at}");
                assert_eq!(t.year_of_century, None, "{at}");
                assert_eq!(t.second.map(u64::from), n("typicalSecond"), "{at}");
            }
            assert_eq!(Some(u64::from(t.month)), n("typicalMonth"), "{at}");
            assert_eq!(Some(u64::from(t.day)), n("typicalDay"), "{at}");
            assert_eq!(Some(u64::from(t.hour)), n("typicalHour"), "{at}");
            assert_eq!(Some(u64::from(t.minute)), n("typicalMinute"), "{at}");
            assert_eq!(m.subset_count.map(u64::from), n("numberOfSubsets"), "{at}");
            assert_eq!(m.observed.map(u64::from), n("observedData"), "{at}");
            assert_eq!(m.compressed.map(u64::from), n("compressedData"), "{at}");
            assert!(m.refusal.is_none(), "{at}: {:?}", m.refusal);
            checked += 1;
        }
    }
    assert_eq!(checked, 7 + 1 + 11 + 1 + 1);
}

#[test]
fn every_report_reads_as_eccodes_reads_it() {
    let mut entries = 0;
    for fixture in fixtures() {
        let session = open(&fixture);
        for (m, subsets) in oracle_subsets(&fixture).iter().enumerate() {
            for (s, expected) in subsets.iter().enumerate() {
                let at = format!("{} message {m} subset {s}", fixture.name);
                let report = session.report(m as u32, s as u32).unwrap();
                assert_eq!((report.message, report.subset), (m as u32, s as u32));
                let mut found = Vec::new();
                flatten(&report.entries, &mut found);
                assert_eq!(found.len(), expected.len(), "{at}");
                for (i, (f, e)) in found.iter().zip(expected).enumerate() {
                    assert!(same(f, e), "{at} entry {i}: {f:?}, eccodes {e:?}");
                }
                entries += found.len();
            }
        }
        for m in refused(&fixture) {
            assert!(
                session.report(m, 0).is_err(),
                "{} message {m}",
                fixture.name
            );
        }
    }
    assert!(entries > 5000, "{entries}");
}

/// The rank rule over an oracle subset: each element descriptor's
/// occurrences, from 1, not counting skipped bits or 2 05's characters. A
/// delayed factor is in the oracle as an element, so class 31 isn't keyed.
fn ranked(subset: &[(Json, Json)]) -> Vec<(ElementKey, &Json)> {
    let mut seen: BTreeMap<u64, u32> = BTreeMap::new();
    let mut out = Vec::new();
    for (code, value) in subset {
        let Some(code) = code.as_u64() else { continue };
        if value.is_object() || code / 1000 == 31 || code >= 100_000 {
            continue;
        }
        let rank = seen.entry(code).or_insert(0);
        *rank += 1;
        out.push((ElementKey::new(code as u32, *rank), value));
    }
    out
}

/// The oracle subset's position, by the rule `Session::points` documents.
fn position(subset: &[(Json, Json)]) -> Option<(f64, f64)> {
    let first = |codes: [u64; 2]| {
        subset
            .iter()
            .find(|(code, _)| code.as_u64().is_some_and(|c| codes.contains(&c)))
            .map(|(_, v)| v.as_f64())
    };
    let (lat, lon) = (first([5001, 5002])??, first([6001, 6002])??);
    ((-90.0..=90.0).contains(&lat) && (-180.0..=360.0).contains(&lon)).then_some((lat, lon))
}

/// The point columns the oracle gives for `key`: `(lat, lon, value,
/// message, subset)` per point, how many reports had no position, and
/// whether the key is text in any report.
struct Expected {
    points: Vec<(f64, f64, Option<f64>, u32, u32)>,
    positionless: u32,
    text: bool,
}

fn expected_points(
    subsets: &[Vec<Vec<(Json, Json)>>],
    key: &ElementKey,
    only: Option<u32>,
) -> Expected {
    let mut out = Expected {
        points: Vec::new(),
        positionless: 0,
        text: false,
    };
    for (m, message) in subsets.iter().enumerate() {
        if only.is_some_and(|o| o as usize != m) {
            continue;
        }
        for (s, subset) in message.iter().enumerate() {
            let Some((_, value)) = ranked(subset).into_iter().find(|(k, _)| k == key) else {
                continue;
            };
            out.text |= value.is_string();
            match position(subset) {
                Some((lat, lon)) => {
                    out.points
                        .push((lat, lon, value.as_f64(), m as u32, s as u32));
                }
                None => out.positionless += 1,
            }
        }
    }
    out
}

fn as_f64(values: &Values) -> Vec<f64> {
    match values {
        Values::F32(v) => v.iter().map(|&x| f64::from(x)).collect(),
        Values::F64(v) => v.clone(),
        other => panic!("{other:?}"),
    }
}

/// Every key up to rank 3, and each descriptor's last rank, in a subset.
fn keys_of(subsets: &[Vec<Vec<(Json, Json)>>]) -> Vec<ElementKey> {
    let mut keys: BTreeMap<(u32, u32), ()> = BTreeMap::new();
    let mut last: BTreeMap<u32, u32> = BTreeMap::new();
    for subset in subsets.iter().flatten() {
        for (key, _) in ranked(subset) {
            if key.rank <= 3 {
                keys.insert((key.descriptor, key.rank), ());
            }
            let l = last.entry(key.descriptor).or_insert(0);
            *l = (*l).max(key.rank);
        }
    }
    for (d, r) in last {
        keys.insert((d, r), ());
    }
    keys.into_keys()
        .map(|(d, r)| ElementKey::new(d, r))
        .collect()
}

#[test]
fn the_points_are_every_report_that_carries_the_element_where_eccodes_puts_it() {
    let (mut drawn, mut keys_checked) = (0, 0);
    for fixture in fixtures() {
        let session = open(&fixture);
        let subsets = oracle_subsets(&fixture);
        for key in keys_of(&subsets) {
            let at = format!("{} {key:?}", fixture.name);
            let expected = expected_points(&subsets, &key, None);
            let result = session.points(&PointsRequest::new(key.clone()));
            if expected.text {
                let err = result.expect_err(&at);
                assert_eq!(err.code(), "invalid_option", "{at}: {err}");
                continue;
            }
            let points = result.unwrap_or_else(|e| panic!("{at}: {e}"));
            keys_checked += 1;
            assert_eq!(points.element, key, "{at}");
            let skipped: Vec<u32> = points.skipped.iter().map(|s| s.message).collect();
            assert_eq!(skipped, refused(&fixture), "{at}");
            assert_eq!(points.positionless, expected.positionless, "{at}");
            let values = as_f64(&points.values);
            let n = expected.points.len();
            assert_eq!(
                (
                    points.lat.len(),
                    points.lon.len(),
                    values.len(),
                    points.mask.len()
                ),
                (n, n, n, n),
                "{at}"
            );
            assert_eq!((points.message.len(), points.subset.len()), (n, n), "{at}");
            let mut present = 0;
            for (i, (lat, lon, value, m, s)) in expected.points.iter().enumerate() {
                assert!(same_number(points.lat[i], *lat), "{at} point {i}");
                assert!(same_number(points.lon[i], *lon), "{at} point {i}");
                assert_eq!((points.message[i], points.subset[i]), (*m, *s), "{at} {i}");
                match value {
                    Some(v) => {
                        assert_eq!(points.mask[i], 1, "{at} point {i}");
                        // `Auto` narrows to f32 only when every value
                        // survives the round trip.
                        assert!(same_number(values[i], *v), "{at} point {i}");
                        present += 1;
                    }
                    None => assert_eq!(points.mask[i], 0, "{at} point {i}"),
                }
            }
            assert_eq!(points.stats.valid_count, present, "{at}");
            if n > 0 {
                assert!(points.name.is_some(), "{at}");
            }
            drawn += n;
        }
    }
    assert!(keys_checked > 350, "{keys_checked}");
    assert!(drawn > 2000, "{drawn}");
}

#[test]
fn one_message_draws_its_reports_alone() {
    let fixture = fixture!("ecmwf_tc_tracks");
    let session = open(&fixture);
    let subsets = oracle_subsets(&fixture);
    let key = ElementKey::new(10051, 1);
    for m in 0..subsets.len() as u32 {
        let mut request = PointsRequest::new(key.clone());
        request.message = Some(m);
        let points = session.points(&request).unwrap();
        let expected = expected_points(&subsets, &key, Some(m));
        assert_eq!(points.lat.len(), expected.points.len(), "message {m}");
        assert!(points.message.iter().all(|&x| x == m), "message {m}");
    }
}

#[test]
fn the_elements_are_each_key_once_with_the_reports_that_have_a_value() {
    for fixture in fixtures() {
        let subsets = oracle_subsets(&fixture);
        let mut expected: BTreeMap<(u32, u32), u32> = BTreeMap::new();
        for subset in subsets.iter().flatten() {
            for (key, value) in ranked(subset) {
                *expected.entry((key.descriptor, key.rank)).or_insert(0) +=
                    u32::from(!value.is_null());
            }
        }
        let listed = open(&fixture).report_elements().unwrap();
        let skipped: Vec<u32> = listed.skipped.iter().map(|s| s.message).collect();
        assert_eq!(skipped, refused(&fixture), "{}", fixture.name);
        let mut found = BTreeMap::new();
        for e in &listed.elements {
            assert!(
                found
                    .insert((e.element.descriptor, e.element.rank), e.reports)
                    .is_none(),
                "{} lists {:?} twice",
                fixture.name,
                e.element
            );
        }
        found.retain(|(d, _), _| d / 1000 != 31);
        assert_eq!(found, expected, "{}", fixture.name);
    }
}

/// A flag table's meaning cell, as the BUFR page joins `meanings` (#2754).
/// An entry of one bit that gives both states carries the bit's value, so
/// the cell says which state holds and reads the same whatever the other
/// bits are; an entry that means only "set" is listed when set; a key to
/// several bits is listed at every value; and a set bit no entry covers is
/// said to be one. `flags.bufr`'s values are eccodes 2.48.0's.
#[test]
fn a_flag_cell_says_the_state_of_each_flag_and_names_unlisted_bits() {
    let fixture = fixture!("flags");
    let report = open(&fixture).report(0, 0).unwrap();
    let cells: Vec<(u32, Option<String>)> = report
        .entries
        .iter()
        .map(|entry| match entry {
            ReportEntry::Element {
                descriptor,
                meanings,
                ..
            } => (*descriptor, meanings.as_ref().map(|m| m.join("; "))),
            other => panic!("{other:?}"),
        })
        .collect();
    let band = |b: [u8; 4]| {
        format!(
            "Band sequence (0 = 3Ku_1C_3Ku, 1 = 2Ku_1C_2Ku): {}; C band frequency (0 = 320 MHz, 1 = 100 MHz): {}; C band status (0 = On, 1 = Off): {}; Ku band status (0 = On, 1 = Off): {}",
            b[0], b[1], b[2], b[3]
        )
    };
    let tides = |b: [u8; 3]| {
        format!(
            "Ocean tide solution 1 interpolation flag (0 = 4 points over ocean, 1 = less than 4 points): {}; Ocean tide solution 2 interpolation flag (0 = 4 points over ocean, 1 = less than 4 points): {}; Meteorological data interpolation flag (0 = 4 points over ocean, 1 = less than 4 points): {}",
            b[0], b[1], b[2]
        )
    };
    let quality = "First 20 least significant bits correspond to the 20 values (one per data block containing: 0 = valid measurement, 1 = invalid). Bit 1 applies to the 20th data block";
    let radiometer = |b: [u8; 4]| {
        format!(
            "Mode indicator (0 if mode 2, 1 if mode 1): {}; Mode 1 calibration sequence indicator (0 if normal data taking either mode 1 or 2, 1 if mode 1 calibration sequence) Bits 3 and 4 indicate active 23.8 GHz channel(s): {}; Channel 2 (0 if on, 1 if off): {}; Channel 3 (0 if on, 1 if off): {}",
            b[0], b[1], b[2], b[3]
        )
    };
    let cell = |d: u32, text: String| (d, Some(text));
    let expected = vec![
        // 0 40 023 = 16, 10, 0, 30, 15, 8, 1, and missing.
        cell(40023, band([1, 0, 0, 0])),
        cell(40023, band([0, 1, 0, 1])),
        cell(40023, band([0, 0, 0, 0])),
        cell(40023, band([1, 1, 1, 1])),
        cell(
            40023,
            format!("{}; bit 5 set, not in the table", band([0, 1, 1, 1])),
        ),
        cell(40023, band([0, 1, 0, 0])),
        cell(
            40023,
            format!("{}; bit 5 set, not in the table", band([0, 0, 0, 0])),
        ),
        (40023, None),
        // 0 40 011 = 128, 64, 0 and 1: bit 1 means only "set".
        cell(
            40011,
            format!(
                "Mean sea-surface (MSS) interpolation flag; {}",
                tides([0, 0, 0])
            ),
        ),
        cell(40011, tides([1, 0, 0])),
        cell(40011, tides([0, 0, 0])),
        cell(
            40011,
            format!("{}; bit 8 set, not in the table", tides([0, 0, 0])),
        ),
        // 0 33 052 = 1 and 0: a key to bits 1 to 20, and bit 21 unnamed.
        cell(33052, format!("{quality}; bit 21 set, not in the table")),
        cell(33052, quality.to_string()),
        // 0 25 096 = 20 (bits 1 and 3) and 0.
        cell(25096, radiometer([1, 0, 1, 0])),
        cell(25096, radiometer([0, 0, 0, 0])),
    ];
    assert_eq!(cells, expected);
}

#[test]
fn a_report_names_its_elements_and_what_a_code_figure_means() {
    let fixture = fixture!("dwd_synop");
    let report = open(&fixture).report(0, 0).unwrap();
    let mut elements = Vec::new();
    fn collect<'r>(entries: &'r [ReportEntry], out: &mut Vec<&'r ReportEntry>) {
        for entry in entries {
            match entry {
                ReportEntry::Replication { repetitions, .. } => {
                    for r in repetitions {
                        collect(r, out);
                    }
                }
                other => out.push(other),
            }
        }
    }
    collect(&report.entries, &mut elements);
    let find = |want: u32| {
        elements
            .iter()
            .find_map(|e| match e {
                ReportEntry::Element {
                    descriptor,
                    rank,
                    name,
                    unit,
                    value,
                    meanings,
                } if *descriptor == want => Some((
                    *rank,
                    name.clone(),
                    unit.clone(),
                    value.clone(),
                    meanings.clone(),
                )),
                _ => None,
            })
            .unwrap_or_else(|| panic!("no {want}"))
    };
    // The station's latitude: ranked, named and in its unit.
    let (rank, name, unit, value, meanings) = find(5001);
    assert_eq!(rank, Some(1));
    assert_eq!(name.as_deref(), Some("Latitude (high accuracy)"));
    assert_eq!(unit.as_deref(), Some("deg"));
    assert!(matches!(value, ReportValue::Number { .. }));
    assert_eq!(meanings, None);
    // Type of station, 0 02 001, code table: 0 is "Automatic".
    let (_, _, unit, value, meanings) = find(2001);
    assert_eq!(unit.as_deref(), Some("Code table"));
    assert_eq!(value, ReportValue::Number { number: 0.0 });
    assert_eq!(meanings, Some(vec!["Automatic".to_string()]));
    // The station name is text, and its value.
    let (_, _, _, value, _) = find(1015);
    assert!(matches!(value, ReportValue::Text { ref text } if text.starts_with("Battenberg")));
}

#[test]
fn a_point_feature_is_offered_where_reports_carry_a_position() {
    for fixture in fixtures() {
        let subsets = oracle_subsets(&fixture);
        let placed = subsets
            .iter()
            .flatten()
            .any(|s| s.iter().any(|(c, _)| c == 5001 || c == 5002));
        let types = open(&fixture).feature_types().unwrap();
        let expected = if placed {
            vec![FeatureType::Point]
        } else {
            vec![]
        };
        assert_eq!(types, expected, "{}", fixture.name);
    }
}

/// `bytes` with message 0's first data descriptor made 0 63 250, which no
/// table defines and no 2 06 lets the reader step over.
fn with_unknown_descriptor(bytes: &[u8]) -> Vec<u8> {
    let mut bytes = bytes.to_vec();
    let start = bytes.windows(4).position(|w| w == b"BUFR").unwrap();
    assert_eq!(bytes[start + 7], 4, "edition 4");
    let s1 = start + 8;
    let len = |at: usize, b: &[u8]| {
        (usize::from(b[at]) << 16) | (usize::from(b[at + 1]) << 8) | usize::from(b[at + 2])
    };
    let mut s3 = s1 + len(s1, &bytes);
    if bytes[s1 + 9] & 0x80 != 0 {
        s3 += len(s3, &bytes);
    }
    bytes[s3 + 7] = 0x3F;
    bytes[s3 + 8] = 0xFA;
    bytes
}

#[test]
fn a_message_that_cant_be_read_is_listed_with_why_and_skipped_by_the_whole_file() {
    let temp = fixture!("dwd_temp");
    let tracks = fixture!("ecmwf_tc_tracks");
    let mut bytes = with_unknown_descriptor(temp.bytes);
    bytes.extend_from_slice(tracks.bytes);
    let session = Session::open(bytes).unwrap();
    let listed = session.report_messages().unwrap();
    assert_eq!(listed.len(), 12);
    let refusal = listed[0].refusal.as_ref().expect("a refusal");
    assert_eq!(refusal.error.code(), "unsupported", "{}", refusal.error);
    assert_eq!(refusal.descriptor, Some(63250));
    assert!(listed[1..].iter().all(|m| m.refusal.is_none()));

    let report = session.report(0, 0).unwrap_err();
    assert_eq!(report.code(), "unsupported", "{report}");

    let key = ElementKey::new(10051, 1);
    let points = session.points(&PointsRequest::new(key.clone())).unwrap();
    assert_eq!(points.skipped.len(), 1);
    assert_eq!(points.skipped[0].message, 0);
    assert_eq!(points.skipped[0].from_subset, 0);
    assert_eq!(points.skipped[0].refusal.descriptor, Some(63250));
    // Every track message is drawn as it is on its own.
    let mut expected = expected_points(&oracle_subsets(&tracks), &key, None);
    assert!(!expected.points.is_empty());
    expected.points.iter_mut().for_each(|p| p.3 += 1);
    assert_eq!(points.lat.len(), expected.points.len());
    let at: Vec<_> = expected.points.iter().map(|p| (p.3, p.4)).collect();
    let found: Vec<_> = points
        .message
        .iter()
        .copied()
        .zip(points.subset.iter().copied())
        .collect();
    assert_eq!(found, at);
    assert!(points.message.iter().all(|&m| m >= 1));

    let elements = session.report_elements().unwrap();
    assert_eq!(elements.skipped.len(), 1);

    // Asked of the one message, the refusal is the answer.
    let mut one = PointsRequest::new(key);
    one.message = Some(0);
    let err = session.points(&one).unwrap_err();
    assert_eq!(err.code(), "unsupported", "{err}");
}

#[test]
fn a_bad_request_is_refused_by_what_is_wrong_with_it() {
    let session = open(&fixture!("dwd_synop"));
    let code = |r: Result<_, Error>| r.map(|_: fieldglass::PointFeatures| ()).unwrap_err().code();
    // No element descriptor: a sequence, an operator, an FXXYYY past 3 63 255.
    for descriptor in [301090, 201130, 12_345_678] {
        let r = session.points(&PointsRequest::new(ElementKey::new(descriptor, 1)));
        assert_eq!(code(r), "invalid_option", "{descriptor}");
    }
    let r = session.points(&PointsRequest::new(ElementKey::new(12101, 0)));
    assert_eq!(code(r), "invalid_option");
    // The station name is text.
    let r = session.points(&PointsRequest::new(ElementKey::new(1015, 1)));
    assert_eq!(code(r), "invalid_option");
    let mut past = PointsRequest::new(ElementKey::new(12101, 1));
    past.message = Some(7);
    assert_eq!(code(session.points(&past)), "no_such_message");

    assert_eq!(session.report(7, 0).unwrap_err().code(), "no_such_message");
    assert_eq!(session.report(0, 1).unwrap_err().code(), "invalid_option");
    // A key no report reaches is no point and no error.
    let none = session
        .points(&PointsRequest::new(ElementKey::new(12101, 999)))
        .unwrap();
    assert!(none.lat.is_empty() && none.name.is_none());
}

#[test]
fn the_points_request_refuses_a_key_it_doesnt_know() {
    let ok: PointsRequest =
        serde_json::from_str(r#"{"element":{"descriptor":12101,"rank":1}}"#).unwrap();
    assert_eq!(ok.message, None);
    assert!(
        serde_json::from_str::<PointsRequest>(
            r#"{"element":{"descriptor":12101,"rank":1},"messages":[0]}"#
        )
        .is_err()
    );
}

#[test]
fn a_call_of_another_addressing_is_refused_by_name() {
    let session = open(&fixture!("dwd_synop"));
    let wrong = |e: Error| match e {
        Error::WrongAddressing {
            expected,
            called,
            instead,
            ..
        } => (expected, called, instead),
        other => panic!("{other:?}"),
    };
    let (expected, called, instead) = wrong(session.message(0).unwrap_err());
    assert_eq!(
        (expected.as_str(), called.as_str()),
        ("features", "message")
    );
    assert_eq!(instead.as_deref(), Some("report_messages"));
    let (_, called, instead) = wrong(
        session
            .decode(0, &fieldglass::DecodeOptions::new(fieldglass::Dtype::Auto))
            .unwrap_err(),
    );
    assert_eq!(
        (called.as_str(), instead.as_deref()),
        ("decode", Some("report"))
    );
    assert!(session.variables().is_empty());
    assert!(session.dimensions().is_empty());
    let (_, called, instead) = wrong(
        session
            .find_messages(&fieldglass::MessageFilter::default())
            .unwrap_err(),
    );
    assert_eq!(
        (called.as_str(), instead.as_deref()),
        ("find_messages", Some("report_messages"))
    );
    let (_, called, instead) = wrong(session.variable("t2m").unwrap_err());
    assert_eq!(
        (called.as_str(), instead.as_deref()),
        ("variable", Some("report_elements"))
    );
    // Coordinates attach to GRIB2 fields alone, so only a GRIB2 build has the call.
    #[cfg(feature = "grib2")]
    let session = {
        let mut session = session;
        let (expected, called, _) = wrong(session.attach_grid(vec![0; 16]).unwrap_err());
        assert_eq!(
            (expected.as_str(), called.as_str()),
            ("features", "attach_grid")
        );
        session
    };
    let (_, called, _) = wrong(
        session
            .decode_slice(
                0,
                0,
                1,
                &Selection::new(),
                &fieldglass::DecodeOptions::new(fieldglass::Dtype::Auto),
            )
            .unwrap_err(),
    );
    assert_eq!(called, "decode_slice");
}

#[cfg(feature = "grib2")]
#[test]
fn a_feature_call_on_a_message_stream_is_refused_by_name() {
    let grib =
        include_bytes!("../../fieldglass-grib2/tests/fixtures/matrix_simple_regular_latlon.grib2");
    let session = Session::open(grib.to_vec()).unwrap();
    for err in [
        session.report_messages().map(|_| ()).unwrap_err(),
        session.report(0, 0).map(|_| ()).unwrap_err(),
        session.report_elements().map(|_| ()).unwrap_err(),
        session.feature_types().map(|_| ()).unwrap_err(),
        session
            .points(&PointsRequest::new(ElementKey::new(12101, 1)))
            .map(|_| ())
            .unwrap_err(),
    ] {
        match err {
            Error::WrongAddressing { expected, .. } => assert_eq!(expected, "messages"),
            other => panic!("{other:?}"),
        }
    }
}

/// An edition 4 message of `reports`, each a latitude (0 05 001), a longitude
/// (0 06 001) and an air temperature (0 12 101), uncompressed, on master table
/// version 13: built here rather than taken from a producer, since no real file
/// puts a report past the pole or past 360 degrees east.
fn placed_reports(reports: &[(f64, f64, f64)]) -> Vec<u8> {
    let mut bits: Vec<bool> = Vec::new();
    let mut put = |value: u64, width: u32| {
        for i in (0..width).rev() {
            bits.push(value >> i & 1 == 1);
        }
    };
    for &(lat, lon, t) in reports {
        put(((lat * 1e5).round() + 9_000_000.0) as u64, 25);
        put(((lon * 1e5).round() + 18_000_000.0) as u64, 26);
        put((t * 100.0).round() as u64, 16);
    }
    let mut data: Vec<u8> = bits
        .chunks(8)
        .map(|byte| {
            byte.iter()
                .enumerate()
                .fold(0, |b, (i, &on)| b | u8::from(on) << (7 - i))
        })
        .collect();
    if data.len() % 2 == 1 {
        data.push(0);
    }
    let len3 = |n: usize| [(n >> 16) as u8, (n >> 8) as u8, n as u8];
    let section1 = [
        0, 0, 22, 0, 0, 98, 0, 0, 0, 0, 0, 0, 0, 13, 0, 0x07, 0xe8, 1, 1, 0, 0, 0,
    ];
    let count = reports.len();
    let mut section3 = vec![0, 0, 0, 0, (count >> 8) as u8, count as u8, 0x80];
    section3.extend([0x05, 0x01, 0x06, 0x01, 0x0c, 0x65]);
    let n = section3.len();
    section3[..3].copy_from_slice(&len3(n));
    let mut section4 = vec![0, 0, 0, 0];
    section4.extend(&data);
    let n = section4.len();
    section4[..3].copy_from_slice(&len3(n));
    let total = 8 + section1.len() + section3.len() + section4.len() + 4;
    let mut out = b"BUFR".to_vec();
    out.extend(len3(total));
    out.push(4);
    out.extend(section1);
    out.extend(section3);
    out.extend(section4);
    out.extend(b"7777");
    out
}

/// A report has a position when its latitude is within -90 to 90 and its
/// longitude within -180 to 360, so a longitude east of 180 is drawn, and one
/// past either range is counted in `positionless` rather than drawn.
#[test]
fn a_position_past_the_pole_or_past_360_is_no_position() {
    let bytes = placed_reports(&[
        (10.0, 20.0, 280.0),
        (91.0, 20.0, 281.0),
        (-10.0, 200.0, 282.0),
        (10.0, 361.0, 283.0),
        (-90.0, -180.0, 284.0),
    ]);
    let session = Session::open(bytes).unwrap();
    assert_eq!(session.feature_types().unwrap(), vec![FeatureType::Point]);
    let points = session
        .points(&PointsRequest::new(ElementKey::new(12101, 1)))
        .unwrap();
    assert_eq!(points.subset, vec![0, 2, 4]);
    assert_eq!(points.lat, vec![10.0, -10.0, -90.0]);
    assert_eq!(points.lon, vec![20.0, 200.0, -180.0]);
    let values = as_f64(&points.values);
    assert!(
        values
            .iter()
            .zip([280.0, 282.0, 284.0])
            .all(|(found, expected)| (found - expected).abs() < 1e-3),
        "{values:?}"
    );
    assert_eq!(points.positionless, 2);
}

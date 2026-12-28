//! The GRIB2 validator (#2004, ADR-0022): each rule against a committed
//! fixture that breaks it, with the bytes each finding covers checked against
//! where eccodes 2.34.1's `grib_dump -O` puts them.
//!
//! The fixtures are built by `tools/build_grib2_validator_fixtures.py`, each a
//! committed message with octets changed by hand; `tests/fixtures/NOTICE.md`
//! records what each changes and what eccodes makes of it.

use fieldglass_core::ReaderAction;
use fieldglass_grib2::{Finding, Grib2Reader, RULES, Rule};

fn read(path: &str) -> Vec<u8> {
    std::fs::read(path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

fn fixture(name: &str) -> Vec<u8> {
    read(&format!("tests/validator_fixtures/{name}.grib2"))
}

fn validate(name: &str) -> Vec<Finding> {
    Grib2Reader::validate(fixture(name)).expect("an in-memory source never fails")
}

/// The one finding of `rule` in `findings`, and that there is no other of it.
fn one<'a>(findings: &'a [Finding], rule: &str) -> &'a Finding {
    let of: Vec<&Finding> = findings.iter().filter(|f| f.rule().id() == rule).collect();
    assert_eq!(of.len(), 1, "one {rule} finding in {findings:#?}");
    of[0]
}

fn severity(f: &Finding) -> &'static str {
    f.severity().name()
}

/// The first byte and length of what `f` covers.
fn range(f: &Finding) -> (u64, u64) {
    (
        f.location().byte_offset.expect("a byte offset"),
        f.byte_length().expect("a byte length"),
    )
}

/// `grib_dump -O` as committed for `name` (eccodes 2.34.1).
fn dump(name: &str) -> String {
    std::fs::read_to_string(format!("tests/validator_fixtures/{name}.grib_dump_O.txt"))
        .expect("dump")
}

/// The sections of message `message` (from 1) of a `grib_dump -O` text, each
/// as its number, first byte in the file and length. `start` is where the
/// message starts in the file; eccodes' dump does not say.
fn dump_sections(text: &str, message: usize, start: u64) -> Vec<(u8, u64, u64)> {
    let mut out = Vec::new();
    let mut seen = 0;
    let mut at = start + 16;
    for line in text.lines() {
        if line.contains("MESSAGE ") && line.contains("length=") {
            seen += 1;
            continue;
        }
        if seen != message {
            continue;
        }
        if let Some(rest) = line.split("SECTION_").nth(1) {
            let number: u8 = rest[..1].parse().expect("section number");
            let len: u64 = rest
                .split("length=")
                .nth(1)
                .and_then(|r| r.split(',').next())
                .and_then(|n| n.trim().parse().ok())
                .expect("section length");
            out.push((number, at, len));
            at += len;
        }
    }
    out
}

/// Where `grib_dump -O` puts key `key` of section `section` of message
/// `message`: its first byte in the file and its length. Section 0 is the
/// 16 octets before the first `SECTION_` line.
fn dump_key(text: &str, message: usize, start: u64, section: u8, key: &str) -> (u64, u64) {
    let section_start = if section == 0 {
        start
    } else {
        dump_sections(text, message, start)
            .into_iter()
            .find(|s| s.0 == section)
            .unwrap_or_else(|| panic!("no section {section} in {text}"))
            .1
    };
    let mut seen = 0;
    let mut current = 0u8;
    for line in text.lines() {
        if line.contains("MESSAGE ") && line.contains("length=") {
            seen += 1;
            current = 0;
            continue;
        }
        if seen != message {
            continue;
        }
        if let Some(rest) = line.split("SECTION_").nth(1) {
            current = rest[..1].parse().expect("section number");
            continue;
        }
        let mut words = line.split_whitespace();
        let (Some(octets), Some(name)) = (words.next(), words.next()) else {
            continue;
        };
        if current != section || name != key {
            continue;
        }
        let (first, last) = match octets.split_once('-') {
            Some((a, b)) => (a.parse::<u64>().unwrap(), b.parse::<u64>().unwrap()),
            None => {
                let n = octets.parse::<u64>().unwrap();
                (n, n)
            }
        };
        return (section_start + first - 1, last - first + 1);
    }
    panic!("no key {key} in section {section} of message {message}")
}

fn dump_section(text: &str, message: usize, start: u64, section: u8) -> (u64, u64) {
    dump_sections(text, message, start)
        .into_iter()
        .find(|s| s.0 == section)
        .map(|s| (s.1, s.2))
        .unwrap_or_else(|| panic!("no section {section}"))
}

const R: &str = "base_rotated_latlon_surface";

#[test]
fn every_rule_is_in_the_table_once_and_cites_the_manual() {
    let ids: Vec<&str> = RULES.iter().map(|r| r.id()).collect();
    assert!(ids.windows(2).all(|w| w[0] < w[1]), "{ids:?}");
    for rule in RULES {
        assert!(
            rule.references()
                .iter()
                .any(|r| r.label().starts_with("FM 92")
                    || r.label().starts_with("Code Table")
                    || r.label().starts_with("WMO GRIB2")),
            "{} cites no WMO source",
            rule.id()
        );
        for r in rule.references() {
            assert!(r.url().starts_with("https://"), "{}", r.url());
            assert!(!r.edition().is_empty());
        }
    }
}

#[test]
fn a_total_length_too_small_is_refused_at_section_0_octets_9_to_16() {
    let found = validate("total_length_too_small");
    let f = one(&found, "grib2.message.length");
    assert_eq!(severity(f), "fatal");
    assert_eq!(f.location().message_index, Some(0));
    assert_eq!(f.location().section, Some(0));
    assert_eq!(range(f), dump_key(&dump(R), 1, 0, 0, "totalLength"));
    assert_eq!(found.len(), 1, "{found:#?}");
}

#[test]
fn a_total_length_past_the_file_is_refused() {
    let found = validate("total_length_past_end");
    let f = one(&found, "grib2.message.length");
    assert_eq!(severity(f), "fatal");
    assert_eq!(range(f), dump_key(&dump(R), 1, 0, 0, "totalLength"));
    assert!(
        f.message().contains("no edition-2 `GRIB` follows"),
        "{}",
        f.message()
    );
}

#[test]
fn a_missing_end_marker_is_refused_at_section_8() {
    let found = validate("end_marker_missing");
    let f = one(&found, "grib2.message.end-marker");
    assert_eq!(severity(f), "fatal");
    assert_eq!(f.location().section, Some(8));
    assert_eq!(f.expected(), Some("7777"));
    assert_eq!(range(f), dump_key(&dump(R), 1, 0, 8, "7777"));
}

#[test]
fn a_section_longer_than_its_message_is_refused_at_its_length_octets() {
    let found = validate("section_length_past_message");
    let f = one(&found, "grib2.section.length");
    assert_eq!(severity(f), "fatal");
    assert_eq!(f.location().section, Some(3));
    assert_eq!(range(f), dump_key(&dump(R), 1, 0, 3, "section3Length"));
}

#[test]
fn a_section_out_of_order_is_refused_at_its_number() {
    let found = validate("section_order");
    let f = one(&found, "grib2.section.order");
    assert_eq!(severity(f), "fatal");
    assert_eq!(f.location().section, Some(4));
    assert_eq!(range(f), dump_key(&dump(R), 1, 0, 4, "numberOfSection"));
}

/// eccodes reads this message as three fields, the second a repeat of §5 to
/// §7 under the first's §4; FM 92 (code form, Note 4) lets a repeat begin
/// only at §2, §3 or §4, so the reader refuses it. eccodes' dump of a
/// multi-field message shows each field with the sections it inherits, so
/// the place is the section walk the builder states: field 2 begins at byte
/// 195, its number at octet 5.
#[test]
fn a_repeat_that_begins_at_section_5_is_refused() {
    let found = validate("repeat_begins_at_5");
    let f = one(&found, "grib2.section.repeat");
    assert_eq!(severity(f), "fatal");
    assert_eq!(f.location().field_in_message, Some(2));
    assert_eq!(range(f), (195 + 4, 1));
}

#[test]
fn reserved_template_numbers_are_read_as_written_and_named() {
    let bytes = fixture("templates_reserved");
    // On the normal open, not only when validating: the message is kept.
    let reader = Grib2Reader::from_bytes(bytes).expect("opens");
    assert_eq!(reader.message_count(), 3);
    let found = reader.findings();
    let of: Vec<&Finding> = found
        .iter()
        .filter(|f| f.rule().id() == "grib2.template.number")
        .collect();
    assert_eq!(of.len(), 3, "{found:#?}");
    let r = dump(R);
    let expect = [
        (
            0,
            3,
            "7",
            dump_key(&r, 1, 0, 3, "gridDefinitionTemplateNumber"),
        ),
        (
            1,
            4,
            "17",
            dump_key(&r, 1, 191, 4, "productDefinitionTemplateNumber"),
        ),
        (
            2,
            5,
            "6",
            dump_key(&r, 1, 382, 5, "dataRepresentationTemplateNumber"),
        ),
    ];
    for (f, (message, section, number, bytes)) in of.iter().zip(expect) {
        assert_eq!(severity(f), "suspicious");
        assert_eq!(f.location().message_index, Some(message));
        assert_eq!(f.location().section, Some(section));
        assert_eq!(f.found(), Some(number));
        assert_eq!(range(f), bytes);
    }
}

/// Where §3 starts in a one-message buffer: past §0's 16 octets and §1
/// (and §2, if any), by their lengths.
fn section_3(bytes: &[u8]) -> usize {
    let mut at = 16;
    loop {
        let len = u32::from_be_bytes(bytes[at..at + 4].try_into().expect("4")) as usize;
        if bytes[at + 4] == 3 {
            return at;
        }
        at += len;
    }
}

/// A shape of the Earth the reader cannot read as stated is a repair named
/// at its octets, with what was used in its place, on open (#2004).
#[test]
fn an_earth_shape_the_reader_replaces_is_a_repair_at_its_octets() {
    let original = read("tests/fixtures/eta_lambert_msg0.grib2");
    let s3 = section_3(&original);
    let clean = Grib2Reader::from_bytes(original.clone()).expect("opens");
    assert!(
        clean
            .findings()
            .iter()
            .all(|f| f.rule().id() != "grib2.code-table.value"),
        "{:#?}",
        clean.findings()
    );

    // Octet 15: a shape Code Table 3.2 reserves.
    let mut bytes = original.clone();
    bytes[s3 + 14] = 20;
    let found = Grib2Reader::from_bytes(bytes).expect("opens").findings();
    let f = one(&found, "grib2.code-table.value");
    assert_eq!(f.action(), ReaderAction::Repaired);
    assert_eq!(range(f), ((s3 + 14) as u64, 1));
    assert_eq!(f.found(), Some("20"));
    assert_eq!(f.used(), Some("6371229 m"));

    // Shape 1 with its radius, octets 16-20, coded missing.
    let mut bytes = original;
    bytes[s3 + 14] = 1;
    bytes[s3 + 15..s3 + 20].fill(0xFF);
    let found = Grib2Reader::from_bytes(bytes).expect("opens").findings();
    let f = one(&found, "grib2.code-table.value");
    assert_eq!(range(f), ((s3 + 15) as u64, 5));
    assert_eq!(f.found(), Some("missing"));
}

#[test]
fn a_reserved_code_table_value_is_refused_at_section_5() {
    let found = validate("code_table_reserved");
    let f = one(&found, "grib2.code-table.value");
    assert_eq!(severity(f), "fatal");
    assert_eq!(f.location().section, Some(5));
    assert!(f.message().contains("Code Table 5.7"), "{}", f.message());
    let d = dump("code_table_reserved");
    assert_eq!(range(f), dump_section(&d, 1, 0, 5));
}

#[test]
fn a_point_count_that_is_not_ni_by_nj_is_refused() {
    let found = validate("point_count");
    let f = one(&found, "grib2.grid.point-count");
    assert_eq!(severity(f), "fatal");
    assert_eq!(f.location().section, Some(3));
    let d = dump("point_count");
    assert_eq!(range(f), dump_key(&d, 1, 0, 3, "numberOfDataPoints"));
}

#[test]
fn a_pl_list_that_does_not_sum_to_the_point_count_is_refused() {
    let found = validate("pl_sum");
    let f = one(&found, "grib2.grid.pl-sum");
    assert_eq!(severity(f), "fatal");
    let d = dump("pl_sum");
    assert_eq!(range(f), dump_key(&d, 1, 0, 3, "numberOfDataPoints"));
    assert!(
        found
            .iter()
            .all(|f| f.rule().id() != "grib2.grid.point-count")
    );
}

#[test]
fn a_bitmap_short_of_the_grid_is_refused_at_section_6() {
    let found = validate("bitmap_short");
    let f = one(&found, "grib2.bitmap.length");
    assert_eq!(severity(f), "fatal");
    assert_eq!(f.location().section, Some(6));
    let d = dump("bitmap_short");
    assert_eq!(range(f), dump_section(&d, 1, 0, 6));
}

#[test]
fn indicator_254_with_no_earlier_bitmap_is_refused() {
    let found = validate("bitmap_previous_missing");
    let f = one(&found, "grib2.bitmap.previous");
    assert_eq!(severity(f), "fatal");
    let d = dump("first_field_base");
    assert_eq!(range(f), dump_section(&d, 1, 0, 6));
}

#[test]
fn section_7_short_of_the_values_is_refused() {
    let found = validate("data_short");
    let f = one(&found, "grib2.data.values");
    assert_eq!(severity(f), "fatal");
    assert_eq!(f.location().section, Some(7));
    let d = dump("data_short");
    assert_eq!(range(f), dump_section(&d, 1, 0, 7));
}

#[test]
fn a_stale_section_5_count_with_a_bitmap_is_repaired_on_decode() {
    let reader = Grib2Reader::from_bytes(fixture("values_count_bitmap")).expect("opens");
    assert!(
        reader.findings().is_empty(),
        "the bit map is read at decode"
    );
    // Twice: a field decoded again is reported once.
    reader.decode_message_values(0).expect("decodes");
    reader.decode_message_values(0).expect("decodes");
    let found = reader.findings();
    let f = one(&found, "grib2.data.count");
    assert_eq!(severity(f), "repaired");
    assert_eq!(f.found(), Some("400"));
    assert_eq!(f.used(), Some("372"));
    let d = dump("values_count_bitmap");
    assert_eq!(range(f), dump_key(&d, 1, 0, 5, "numberOfValues"));
    // The validator decodes every field, so it reports it too.
    let validated = validate("values_count_bitmap");
    assert_eq!(one(&validated, "grib2.data.count"), f);
}

#[test]
fn a_stale_section_5_count_without_a_bitmap_is_repaired_on_open() {
    let reader = Grib2Reader::from_bytes(fixture("values_count_no_bitmap")).expect("opens");
    let found = reader.findings();
    let f = one(&found, "grib2.data.count");
    assert_eq!(severity(f), "repaired");
    assert_eq!(f.found(), Some("495"));
    assert_eq!(f.expected(), Some("496"));
    let d = dump("values_count_no_bitmap");
    assert_eq!(range(f), dump_key(&d, 1, 0, 5, "numberOfValues"));
    let values = reader.decode_message_values(0).expect("decodes");
    assert_eq!(values.len(), 496);
}

#[test]
fn a_section_7_over_the_end_marker_is_read_as_written_and_named() {
    let reader = Grib2Reader::from_bytes(fixture("data_section_over_end")).expect("opens");
    let found = reader.findings();
    let f = one(&found, "grib2.section.length");
    assert_eq!(severity(f), "suspicious");
    assert_eq!(f.found(), Some("9"));
    let d = dump("data_section_over_end");
    assert_eq!(range(f), dump_key(&d, 1, 0, 7, "section7Length"));
}

/// The repair counts the octets of the `7777` that section 7 runs into, in
/// the singular for one.
#[test]
fn a_section_7_over_the_end_marker_counts_the_octets_it_runs_over() {
    let good = fixture("data_section_over_end");
    let d = dump("data_section_over_end");
    let (at, _) = dump_key(&d, 1, 0, 7, "section7Length");
    let at = at as usize;
    let room = (good.len() - 4 - at) as u32;
    for (over, octets) in [(1, "1 octet"), (2, "2 octets")] {
        let mut bytes = good.clone();
        let stated = room + over;
        bytes[at..at + 4].copy_from_slice(&stated.to_be_bytes());
        let reader = Grib2Reader::from_bytes(bytes).expect("opens");
        let found = reader.findings();
        assert_eq!(
            one(&found, "grib2.section.length").message(),
            format!(
                "section 7 states {stated} octets, which run {octets} into section 8's \
                 7777; the data are read as section 7 states"
            )
        );
    }
}

#[test]
fn bytes_outside_any_message_are_named_with_their_range() {
    let reader = Grib2Reader::from_bytes(fixture("outside_message")).expect("opens");
    let found = reader.findings();
    let of: Vec<(u64, u64)> = found
        .iter()
        .filter(|f| f.rule().id() == "fieldglass.grib2.outside-message")
        .map(range)
        .collect();
    // eccodes reads the one message of 191 bytes from the 208 and skips the
    // rest as well.
    assert!(dump("outside_message").contains("MESSAGE 1 ( length=191 )"));
    assert_eq!(of, vec![(0, 14), (205, 3)]);
    assert!(found.iter().all(|f| severity(f) == "repaired"));
}

#[test]
fn a_delimited_broken_message_is_stepped_over_to_the_next() {
    let found = validate("resume_after_delimited");
    assert_eq!(found.len(), 1, "{found:#?}");
    let f = one(&found, "grib2.section.order");
    assert_eq!(f.location().message_index, Some(1));
    assert_eq!(range(f), (191 + 121 + 4, 1));
    // The normal open refuses the whole file, as it did.
    assert!(Grib2Reader::from_bytes(fixture("resume_after_delimited")).is_err());
}

#[test]
fn an_undelimited_broken_message_is_searched_past() {
    let found = validate("resume_by_search");
    assert_eq!(found.len(), 1, "{found:#?}");
    let f = one(&found, "grib2.message.length");
    assert_eq!(range(f), (191 + 8, 8));
    assert!(
        f.message().contains("resumed at byte 382"),
        "says where the scan resumed: {}",
        f.message()
    );
}

/// A message whose §3 states a value this build does not read, the HEALPix
/// ordering 200 that Code Table 3.12 reserves for local use, is read and
/// gives no finding, as a template the build does not decode is: the file
/// breaks no rule, and eccodes 2.34.1 reads all three messages. The ordering
/// is refused where the grid is placed, not when the message is read (#2279),
/// so the normal open lists all three. The messages around it are read and
/// their fields decoded: the first's stale §5 count is repaired, and the
/// third's point count is refused at decode (#2266).
#[test]
fn a_healpix_ordering_this_build_does_not_read_gives_no_finding() {
    let d = dump("unread_between");
    assert!(d.starts_with("# grib_dump -O unread_between.grib2 (eccodes 2.34.1), exit 0"));
    assert!(d.contains("ordering = 200"), "{d}");
    let reader = Grib2Reader::from_bytes(fixture("unread_between")).expect("opens");
    assert_eq!(reader.messages().len(), 3);
    let refusal = reader.messages()[1]
        .placement_refusal()
        .expect("the ordering is refused where the grid is placed");
    assert!(
        matches!(
            refusal.kind(),
            fieldglass_grib2::FieldglassError::UnsupportedSection(_)
        ),
        "{refusal}"
    );
    let found = validate("unread_between");
    assert_eq!(found.len(), 3, "{found:#?}");
    // Each read message's §5 count disagrees with its §3: the first's §5 was
    // edited, the third's §3.
    let repaired: Vec<&Finding> = found
        .iter()
        .filter(|f| f.rule().id() == "grib2.data.count")
        .collect();
    let third = 191 + 725;
    assert_eq!(
        repaired
            .iter()
            .map(|f| (severity(f), f.location().message_index, range(f)))
            .collect::<Vec<_>>(),
        vec![
            ("repaired", Some(0), dump_key(&d, 1, 0, 5, "numberOfValues")),
            (
                "repaired",
                Some(2),
                dump_key(&d, 3, third, 5, "numberOfValues")
            ),
        ]
    );
    let refused = one(&found, "grib2.grid.point-count");
    assert_eq!(severity(refused), "fatal");
    assert_eq!(refused.location().message_index, Some(2));
    assert_eq!(
        range(refused),
        dump_key(&d, 3, third, 3, "numberOfDataPoints")
    );
}

/// An edit of a message: the section, the octet in it (from 1), and the
/// bytes written there.
type Edit<'a> = (u8, usize, &'a [u8]);

/// A finding as these tests compare it: the rule, the severity, the entry,
/// the bytes covered and the text.
type Seen = (String, &'static str, Option<usize>, (u64, u64), String);

/// `healpix_n4_ring.grib2` with its ordering (§3 octet 41) set to `ordering`
/// and `edit` applied.
fn healpix_with(ordering: u8, edit: Edit<'_>) -> Vec<u8> {
    let mut bytes = read("tests/fixtures/healpix_n4_ring.grib2");
    let start_of = |bytes: &[u8], n: u8| {
        let mut at = 16;
        loop {
            assert_ne!(&bytes[at..at + 4], b"7777", "no section {n}");
            if bytes[at + 4] == n {
                return at;
            }
            at += u32::from_be_bytes(bytes[at..at + 4].try_into().unwrap()) as usize;
        }
    };
    let s3 = start_of(&bytes, 3);
    assert_eq!(bytes[s3 + 40], 0, "the fixture is RING");
    let (section, octet, value) = edit;
    let at = start_of(&bytes, section) + octet - 1;
    bytes[at..at + value.len()].copy_from_slice(value);
    bytes[s3 + 40] = ordering;
    bytes
}

/// The `Nside` refusals name the rule each breaks (#2279): NESTED on an
/// `Nside` that is not a power of two, and 0, break what the template allows
/// (`grib2.section.other`); an `Nside` past 2^24 implies more points than
/// §3's four-octet count can state (`grib2.grid.point-count`). The first is
/// refused where the grid is placed, so the RING message before it is still
/// validated as entry 0.
#[test]
fn a_healpix_nside_refusal_names_its_rule() {
    let nside = |ordering: u8, value: u32| healpix_with(ordering, (3, 32, &value.to_be_bytes()));
    for (what, bytes, rule, entry) in [
        ("nested on Nside 3", nside(1, 3), "grib2.section.other", 1),
        ("Nside 0", nside(0, 0), "grib2.section.other", 1),
        ("Nside 2^30", nside(0, 1 << 30), "grib2.grid.point-count", 1),
    ] {
        let mut file = read("tests/fixtures/healpix_n4_ring.grib2");
        let start = file.len() as u64;
        file.extend_from_slice(&bytes);
        let found = Grib2Reader::validate(file).expect("in memory");
        let fatal: Vec<&Finding> = found.iter().filter(|f| severity(f) == "fatal").collect();
        assert_eq!(fatal.len(), 1, "{what}: {found:#?}");
        let f = fatal[0];
        assert_eq!(f.rule().id(), rule, "{what}: {f:#?}");
        assert_eq!(f.location().section, Some(3), "{what}");
        assert!(f.location().byte_offset.expect("placed") >= start, "{what}");
        assert_eq!(f.location().message_index, Some(entry), "{what}");
    }
}

/// A HEALPix ordering this build does not read leaves the rest of its
/// message checked (#2279): each fault after it gives the findings it gives
/// on the RING message, with ordering 200 (local use) as with 0. Before, the
/// ordering was refused while §3 was read, so the walk stopped there and
/// none of these was found.
#[test]
fn a_healpix_ordering_this_build_does_not_read_leaves_its_message_checked() {
    let edits: [(&str, Edit<'_>); 5] = [
        ("§4 number 6", (4, 5, &[6])),
        ("§5 length 99", (5, 1, &99u32.to_be_bytes())),
        ("§6 number 7", (6, 5, &[7])),
        ("§7 length 9999", (7, 1, &9999u32.to_be_bytes())),
        ("§3 point count 5", (3, 7, &5u32.to_be_bytes())),
    ];
    let seen = |bytes: Vec<u8>| -> Vec<Seen> {
        Grib2Reader::validate(bytes)
            .expect("in memory")
            .iter()
            .map(|f| {
                (
                    f.rule().id().to_string(),
                    severity(f),
                    f.location().message_index,
                    range(f),
                    f.message().to_string(),
                )
            })
            .collect()
    };
    for (what, edit) in edits {
        let ring = seen(healpix_with(0, edit));
        assert!(
            ring.iter().any(|f| f.1 == "fatal"),
            "{what}: a fatal finding on the RING message: {ring:#?}"
        );
        assert_eq!(seen(healpix_with(200, edit)), ring, "{what}");
    }
}

/// §1 stating a length shorter than its own 5-octet header is refused at
/// those four octets, in section 1, not at the message's `GRIB` (#2268).
#[test]
fn a_section_1_length_below_its_header_is_refused_at_its_length_octets() {
    let d = dump("section_1_length_short");
    let expected = dump_key(&d, 1, 0, 1, "section1Length");
    assert_eq!(expected, (16, 4));
    let found = validate("section_1_length_short");
    assert_eq!(found.len(), 1, "{found:#?}");
    let f = one(&found, "grib2.section.length");
    assert_eq!(severity(f), "fatal");
    assert_eq!(f.location().section, Some(1));
    assert_eq!(f.location().message_index, Some(0));
    assert_eq!(range(f), expected);
    // A length of 0 is the same refusal at the same octets.
    let mut bytes = fixture("section_1_length_short");
    bytes[16..20].copy_from_slice(&0u32.to_be_bytes());
    let found = Grib2Reader::validate(bytes).expect("in memory");
    let f = one(&found, "grib2.section.length");
    assert_eq!(f.location().section, Some(1));
    assert_eq!(range(f), expected);
}

/// A message whose §0 states 20 octets, §0 and §8 alone, has no room for
/// §1: it is refused at its length, §0 octets 9-16, and not as a §1 header
/// read from the `7777`.
#[test]
fn a_message_of_section_0_and_8_alone_is_refused_at_its_length() {
    let mut bytes = fixture("section_1_length_short")[..16].to_vec();
    bytes[8..16].copy_from_slice(&20u64.to_be_bytes());
    bytes.extend_from_slice(b"7777");
    let found = Grib2Reader::validate(bytes.clone()).expect("in memory");
    assert_eq!(found.len(), 1, "{found:#?}");
    let f = one(&found, "grib2.message.length");
    assert_eq!(severity(f), "fatal");
    assert_eq!(f.location().section, Some(0));
    assert_eq!(range(f), dump_key(&dump(R), 1, 0, 0, "totalLength"));
    let err = Grib2Reader::from_bytes(bytes).expect_err("no section 1");
    assert_eq!(err.rule().map(Rule::id), Some("grib2.message.length"));
}

/// A message whose §0 states 21 to 24 octets leaves fewer than the five of
/// §1's header between §0 and §8, so §1's length or number would be read
/// from the `7777`. It is refused at its length, as one of 20 is, and not as
/// a §1 that breaks a rule of its own (#2272). From 25 octets §1's header is
/// the file's own bytes, and a §1 that states more than is left is refused
/// at its length octets.
#[test]
fn a_message_with_no_room_for_section_1s_header_is_refused_at_its_length() {
    let total_length = dump_key(&dump(R), 1, 0, 0, "totalLength");
    for len in 20u64..=26 {
        let mut bytes = fixture("section_1_length_short")[..16].to_vec();
        bytes[8..16].copy_from_slice(&len.to_be_bytes());
        // As much of a §1 of 21 octets as fits before the `7777`.
        let head = [0, 0, 0, 21, 1];
        let room = len as usize - 20;
        bytes.extend_from_slice(&head[..room.min(5)]);
        bytes.resize(len as usize - 4, 0);
        bytes.extend_from_slice(b"7777");
        let found = Grib2Reader::validate(bytes.clone()).expect("in memory");
        assert_eq!(found.len(), 1, "{len}: {found:#?}");
        let f = &found[0];
        assert_eq!(severity(f), "fatal", "{len}");
        if len < 25 {
            assert_eq!(f.rule().id(), "grib2.message.length", "{len}: {f:#?}");
            assert_eq!(f.location().section, Some(0), "{len}");
            assert_eq!(range(f), total_length, "{len}");
            let room = match len {
                20 => "Section 0 and Section 8 alone, which leaves no room for Section 1",
                21 => {
                    "which leaves 1 octet between Section 0 and Section 8, no room for \
                       Section 1's 5-octet header"
                }
                22 => {
                    "which leaves 2 octets between Section 0 and Section 8, no room for \
                       Section 1's 5-octet header"
                }
                23 => {
                    "which leaves 3 octets between Section 0 and Section 8, no room for \
                       Section 1's 5-octet header"
                }
                _ => {
                    "which leaves 4 octets between Section 0 and Section 8, no room for \
                      Section 1's 5-octet header"
                }
            };
            assert_eq!(
                f.message(),
                format!("the message declares length {len}, {room}")
            );
        } else {
            assert_eq!(f.rule().id(), "grib2.section.length", "{len}: {f:#?}");
            assert_eq!(f.location().section, Some(1), "{len}");
            assert_eq!(range(f), (16, 4), "{len}");
        }
        let err = Grib2Reader::from_bytes(bytes).expect_err("no section 1");
        assert_eq!(err.rule().map(Rule::id), Some(f.rule().id()), "{len}");
    }
}

/// A refused message whose §0 states an end inside the file that is not a
/// `7777` has no end to step to: the scan searches on from its second byte,
/// and finds the message its stated length overlaps (#2272). Here the first
/// copy of `values_count_no_bitmap` states 10 octets more than it has, so its
/// stated end is inside the second copy, whose stale §5 count is repaired.
#[test]
fn a_stated_end_that_is_not_a_7777_is_searched_past() {
    let message = fixture("values_count_no_bitmap");
    let len = message.len() as u64;
    let mut file = message.clone();
    file[8..16].copy_from_slice(&(len + 10).to_be_bytes());
    file.extend_from_slice(&message);
    assert_ne!(&file[len as usize + 6..len as usize + 10], b"7777");
    let found = Grib2Reader::validate(file).expect("in memory");
    assert_eq!(found.len(), 2, "{found:#?}");
    let refused = &found[0];
    assert_eq!(severity(refused), "fatal");
    assert_eq!(refused.location().message_index, Some(0));
    assert!(
        refused.message().contains(&format!(
            "searched on from byte 1 for the next `GRIB` and resumed at byte {len}"
        )),
        "{}",
        refused.message()
    );
    let repaired = one(&found, "grib2.data.count");
    assert_eq!(repaired.location().message_index, Some(0));
    let d = dump("values_count_no_bitmap");
    let (at, n) = dump_key(&d, 1, 0, 5, "numberOfValues");
    assert_eq!(range(repaired), (len + at, n));
}

/// The search past a refused message only steps through its bytes: a `GRIB`
/// of another edition inside them is not named, as it is between messages
/// (`an_edition_other_than_2_is_named_at_its_octet`) (#2272).
#[test]
fn an_other_edition_inside_a_refused_message_is_not_named() {
    let message = fixture("values_count_no_bitmap");
    let mut file = message.clone();
    // A length below §0 and §8 has no end to step to, so the scan searches.
    file[8..16].copy_from_slice(&8u64.to_be_bytes());
    // A GRIB1 indicator in the refused message's §7.
    let s7 = 182;
    let mut grib1 = b"GRIB\0\0(\x01".to_vec();
    grib1.resize(8, 0);
    file.splice(s7..s7, grib1);
    let start = file.len() as u64;
    file.extend_from_slice(&message);
    let found = Grib2Reader::validate(file).expect("in memory");
    assert!(
        found
            .iter()
            .all(|f| f.rule().id() != "grib2.message.edition"),
        "{found:#?}"
    );
    let refused = one(&found, "grib2.message.length");
    assert!(
        refused
            .message()
            .contains(&format!("resumed at byte {start}")),
        "{}",
        refused.message()
    );
    // The message after it is read.
    assert_eq!(
        one(&found, "grib2.data.count").location().byte_offset,
        Some(start + 155 + 5)
    );
}

/// The scan holds §5's count of values to §3's points only where §6 says no
/// bit map applies (indicator 255). A field that reuses the bit map before
/// it (254) carries a §5 count of the points that bit map sets, which is
/// held to the bit map when it is read, so the open repairs nothing (#2272).
#[test]
fn a_reused_bitmap_leaves_the_section_5_count_to_the_decode() {
    let reader = Grib2Reader::from_bytes(read("tests/fixtures/multi_field_bitmap_254.grib2"))
        .expect("opens");
    // Entry 1 reuses entry 0's bit map, and its §5 counts 9 of the 12 points.
    let msg = reader.message(1).expect("entry 1");
    assert_eq!(
        (msg.drs().num_data_points, msg.gds().num_data_points),
        (9, 12)
    );
    assert!(reader.findings().is_empty(), "{:#?}", reader.findings());
    let found = Grib2Reader::validate(read("tests/fixtures/multi_field_bitmap_254.grib2"))
        .expect("in memory");
    assert!(found.is_empty(), "{found:#?}");
}

/// Template 5.1's count of values is not held to §3's points: a matrix at
/// each point holds more than one value, so the two differ on a valid
/// field (#2272). `matrix_reshape_16x31` with its §5 count changed gives no
/// repair of it, on open or when validated.
#[test]
fn a_matrix_fields_section_5_count_is_not_repaired() {
    let mut bytes = read("tests/fixtures/matrix_reshape_16x31.grib2");
    let s5 = 143;
    assert_eq!(bytes[s5 + 4], 5);
    assert_eq!(u16::from_be_bytes([bytes[s5 + 9], bytes[s5 + 10]]), 1);
    bytes[s5 + 5..s5 + 9].copy_from_slice(&495u32.to_be_bytes());
    let reader = Grib2Reader::from_bytes(bytes.clone()).expect("opens");
    assert_eq!(reader.message(0).expect("entry").drs().num_data_points, 495);
    assert!(reader.findings().is_empty(), "{:#?}", reader.findings());
    let found = Grib2Reader::validate(bytes).expect("in memory");
    assert!(
        found.iter().all(|f| f.rule().id() != "grib2.data.count"),
        "{found:#?}"
    );
}

/// A repeat that reaches §8 before its §6 is refused at §8, the four octets
/// `7777`, and not at the byte after the message. Its `message_index` is
/// the entry field 2 would have been, 1, as the normal open's error says
/// (ADR-0022 decision 5: the two carry the same facts) (#2268).
///
/// eccodes 2.34.1 aborts on the cut message, so its dump does not place §8;
/// the cut message ends where its §0 says, 258 bytes, and every §8 eccodes
/// dumps is four octets.
#[test]
fn a_repeat_cut_short_is_refused_at_section_8() {
    let bytes = fixture("repeat_cut_short");
    let total = u64::from_be_bytes(bytes[8..16].try_into().expect("8"));
    assert_eq!(total, 258);
    assert!(dump("repeat_cut_short").contains("SECTION_8 ( length=4,"));
    let found = validate("repeat_cut_short");
    assert_eq!(found.len(), 1, "{found:#?}");
    let f = one(&found, "grib2.section.repeat");
    assert_eq!(severity(f), "fatal");
    assert_eq!(f.location().section, Some(8));
    assert_eq!(f.location().field_in_message, Some(2));
    assert_eq!(f.location().message_index, Some(1));
    let err = Grib2Reader::from_bytes(bytes.clone()).expect_err("cut short");
    let at = err.location().expect("located");
    assert_eq!(at.message_index, f.location().message_index);
    assert_eq!(at.field_in_message, f.location().field_in_message);
    assert_eq!(range(f), (total - 4, 4));
    assert_eq!(&bytes[254..258], b"7777");
    // The message after it is read: it is entry 0.
    let rest = Grib2Reader::from_bytes(bytes[258..].to_vec()).expect("R opens");
    assert_eq!(rest.message_count(), 1);
}

/// The validator's findings are the reader's: the refusal a normal open
/// returns names the same rule as the validator's fatal finding.
#[test]
fn a_refusal_names_the_rule_its_fatal_finding_cites() {
    for (name, rule) in [
        ("total_length_too_small", "grib2.message.length"),
        ("end_marker_missing", "grib2.message.end-marker"),
        ("section_length_past_message", "grib2.section.length"),
        ("section_order", "grib2.section.order"),
        ("repeat_begins_at_5", "grib2.section.repeat"),
        ("section_1_length_short", "grib2.section.length"),
        ("repeat_cut_short", "grib2.section.repeat"),
    ] {
        let err = Grib2Reader::from_bytes(fixture(name)).expect_err(name);
        assert_eq!(err.rule().map(Rule::id), Some(rule), "{name}: {err}");
    }
    for (name, rule) in [
        ("point_count", "grib2.grid.point-count"),
        ("pl_sum", "grib2.grid.pl-sum"),
        ("bitmap_short", "grib2.bitmap.length"),
        ("bitmap_previous_missing", "grib2.bitmap.previous"),
        ("data_short", "grib2.data.values"),
        ("code_table_reserved", "grib2.code-table.value"),
    ] {
        let reader = Grib2Reader::from_bytes(fixture(name)).expect(name);
        let err = reader.decode_message_values(0).expect_err(name);
        assert_eq!(err.rule().map(Rule::id), Some(rule), "{name}: {err}");
    }
}

/// Every GRIB2 fixture committed in the workspace that the reader opens and
/// decodes without a refusal gives no `fatal` finding (#2004's acceptance),
/// and every one it refuses gives at least one, which cites its rule. The
/// fixtures the reader refuses are pinned, so a clean fixture that starts
/// being refused fails here rather than being counted as broken, and so are
/// the findings of the clean ones, by rule and count.
///
/// The other crates' fixtures are read when they are there. A published
/// `.crate` carries only this crate's own, so there the sweep is of those;
/// in the repository every directory must be readable.
#[test]
fn every_committed_fixture_that_decodes_gives_no_fatal_finding() {
    let mut siblings = vec![
        "../fieldglass/tests/fixtures",
        "../fieldglass-grib1/tests/other_edition",
    ];
    if cfg!(not(target_family = "wasm")) {
        siblings.push("../../extension/src/test/fixtures");
    }
    let present = siblings
        .iter()
        .filter(|d| std::path::Path::new(d).is_dir())
        .count();
    // All or none: a repository missing one of them is a broken checkout,
    // not a published crate.
    assert!(
        present == 0 || present == siblings.len(),
        "only {present} of {siblings:?} are readable"
    );
    let packaged = present == 0;
    let mut dirs = vec!["tests/fixtures", "tests/validator_fixtures"];
    if !packaged {
        dirs.extend(siblings);
    }
    let mut clean = 0;
    let mut refused = Vec::new();
    let mut noted = Vec::new();
    for &dir in &dirs {
        let Ok(entries) = std::fs::read_dir(dir) else {
            panic!("{dir} is not readable");
        };
        for entry in entries {
            let path = entry.expect("entry").path();
            let name = path.display().to_string();
            if !(name.ends_with(".grib2") || name.ends_with(".grb2")) {
                continue;
            }
            let bytes = read(&name);
            // A file of one message repeated decodes when its first copy
            // does: the budget fixtures are eight copies of a field that
            // fills a gigabyte.
            let decodes = Grib2Reader::from_bytes(first_of_copies(&bytes).to_vec())
                .ok()
                .is_some_and(|r| (0..r.message_count()).all(|i| decodes(&r, i)));
            let found = Grib2Reader::validate(bytes).expect("in memory");
            // No committed file but the one built for it reaches the budget
            // of decoded points (#2267).
            assert_eq!(
                found
                    .iter()
                    .any(|f| f.rule().id() == "fieldglass.grib2.validation-budget"),
                name.ends_with("/validation_budget_decoded.grib2")
                    || name.ends_with("/validation_budget_refused.grib2"),
                "{name}"
            );
            let fatal: Vec<&Finding> = found.iter().filter(|f| severity(f) == "fatal").collect();
            if decodes {
                clean += 1;
                assert!(fatal.is_empty(), "{name}: {fatal:#?}");
                let file = path.file_name().expect("file").to_string_lossy();
                let kinds = rule_counts(&found);
                if !kinds.is_empty() {
                    noted.push((format!("{dir}/{file}"), kinds));
                }
            } else {
                assert!(
                    !fatal.is_empty(),
                    "{name} is refused, and validate cites no rule"
                );
                let rules = RULES.iter().map(|r| r.id()).collect::<Vec<_>>();
                for f in &fatal {
                    assert!(rules.contains(&f.rule().id()), "{name}: {f:#?}");
                }
                let file = path.file_name().expect("file").to_string_lossy();
                refused.push(format!("{dir}/{file}"));
            }
        }
    }
    refused.sort();
    assert!(clean > 100, "only {clean} clean fixtures found");
    let pinned: Vec<&str> = REFUSED_FIXTURES
        .iter()
        .copied()
        .filter(|f| dirs.iter().any(|d| f.starts_with(&format!("{d}/"))))
        .collect();
    assert_eq!(refused, pinned);
    // And what the clean ones give that is not fatal, so that a check which
    // starts or stops repairing or naming something on a valid file fails
    // here (#2272).
    noted.sort();
    let pinned: Vec<(String, Vec<(String, usize)>)> = CLEAN_FIXTURE_FINDINGS
        .iter()
        .filter(|(f, _)| dirs.iter().any(|d| f.starts_with(&format!("{d}/"))))
        .map(|(f, kinds)| {
            let kinds = kinds.iter().map(|&(r, n)| (r.to_string(), n)).collect();
            ((*f).to_string(), kinds)
        })
        .collect();
    assert_eq!(noted, pinned);
}

/// How many findings of each rule `found` holds, by rule.
fn rule_counts(found: &[Finding]) -> Vec<(String, usize)> {
    let mut out: Vec<(String, usize)> = Vec::new();
    for f in found {
        match out.iter_mut().find(|(r, _)| r == f.rule().id()) {
            Some((_, n)) => *n += 1,
            None => out.push((f.rule().id().to_string(), 1)),
        }
    }
    out.sort();
    out
}

/// The findings of each committed fixture that decodes, by rule, for every
/// such fixture that has any, sorted as the directory walk names them. None
/// is `fatal`. The spectral fixtures were built for their count repairs, the
/// two local templates are numbers Code Table 5.0 reserves, the
/// eccodes-layout template 5.1 is read in that layout (#2611), and the
/// validator fixtures each break the rule they are named for.
const CLEAN_FIXTURE_FINDINGS: &[(&str, &[(&str, usize)])] = &[
    (
        "../../extension/src/test/fixtures/spectral_simple_t383.grib2",
        &[("grib2.data.count", 1)],
    ),
    (
        "tests/fixtures/jpeg2000_local_40000.grib2",
        &[("grib2.template.number", 1)],
    ),
    (
        "tests/fixtures/matrix_simple_eccodes_layout.grib2",
        &[("grib2.section.length", 1)],
    ),
    (
        "tests/fixtures/png_local_40010.grib2",
        &[("grib2.template.number", 1)],
    ),
    (
        "tests/fixtures/spectral_complex_t63_data_long.grib2",
        &[("grib2.data.count", 1)],
    ),
    (
        "tests/fixtures/spectral_complex_t63_points_100.grib2",
        &[("grib2.data.count", 1)],
    ),
    (
        "tests/fixtures/spectral_complex_t63_ts_100.grib2",
        &[("grib2.data.count", 1)],
    ),
    (
        "tests/fixtures/spectral_complex_t63_values_100.grib2",
        &[("grib2.data.count", 1)],
    ),
    (
        "tests/fixtures/spectral_complex_t63_values_9999.grib2",
        &[("grib2.data.count", 1)],
    ),
    (
        "tests/fixtures/spectral_simple_t383.grib2",
        &[("grib2.data.count", 1)],
    ),
    (
        "tests/fixtures/spectral_simple_t63_data_long.grib2",
        &[("grib2.data.count", 1)],
    ),
    (
        "tests/fixtures/spectral_simple_t63_values_100.grib2",
        &[("grib2.data.count", 1)],
    ),
    (
        "tests/validator_fixtures/data_section_over_end.grib2",
        &[("grib2.section.length", 1)],
    ),
    (
        "tests/validator_fixtures/edition_3.grib2",
        &[
            ("fieldglass.grib2.outside-message", 1),
            ("grib2.message.edition", 1),
        ],
    ),
    (
        "tests/validator_fixtures/outside_message.grib2",
        &[("fieldglass.grib2.outside-message", 2)],
    ),
    (
        "tests/validator_fixtures/templates_reserved.grib2",
        &[("grib2.template.number", 3)],
    ),
    (
        "tests/validator_fixtures/validation_budget_decoded.grib2",
        &[("fieldglass.grib2.validation-budget", 1)],
    ),
    (
        "tests/validator_fixtures/values_count_bitmap.grib2",
        &[("grib2.data.count", 1)],
    ),
    (
        "tests/validator_fixtures/values_count_no_bitmap.grib2",
        &[("grib2.data.count", 1)],
    ),
];

/// The first message of `bytes` when `bytes` is that message repeated, and
/// otherwise all of `bytes`.
fn first_of_copies(bytes: &[u8]) -> &[u8] {
    let Some(len) = bytes
        .get(8..16)
        .and_then(|l| usize::try_from(u64::from_be_bytes(l.try_into().ok()?)).ok())
    else {
        return bytes;
    };
    let copies = bytes.starts_with(b"GRIB")
        && len > 16
        && len < bytes.len()
        && bytes.len().is_multiple_of(len)
        && bytes.chunks(len).all(|m| m == &bytes[..len]);
    if copies { &bytes[..len] } else { bytes }
}

/// The committed fixtures the reader refuses, as the directory walk names
/// them, sorted.
const REFUSED_FIXTURES: &[&str] = &[
    // Its decoy section 0 is skipped only by a session, which starts the
    // reader where detection found the message (#2265), and by
    // `validate_starting_at` from there (#2326); `validate`, which reads
    // from byte 0, stops at the decoy.
    "../fieldglass/tests/fixtures/decoy_then_grib2.grib2",
    "../fieldglass/tests/fixtures/error_classes.grib2",
    "tests/fixtures/healpix_n4_ring_refused.grib2",
    "tests/fixtures/spectral_complex_t63_data_short.grib2",
    "tests/fixtures/spectral_simple_t63_data_short.grib2",
    "tests/validator_fixtures/bitmap_previous_missing.grib2",
    "tests/validator_fixtures/bitmap_short.grib2",
    "tests/validator_fixtures/code_table_reserved.grib2",
    "tests/validator_fixtures/data_packing.grib2",
    "tests/validator_fixtures/data_short.grib2",
    "tests/validator_fixtures/end_marker_missing.grib2",
    "tests/validator_fixtures/pl_sum.grib2",
    "tests/validator_fixtures/point_count.grib2",
    "tests/validator_fixtures/point_limit.grib2",
    "tests/validator_fixtures/repeat_begins_at_5.grib2",
    "tests/validator_fixtures/repeat_cut_short.grib2",
    "tests/validator_fixtures/resume_after_delimited.grib2",
    "tests/validator_fixtures/resume_by_search.grib2",
    "tests/validator_fixtures/section_1_length_short.grib2",
    "tests/validator_fixtures/section_length_past_message.grib2",
    "tests/validator_fixtures/section_order.grib2",
    "tests/validator_fixtures/template_value.grib2",
    "tests/validator_fixtures/total_length_past_end.grib2",
    "tests/validator_fixtures/total_length_too_small.grib2",
    "tests/validator_fixtures/unread_between.grib2",
    "tests/validator_fixtures/validation_budget_refused.grib2",
];

/// Whether entry `i` decodes, or is refused only as a template this build
/// does not read, by the public route for its kind of field. A grid past
/// the point limit is refused as unsupported and is still its rule's fatal
/// finding (#2556), so it does not decode.
fn decodes(reader: &Grib2Reader, i: usize) -> bool {
    let msg = reader.message(i).expect("entry");
    let result = if let Some(e) = msg.placement_refusal() {
        Err(e)
    } else if msg.gds().spherical_harmonic().is_some() {
        reader.decode_spectral_message(i).map(drop)
    } else if msg.gds().bifourier().is_some() {
        reader.decode_bifourier_message(i).map(drop)
    } else if msg
        .drs()
        .matrix_simple()
        .is_some_and(|t| t.matrix_bitmaps_present != 0)
    {
        reader.decode_matrix_message(i).map(drop)
    } else {
        reader.decode_message_values(i).map(drop)
    };
    match result {
        Ok(()) => true,
        Err(e) => {
            !matches!(
                e.kind(),
                fieldglass_grib2::FieldglassError::Parse(_)
                    | fieldglass_grib2::FieldglassError::InvalidMagic { .. }
            ) && e.rule().map(Rule::id) != Some("fieldglass.grib2.point-limit")
        }
    }
}

/// No edition-2 message is in the file, so a GRIB2 reader reads none and
/// names the bytes, and the header's edition octet breaks the edition rule;
/// the indicator's own check, which a caller asks of a file's first 16
/// bytes, refuses the edition and names the same rule.
#[test]
fn an_edition_other_than_2_is_named_at_its_octet() {
    let bytes = fixture("edition_3");
    let err = fieldglass_grib2::parse_indicator(&bytes).expect_err("edition 3");
    assert_eq!(err.rule().map(Rule::id), Some("grib2.message.edition"));
    let found = validate("edition_3");
    let f = one(&found, "fieldglass.grib2.outside-message");
    assert_eq!(range(f), (0, 191));
    let f = one(&found, "grib2.message.edition");
    assert_eq!(f.action(), ReaderAction::Ignored);
    assert_eq!(range(f), (7, 1));
    assert_eq!(f.found(), Some("3"));
    assert_eq!(f.expected(), Some("2"));
    // A GRIB1 indicator (a 3-octet length, then edition 1) between two
    // edition-2 messages is named the same way, on open as well as when
    // validating.
    let mut grib1 = b"GRIB  (".to_vec();
    grib1.resize(40, 0);
    let grib2 = read("tests/fixtures/regular_latlon_surface.grib2");
    let mut file = grib2.clone();
    file.extend_from_slice(&grib1);
    file.extend_from_slice(&grib2);
    let found = Grib2Reader::from_bytes(file).expect("opens").findings();
    let f = one(&found, "grib2.message.edition");
    assert_eq!(range(f), ((grib2.len() + 7) as u64, 1));
    assert_eq!(f.found(), Some("1"));
}

/// A refusal of a rule met after more repairs of it than the cap is still
/// listed, as a `fatal` finding after them, and the repairs past the cap are
/// counted: the two are capped apart (ADR-0022).
#[test]
fn a_refusal_is_listed_after_more_repairs_of_its_rule_than_the_cap() {
    let original = read("tests/fixtures/eta_lambert_msg0.grib2");
    let s3 = section_3(&original);
    // A shape of the Earth Code Table 3.2 reserves: repaired.
    let mut repaired = original;
    repaired[s3 + 14] = 20;
    let extra = 3;
    let mut file = Vec::new();
    for _ in 0..fieldglass_core::FINDINGS_PER_RULE + extra {
        file.extend_from_slice(&repaired);
    }
    // A value Code Table 5.7 reserves: refused, by the same rule.
    file.extend_from_slice(&fixture("code_table_reserved"));
    let found = Grib2Reader::validate(file).expect("in memory");
    let of: Vec<&Finding> = found
        .iter()
        .filter(|f| f.rule().id() == "grib2.code-table.value")
        .collect();
    assert_eq!(of.len(), fieldglass_core::FINDINGS_PER_RULE + 1);
    let refusal = of.last().expect("the refusal");
    assert_eq!(severity(refusal), "fatal");
    assert_eq!(refusal.location().section, Some(5));
    let last_repair = of[of.len() - 2];
    assert_eq!(last_repair.action(), ReaderAction::Repaired);
    assert_eq!(last_repair.unlisted(), extra as u64);
}

#[test]
fn a_grid_past_the_point_cap_is_refused_and_not_repaired() {
    let found = validate("point_limit");
    let f = one(&found, "fieldglass.grib2.point-limit");
    assert_eq!(severity(f), "fatal");
    assert_eq!(range(f), dump_section(&dump(R), 1, 0, 3));
    assert!(
        found.iter().all(|f| f.rule().id() != "grib2.data.count"),
        "a count is not repaired to a grid that is never read: {found:#?}"
    );
}

/// `fieldglass.grib2.matrix-cell-limit` (#2572): `matrix_reshape_16x31.grib2`,
/// a template 5.1 matrix of 1 x 2 values at each of 496 points, with §5
/// octets 27-30, NR and NC as WMO's table places them (#2611), set to 65535,
/// and a §6 bit map setting no point. Built here,
/// not by the fixture script, because eccodes has no `grib_dump` of it to
/// record: it crashes on a true matrix in its own layout and misreads this
/// one, in WMO's, as flat (#2611). Its sections hold
/// all they state, so the refusal is the reader's limit, covering §5, whose
/// NR and NC size the matrix.
#[test]
fn a_matrix_past_the_cell_cap_is_refused_at_section_5() {
    let base = read("tests/fixtures/matrix_reshape_16x31.grib2");
    let mut sections = std::collections::HashMap::new();
    let mut at = 16;
    while &base[at..at + 4] != b"7777" {
        let len = u32::from_be_bytes(base[at..at + 4].try_into().expect("4")) as usize;
        sections.insert(base[at + 4], at..at + len);
        at += len;
    }
    let (s5, s6, s7) = (&sections[&5], &sections[&6], &sections[&7]);
    let mut file = base[..s6.start].to_vec();
    file[s5.start + 5..s5.start + 9].copy_from_slice(&0u32.to_be_bytes()); // no point has values
    file[s5.start + 22..s5.start + 26].copy_from_slice(&0u32.to_be_bytes()); // coded values
    file[s5.start + 26..s5.start + 30].fill(0xFF); // NR, NC
    file.extend_from_slice(&(6u32 + 62).to_be_bytes());
    file.extend_from_slice(&[6, 0]); // §6, a bit map follows
    file.resize(file.len() + 62, 0); // 496 points, none present
    file.extend_from_slice(&[0, 0, 0, 5, 7]); // an empty §7
    file.extend_from_slice(&base[s7.end..]); // 7777
    let total = file.len() as u64;
    file[8..16].copy_from_slice(&total.to_be_bytes());

    let found = Grib2Reader::validate(file).expect("in memory");
    let f = one(&found, "fieldglass.grib2.matrix-cell-limit");
    assert_eq!(severity(f), "fatal");
    assert_eq!(f.action(), ReaderAction::Refused);
    assert_eq!(f.location().section, Some(5));
    assert_eq!(range(f), (s5.start as u64, s5.len() as u64));
    assert!(
        f.message()
            .ends_with("The file may be fine, or it may be damaged."),
        "{}",
        f.message()
    );
    assert_eq!(found.len(), 1, "{found:#?}");
}

/// The sections of the one message in `bytes`, each by its number.
fn sections_of(bytes: &[u8]) -> std::collections::HashMap<u8, std::ops::Range<usize>> {
    let mut sections = std::collections::HashMap::new();
    let mut at = 16;
    while &bytes[at..at + 4] != b"7777" {
        let len = u32::from_be_bytes(bytes[at..at + 4].try_into().expect("4")) as usize;
        sections.insert(bytes[at + 4], at..at + len);
        at += len;
    }
    sections
}

/// `fieldglass.grib2.truncation-limit` (#2607): `spectral_simple_t63.grib2`
/// with §3.50's J, K and M (octets 15-26) set to 10000, §5's bits per value
/// to 0, and §7 emptied. A constant field needs no data, so its sections
/// hold all they state, and the refusal is the reader's limit, covering
/// §3, whose truncation sizes it. With 8 bits a value, the empty §7 is
/// damage instead, found first.
#[test]
fn a_truncation_past_the_cap_is_refused_at_section_3() {
    let base = read("tests/fixtures/spectral_simple_t63.grib2");
    let sections = sections_of(&base);
    let (s3, s5, s7) = (&sections[&3], &sections[&5], &sections[&7]);
    let build = |bits: u8| {
        let mut file = base[..s7.start].to_vec();
        for at in [14, 18, 22] {
            file[s3.start + at..s3.start + at + 4].copy_from_slice(&10_000u32.to_be_bytes());
        }
        file[s5.start + 19] = bits;
        file.extend_from_slice(&[0, 0, 0, 5, 7]); // an empty §7
        file.extend_from_slice(&base[s7.end..]); // 7777
        let total = file.len() as u64;
        file[8..16].copy_from_slice(&total.to_be_bytes());
        file
    };

    let found = Grib2Reader::validate(build(0)).expect("in memory");
    let f = one(&found, "fieldglass.grib2.truncation-limit");
    assert_eq!(severity(f), "fatal");
    assert_eq!(f.action(), ReaderAction::Refused);
    assert_eq!(f.location().section, Some(3));
    assert_eq!(range(f), (s3.start as u64, s3.len() as u64));
    assert!(
        f.message()
            .ends_with("The file may be fine, or it may be damaged."),
        "{}",
        f.message()
    );
    // §3 and §5 still state T63's 4,160 values, which the message list
    // names, and nothing else is refused.
    assert!(
        found.iter().all(|g| g.action() != ReaderAction::Refused
            || g.rule().id() == "fieldglass.grib2.truncation-limit"),
        "{found:#?}"
    );

    let found = Grib2Reader::validate(build(8)).expect("in memory");
    let f = one(&found, "grib2.data.values");
    assert_eq!(f.location().section, Some(7));
    assert!(
        !found
            .iter()
            .any(|g| g.rule().id() == "fieldglass.grib2.truncation-limit"),
        "{found:#?}"
    );
}

/// `fieldglass.grib2.bifourier-limit` (#2607): `bifourier_rectangle_keepaxes.grib2`,
/// a 3 x 4 rectangle, with §3's N and M (octets 16-23) set to 4096, a
/// rectangle of 67,141,636 coefficients, and §3's and §5's counts and §5's
/// bits per value set to match it and 0. The coefficients past the
/// unpacked subset take no bits, so §7 holds all they state, and the
/// refusal is the reader's limit at §3. With §5 counting four fewer, the
/// rectangle and §5 disagree, which is damage, found first.
#[test]
fn a_bifourier_field_past_the_cap_is_refused_at_section_3() {
    let base = read("tests/fixtures/bifourier_rectangle_keepaxes.grib2");
    let sections = sections_of(&base);
    let (s3, s5) = (&sections[&3], &sections[&5]);
    let rect: u32 = 4 * 4097 * 4097;
    let build = |count: u32| {
        let mut file = base.clone();
        file[s3.start + 6..s3.start + 10].copy_from_slice(&rect.to_be_bytes());
        file[s3.start + 15..s3.start + 19].copy_from_slice(&4096u32.to_be_bytes());
        file[s3.start + 19..s3.start + 23].copy_from_slice(&4096u32.to_be_bytes());
        file[s5.start + 5..s5.start + 9].copy_from_slice(&count.to_be_bytes());
        file[s5.start + 19] = 0;
        file
    };

    let found = Grib2Reader::validate(build(rect)).expect("in memory");
    let f = one(&found, "fieldglass.grib2.bifourier-limit");
    assert_eq!(severity(f), "fatal");
    assert_eq!(f.action(), ReaderAction::Refused);
    assert_eq!(f.location().section, Some(3));
    assert_eq!(range(f), (s3.start as u64, s3.len() as u64));
    assert!(
        f.message()
            .starts_with("bi-Fourier truncation N=4096 M=4096 spans 67141636 coefficients"),
        "{}",
        f.message()
    );
    assert_eq!(
        found
            .iter()
            .filter(|g| g.action() == ReaderAction::Refused)
            .count(),
        1,
        "{found:#?}"
    );

    let found = Grib2Reader::validate(build(rect - 4)).expect("in memory");
    assert!(
        found.iter().any(|g| g.action() == ReaderAction::Refused
            && g.message()
                .contains("truncation reconstructs 67141636 coefficients")),
        "{found:#?}"
    );
    assert!(
        !found
            .iter()
            .any(|g| g.rule().id() == "fieldglass.grib2.bifourier-limit"),
        "{found:#?}"
    );
}

#[test]
fn a_template_value_that_is_no_grid_is_refused_at_section_3() {
    let found = validate("template_value");
    let f = one(&found, "grib2.section.other");
    assert_eq!(severity(f), "fatal");
    assert_eq!(f.location().section, Some(3));
    let base = dump("base_healpix_n4_ring");
    assert_eq!(range(f), dump_section(&base, 1, 0, 3));
    // The value it is about sits inside that range.
    let (nside, _) = dump_key(&base, 1, 0, 3, "Nside");
    assert!(range(f).0 < nside && nside < range(f).0 + range(f).1);
}

#[test]
fn a_packed_stream_that_does_not_decode_is_refused_at_section_7() {
    let found = validate("data_packing");
    let f = one(&found, "grib2.data.other");
    assert_eq!(severity(f), "fatal");
    assert_eq!(f.location().section, Some(7));
    assert_eq!(
        range(f),
        dump_section(&dump("base_png_eta_lambert"), 1, 0, 7)
    );
}

/// The validation budget (#2267): eight complex-packed fields of 67,108,864
/// points in 1,784 bytes, each 67,108,864 groups of one point and width 0,
/// which decode to that many values and whose check steps through that many
/// groups (#2314). The first is checked, so a budget is one field of the cap
/// at least, and the second is where checking stops, with one reader-limit
/// finding at its §7, so the other seven are never checked.
#[test]
fn a_file_that_states_more_points_than_its_budget_stops_decoding_at_the_field_past_it() {
    let found = validate("validation_budget_decoded");
    let f = one(&found, "fieldglass.grib2.validation-budget");
    assert_eq!(f.action(), ReaderAction::Ignored);
    assert_eq!(severity(f), "repaired");
    assert_eq!(f.location().message_index, Some(1));
    assert_eq!(f.location().section, Some(7));
    assert_eq!(
        range(f),
        dump_section(&dump("validation_budget_decoded"), 2, 223, 7)
    );
    // The two fields counted, against one field of the cap: 1,784 bytes buy
    // fewer than that.
    assert_eq!(f.found(), Some("134217728"));
    assert_eq!(f.expected(), Some("67108864"));
    assert!(f.message().contains("6 fields after it"), "{}", f.message());
    assert_eq!(found.len(), 1, "{found:#?}");
}

/// The file of the issue: eight constant fields of 67,108,864 points in
/// 1,528 bytes. A constant field is checked without filling in its values
/// and counts at nothing, so all eight are checked, nothing is filled in,
/// and the budget is never reached (2.5 s on master in a release build, a
/// millisecond here).
#[test]
fn a_constant_field_is_checked_without_its_values_and_counts_at_nothing() {
    assert!(validate("validation_budget").is_empty());
    // Its checks are a decode's: the constant fields of a file that states
    // a point count that is not Ni x Nj are refused as a decode refuses them,
    // after any number of others.
    let mut file = fixture("validation_budget");
    file.extend_from_slice(&fixture("point_count"));
    let found = Grib2Reader::validate(file).expect("in memory");
    let f = one(&found, "grib2.grid.point-count");
    assert_eq!(f.location().message_index, Some(8));
    assert_eq!(severity(f), "fatal");
}

/// The budget grows with the file, at 64 points a byte: the same eight
/// fields followed by enough bytes for 134,217,728 points are decoded two
/// fields deep, and the third is where decoding stops.
#[test]
fn the_budget_is_64_points_for_each_byte_of_the_file() {
    let mut file = fixture("validation_budget_decoded");
    file.resize(2 * fieldglass_core::MAX_FIELD_POINTS / 64, 0);
    let found = Grib2Reader::validate(file).expect("in memory");
    let f = one(&found, "fieldglass.grib2.validation-budget");
    assert_eq!(f.location().message_index, Some(2));
    assert_eq!(f.expected(), Some("134217728"));
    assert_eq!(f.found(), Some("201326592"));
    // One byte fewer buys one field.
    let mut file = fixture("validation_budget_decoded");
    file.resize(2 * fieldglass_core::MAX_FIELD_POINTS / 64 - 1, 0);
    let found = Grib2Reader::validate(file).expect("in memory");
    let f = one(&found, "fieldglass.grib2.validation-budget");
    assert_eq!(f.location().message_index, Some(1));
}

/// Past the budget, no field's values are decoded, so a field whose §7 is
/// short is not refused; the check a session makes before the values still
/// runs, so a HEALPix grid that cannot be placed still is.
#[test]
fn past_the_budget_the_values_are_not_decoded_and_the_placement_is_still_checked() {
    let mut file = fixture("validation_budget_decoded");
    file.extend_from_slice(&read("tests/fixtures/healpix_n4_ring_refused.grib2"));
    file.extend_from_slice(&fixture("data_short"));
    let found = Grib2Reader::validate(file).expect("in memory");
    let f = one(&found, "fieldglass.grib2.validation-budget");
    assert_eq!(f.location().message_index, Some(1));
    // Six more of the budget fixture's, the three of the HEALPix file and
    // the short one.
    assert!(
        f.message().contains("10 fields after it"),
        "{}",
        f.message()
    );
    let placed: Vec<Option<usize>> = found
        .iter()
        .filter(|f| f.rule().id() == "grib2.code-table.value")
        .map(|f| f.location().message_index)
        .collect();
    assert_eq!(placed, [Some(8), Some(9)], "{found:#?}");
    assert!(
        found.iter().all(|f| f.rule().id() != "grib2.data.values"),
        "{found:#?}"
    );
    // Validated on its own, that last field is refused at decode.
    one(&validate("data_short"), "grib2.data.values");
}

/// A field counts at what its sections state whether or not it decodes:
/// one stated past the cap is counted at the cap and refused, and then the
/// next field is past the budget of a small file. Then a field that would
/// decode, and the fixture the conformance suite runs: two refused alike,
/// the second not reached.
#[test]
fn a_refused_field_counts_against_the_budget() {
    let mut file = fixture("validation_budget_refused")[..223].to_vec();
    file.extend_from_slice(&fixture("validation_budget_decoded")[..223]);
    let found = Grib2Reader::validate(file).expect("in memory");
    let f = one(&found, "fieldglass.grib2.point-limit");
    assert_eq!(f.location().message_index, Some(0));
    let f = one(&found, "fieldglass.grib2.validation-budget");
    assert_eq!(f.location().message_index, Some(1));
    let found = validate("validation_budget_refused");
    let f = one(&found, "fieldglass.grib2.point-limit");
    assert_eq!(f.location().message_index, Some(0));
    let f = one(&found, "fieldglass.grib2.validation-budget");
    assert_eq!(f.location().message_index, Some(1));
    assert_eq!(
        range(f),
        dump_section(&dump("validation_budget_refused"), 2, 223, 7)
    );
    assert_eq!(found.len(), 2, "{found:#?}");
    // A constant field refused the same way counts at nothing, as it would
    // decoded.
    let mut file = fixture("point_limit");
    file.extend_from_slice(&fixture("validation_budget_decoded")[..223]);
    let found = Grib2Reader::validate(file).expect("in memory");
    one(&found, "fieldglass.grib2.point-limit");
    assert!(
        found
            .iter()
            .all(|f| f.rule().id() != "fieldglass.grib2.validation-budget"),
        "{found:#?}"
    );
}

/// Where entry `entry` of a file of one-field GRIB2 messages starts.
fn message_start(file: &[u8], entry: usize) -> usize {
    (0..entry).fold(0, |at, _| {
        at + u64::from_be_bytes(file[at + 8..at + 16].try_into().expect("8 octets")) as usize
    })
}

/// Where the §5 of entry `entry` of a file of one-field GRIB2 messages
/// starts.
fn section_5_of(file: &[u8], entry: usize) -> usize {
    let mut section = message_start(file, entry) + 16;
    while file[section + 4] != 5 {
        section +=
            u32::from_be_bytes(file[section..section + 4].try_into().expect("4 octets")) as usize;
    }
    section
}

/// One parameter at every step of a forecast, cut from real output
/// (`tools/build_grib2_budget_subset_fixtures.py`): HRRR's lightning threat,
/// 48 fields of 1,905,141 points in 204,792 bytes. 36 of the 48 are constant,
/// packed at 0 bits a value in 188 bytes, and they state 68,585,076 points,
/// more than the file's budget of 67,108,864. Counted at nothing, they leave
/// the budget to the 12 that hold data, which are all decoded.
#[test]
fn a_forecast_of_mostly_constant_fields_is_validated_whole() {
    let file = fixture("hrrr_ltng_f01_f48");
    let found = Grib2Reader::validate(file.clone()).expect("in memory");
    assert!(found.is_empty(), "{found:#?}");
    // So a fault in the last of them is found, as it is in that field
    // alone: entry 47's group references (§5 octet 20) said to take 31 bits
    // each, which leaves §7's group lengths read from the wrong bits.
    let mut broken = file;
    let at = section_5_of(&broken, 47) + 19;
    broken[at] = 31;
    let found = Grib2Reader::validate(broken.clone()).expect("in memory");
    let fatal: Vec<&Finding> = found.iter().filter(|f| severity(f) == "fatal").collect();
    assert_eq!(fatal.len(), 1, "{found:#?}");
    assert_eq!(fatal[0].location().message_index, Some(47));
    assert_eq!(fatal[0].location().section, Some(7));
    assert_eq!(found.len(), 1, "{found:#?}");
    let field =
        Grib2Reader::validate(broken[message_start(&broken, 47)..].to_vec()).expect("in memory");
    assert_eq!(field.len(), 1, "{field:#?}");
    assert_eq!(field[0].rule().id(), fatal[0].rule().id());
}

/// Entry `entry`'s §5 template number and number of groups, for complex
/// packing.
fn groups_of(file: &[u8], entry: usize) -> (u16, u32) {
    let s5 = section_5_of(file, entry);
    let template = u16::from_be_bytes(file[s5 + 9..s5 + 11].try_into().expect("2 octets"));
    let groups = u32::from_be_bytes(file[s5 + 31..s5 + 35].try_into().expect("4 octets"));
    (template, groups)
}

/// One parameter at every step of a forecast, cut from real output
/// (`tools/build_grib2_budget_subset_fixtures.py`, #2314): GFS 0.25 degree
/// ice pellets, analysis and hours 1 to 99, 100 fields of 1,038,240 points in
/// 23,267 bytes. 88 are complex packing with spatial differencing (5.3) of
/// at most 30 groups, 20 of them one group 0 bits wide, and 12 are constant.
/// The 88 state about 91 million points, past the file's budget of
/// 67,108,864; checked by their groups, they count at a few hundred.
#[test]
fn a_forecast_of_complex_fields_is_validated_whole() {
    let file = fixture("gfs_cicep_f000_f099");
    let entries = Grib2Reader::from_bytes(file.clone())
        .expect("opens")
        .message_count();
    assert_eq!(entries, 100);
    let complex: Vec<(usize, u32)> = (0..entries)
        .filter_map(|i| match groups_of(&file, i) {
            (3, groups) => Some((i, groups)),
            _ => None,
        })
        .collect();
    assert_eq!(complex.len(), 88);
    assert_eq!(complex.iter().filter(|(_, g)| *g == 1).count(), 20);
    let found = Grib2Reader::validate(file.clone()).expect("in memory");
    assert!(found.is_empty(), "{found:#?}");
    // A fault in one of them is found, as it is in that field alone: the
    // last field of many groups with its last group (§5 octets 43-46) one
    // point longer, so the lengths do not sum, or its group widths' reference
    // (§5 octet 36) 200, a width no field may have; and the last field of
    // one group 0 bits wide with that group one point short.
    let many = complex.iter().rev().find(|(_, g)| *g > 1).expect("one").0;
    let one = complex.iter().rev().find(|(_, g)| *g == 1).expect("one").0;
    for (entry, octet, change) in [(many, 43, 1), (many, 36, 0), (one, 43, -1)] {
        let mut broken = file.clone();
        let at = section_5_of(&broken, entry) + octet - 1;
        if octet == 36 {
            broken[at] = 200;
        } else {
            let last = u32::from_be_bytes(broken[at..at + 4].try_into().expect("4 octets"));
            let changed = last.checked_add_signed(change).expect("a length");
            broken[at..at + 4].copy_from_slice(&changed.to_be_bytes());
        }
        let found = Grib2Reader::validate(broken.clone()).expect("in memory");
        assert_eq!(found.len(), 1, "entry {entry}: {found:#?}");
        assert_eq!(severity(&found[0]), "fatal");
        assert_eq!(found[0].location().message_index, Some(entry));
        assert_eq!(found[0].location().section, Some(7));
        let start = message_start(&broken, entry);
        let end = message_start(&broken, entry + 1);
        let field = Grib2Reader::validate(broken[start..end].to_vec()).expect("in memory");
        assert_eq!(field.len(), 1, "{field:#?}");
        assert_eq!(field[0].rule().id(), found[0].rule().id());
        assert_eq!(field[0].message(), found[0].message());
    }
}

/// A validation canceled through `fieldglass_core::cancel` stops between
/// fields, here where no decode checks at all: each field's §3 states a
/// point count that is not Ni x Nj, refused before the values are read.
#[test]
fn a_canceled_validation_stops_between_fields() {
    use fieldglass_core::cancel::{self, CancelFlag};
    let mut file = Vec::new();
    for _ in 0..3 {
        file.extend_from_slice(&fixture("point_count"));
    }
    let run = |flag: &CancelFlag| cancel::scope(flag, || Grib2Reader::validate(file.clone()));
    let found = run(&CancelFlag::new()).expect("in memory");
    let refused = found
        .iter()
        .filter(|f| f.rule().id() == "grib2.grid.point-count")
        .count();
    assert_eq!(refused, 3, "{found:#?}");
    for n in 0..3 {
        let e = run(&CancelFlag::after_checks(n)).expect_err("canceled");
        assert!(
            matches!(e, fieldglass_grib2::FieldglassError::Canceled),
            "{e}"
        );
    }
    assert!(run(&CancelFlag::after_checks(3)).is_ok());
}

/// Each rule in the table has a fixture in this file that breaks it.
#[test]
fn every_rule_has_a_fixture() {
    let covered = [
        "fieldglass.grib2.bifourier-limit",
        "fieldglass.grib2.matrix-cell-limit",
        "fieldglass.grib2.outside-message",
        "fieldglass.grib2.point-limit",
        "fieldglass.grib2.truncation-limit",
        "fieldglass.grib2.validation-budget",
        "grib2.bitmap.length",
        "grib2.bitmap.previous",
        "grib2.code-table.value",
        "grib2.data.count",
        "grib2.data.other",
        "grib2.data.values",
        "grib2.grid.pl-sum",
        "grib2.grid.point-count",
        "grib2.message.edition",
        "grib2.message.end-marker",
        "grib2.message.length",
        "grib2.section.length",
        "grib2.section.order",
        "grib2.section.other",
        "grib2.section.repeat",
        "grib2.template.number",
    ];
    let ids: Vec<&str> = RULES.iter().map(|r| r.id()).collect();
    assert_eq!(ids, covered);
}

/// `validate_starting_at` reads from its start (#2326): 5 bytes of junk, a
/// 16-byte section 0 stating 12 bytes, and a whole message, as the
/// `fieldglass` crate's `decoy_then_grib2.grib2` holds them. Built here, so
/// the test reads only this crate's own fixtures. From byte 0 the decoy is
/// refused, and from byte 21, where the whole message starts, the file reads
/// as that message alone does, with the 21 bytes before it one finding for
/// bytes outside any message.
#[test]
fn validate_starting_at_does_not_read_what_is_before_its_start() {
    let message = read("tests/fixtures/complex_regular_latlon.grib2");
    let decoy = [&b"GRIB\0\0\0\x02"[..], &12u64.to_be_bytes()].concat();
    let file = [&b"\0junk"[..], &decoy, &message].concat();
    assert_eq!(file.len(), 21 + message.len());
    let at_0 = Grib2Reader::validate(file.clone()).expect("in memory");
    let decoy = one(&at_0, "grib2.message.length");
    assert_eq!(severity(decoy), "fatal");
    assert_eq!(
        at_0,
        Grib2Reader::validate_starting_at(file.clone(), 0).expect("in memory")
    );

    let past = Grib2Reader::validate_starting_at(file.clone(), 21).expect("in memory");
    let outside = one(&past, "fieldglass.grib2.outside-message");
    assert_eq!(outside.location().byte_offset, Some(0));
    assert_eq!(outside.byte_length(), Some(21));
    let bare = Grib2Reader::validate(message).expect("in memory");
    assert!(bare.is_empty(), "{bare:#?}");
    assert_eq!(past.len(), 1, "{past:#?}");

    // A start inside the decoy still reads the decoy's bytes after it as
    // outside any message, and a start past the end finds nothing but them.
    let inside = Grib2Reader::validate_starting_at(file.clone(), 6).expect("in memory");
    assert_eq!(inside, past);
    let len = file.len() as u64;
    for start in [len, len + 1, u64::MAX] {
        let none = Grib2Reader::validate_starting_at(file.clone(), start).expect("in memory");
        let outside = one(&none, "fieldglass.grib2.outside-message");
        assert_eq!(outside.byte_length(), Some(len), "{start}");
        assert_eq!(none.len(), 1, "{none:#?}");
    }
}

/// A flat template 5.1 constant field (8 bits per value set to 0) whose §6
/// bit map sets 425 of 496 points, while §5 octets 6-9 and template 5.1's
/// octets 23-26 both count 424. The decode refuses it under
/// `grib2.data.count`; the validator, which skips a constant field's decode,
/// makes the same check (#2611 review).
#[test]
fn a_constant_matrix_field_of_the_wrong_count_is_refused_by_the_validator() {
    let base = read("tests/fixtures/matrix_simple_regular_latlon.grib2");
    let s5 = 143;
    let s6 = s5 + 36;
    assert_eq!(&base[s6..s6 + 6], &[0, 0, 0, 6, 6, 255]);
    let mut file = base[..s6].to_vec();
    file[s5 + 5..s5 + 9].copy_from_slice(&424u32.to_be_bytes());
    file[s5 + 22..s5 + 26].copy_from_slice(&424u32.to_be_bytes());
    file[s5 + 19] = 0; // bits per value: a constant field
    let mut bits = [0u8; 62];
    for point in 0..425 {
        bits[point / 8] |= 0x80 >> (point % 8);
    }
    file.extend_from_slice(&68u32.to_be_bytes());
    file.extend_from_slice(&[6, 0]);
    file.extend_from_slice(&bits);
    file.extend_from_slice(&base[s6 + 6..]);
    let total = file.len() as u64;
    file[8..16].copy_from_slice(&total.to_be_bytes());

    let reader = Grib2Reader::from_bytes(file.clone()).expect("opens");
    let err = reader
        .decode_message_values(0)
        .expect_err("the decode refuses it");
    assert_eq!(
        err.rule().map(|r| r.id()),
        Some("grib2.data.count"),
        "{err}"
    );

    let findings = Grib2Reader::validate(file).expect("in memory");
    let counts: Vec<&Finding> = findings
        .iter()
        .filter(|f| f.rule().id() == "grib2.data.count")
        .collect();
    assert!(
        counts.iter().any(|f| f
            .message()
            .contains("octets 23-26, its number of coded values, state 424")),
        "{findings:#?}"
    );
}

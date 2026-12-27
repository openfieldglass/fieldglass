//! A refusal and the `fatal` finding for it say the same facts (ADR-0022
//! decision 5, #2286): for every GRIB2 fixture a session refuses, the
//! finding [`Finding::refused`] builds from the session's error is the one
//! [`fieldglass::validate_grib2`] reports for the same message, rule,
//! severity and the whole location, byte offset included, in the reader's
//! words (#2376).
//!
//! The byte offset is the first byte the check is about: where the octets a
//! narrow rule names start (§0 octets 9-16 for the length, §3 octets 7-10
//! for the point count, a header's octet 5 for its section number), and the
//! section's first byte for a check of the section as a whole.

#![cfg(feature = "grib2")]

use fieldglass::{DecodeOptions, Error, Finding, Session, Severity};

/// Every GRIB2 file in the folders the validator's own sweep reads.
const DIRS: &[&str] = &[
    "../fieldglass-grib2/tests/validator_fixtures",
    "../fieldglass-grib2/tests/fixtures",
    "../fieldglass-grib1/tests/other_edition",
    "tests/fixtures",
];

/// The files under `DIRS`, sorted, skipping the few too large to decode
/// whole in a test (the budget fixtures, a gigabyte of points each).
fn files() -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    for dir in DIRS {
        let entries = std::fs::read_dir(dir).unwrap_or_else(|e| panic!("{dir}: {e}"));
        for entry in entries {
            let path = entry.expect("entry").path();
            let name = path.display().to_string();
            if name.ends_with(".grib2") || name.ends_with(".grb2") {
                out.push(path);
            }
        }
    }
    out.sort();
    out
}

/// The errors a session gives for `bytes`: its open's, or each entry's
/// decode's.
fn session_errors(bytes: &[u8]) -> Vec<Error> {
    match Session::open(bytes.to_vec()) {
        Err(e) => vec![e],
        Ok(session) => (0..session.count())
            .filter_map(|i| session.decode(i, &DecodeOptions::default()).err())
            .collect(),
    }
}

/// The validator's `fatal` finding of `refused`'s rule in its entry and
/// field.
fn validator_finding<'a>(found: &'a [Finding], refused: &Finding) -> Option<&'a Finding> {
    found.iter().find(|f| {
        f.severity() == Severity::Fatal
            && f.rule() == refused.rule()
            && f.location().message_index == refused.location().message_index
            && f.location().field_in_message == refused.location().field_in_message
    })
}

#[test]
fn every_refusal_is_the_validators_fatal_finding() {
    let mut compared = Vec::new();
    let mut searched = 0;
    for path in files() {
        let name = path.display().to_string();
        let bytes = std::fs::read(&path).unwrap_or_else(|e| panic!("{name}: {e}"));
        // A file the validator stops decoding in gives no finding for the
        // fields past the stop, which a session still decodes.
        if name.contains("validation_budget") {
            continue;
        }
        let found = fieldglass::validate_grib2(bytes.clone()).expect("in memory");
        for err in session_errors(&bytes) {
            let Some(refused) = Finding::refused(&err) else {
                continue;
            };
            let Some(f) = validator_finding(&found, &refused) else {
                panic!("{name}: no fatal finding for {refused:#?} in {found:#?}");
            };
            assert_eq!(f.severity(), refused.severity(), "{name}");
            assert_eq!(f.action(), refused.action(), "{name}");
            assert_eq!(f.location(), refused.location(), "{name}: {err}");
            // The reader's words, once each: the place is the location's,
            // not said again in the text (#2376). A validator that could not
            // find the refused message's end says after them where its
            // search for the next message led, which a session, stopping
            // at the refusal, never does.
            let Some(scan) = f.message().strip_prefix(refused.message()) else {
                panic!("{name}: {:?} is not {:?}", f.message(), refused.message());
            };
            assert!(
                scan.is_empty() || scan.starts_with("; its end could not be found, "),
                "{name}: {scan:?}"
            );
            assert!(!refused.message().contains(" (at "), "{name}: {err}");
            // Nor the lead its error's text opens with, nor the message's
            // offset, which the location's message index says (#2408).
            assert!(
                !refused.message().starts_with("parse error: "),
                "{name}: {err}"
            );
            assert!(!refused.message().contains("at offset"), "{name}: {err}");
            searched += usize::from(!scan.is_empty());
            assert!(refused.location().byte_offset.is_some(), "{name}: {err}");
            compared.push((name.clone(), refused.rule().to_string()));
        }
    }
    // Every rule a session refuses a committed file for is compared at least
    // once, and as many refusals as the fixtures held when this was written.
    // `fieldglass.grib2.point-limit` is not among them: a grid past the cap
    // is the reader's limit, `unsupported`, which is no finding of a session
    // (#2556). `grid_point_limit.rs` holds the validator's finding for it to
    // the session's words.
    let mut rules: Vec<&str> = compared.iter().map(|(_, r)| r.as_str()).collect();
    rules.sort_unstable();
    rules.dedup();
    assert_eq!(
        rules,
        [
            "grib2.bitmap.length",
            "grib2.bitmap.previous",
            "grib2.code-table.value",
            "grib2.data.other",
            "grib2.data.values",
            "grib2.grid.pl-sum",
            "grib2.grid.point-count",
            "grib2.message.end-marker",
            "grib2.message.length",
            "grib2.section.length",
            "grib2.section.order",
            "grib2.section.other",
            "grib2.section.repeat",
        ],
        "{compared:#?}"
    );
    assert!(compared.len() >= 25, "{compared:#?}");
    // Both kinds of message are compared: the reader's words alone, and
    // with the validator's search after them.
    assert!(searched >= 1, "{compared:#?}");
    assert!(searched < compared.len(), "{compared:#?}");
}

/// The case #2271 and #2286 were found on: one byte of zero padding before
/// the `7777` of `rotated_latlon_surface.grib2` is read as the header of a
/// second field, whose number, 0, is no section a repeat may begin with. The error says byte 191, octet 5 of that header, where the
/// section number is, as the finding does; it said 187, the header's first
/// byte, before.
#[test]
fn padding_before_the_end_marker_is_refused_at_its_section_number() {
    let mut bytes =
        include_bytes!("../../fieldglass-grib2/tests/fixtures/rotated_latlon_surface.grib2")
            .to_vec();
    let end = bytes.len() - 4;
    bytes.insert(end, 0);
    let total = u64::try_from(bytes.len()).expect("small");
    bytes[8..16].copy_from_slice(&total.to_be_bytes());

    let err = Session::open(bytes.clone()).expect_err("refused");
    let refused = Finding::refused(&err).expect("a rule");
    let location = refused.location();
    assert_eq!(refused.rule(), "grib2.section.repeat", "{err}");
    assert_eq!(location.section, Some(4), "{err}");
    assert_eq!(location.byte_offset, Some(191), "{err}");

    let found = fieldglass::validate_grib2(bytes).expect("in memory");
    let f = validator_finding(&found, &refused).expect("the finding");
    assert_eq!(f.location(), location);
    assert_eq!(f.byte_length(), Some(1));
}

//! What a reader found wrong in a file, through `Session::findings`
//! (ADR-0022, #2003): each finding with the rule it broke, where, how bad,
//! and what the reader did; and the rule table every finding's rule is in,
//! recorded in `schema/rules.json` so the references' links can be checked
//! without building this crate.
//!
//! Driven through `Session` over committed fixtures. The GeoTIFF ones are
//! the reader's own hand-built cases of a tag ignored and a tag repaired, and
//! each finding is held to the problem `fieldglass-geotiff` reports for it.

#![cfg(all(feature = "geotiff", feature = "grib2", feature = "netcdf"))]

use std::collections::BTreeSet;

use fieldglass::{
    ErrorLocation, FINDINGS_PER_RULE, Finding, ReaderAction, Rule, Session, Severity, rules,
};
use serde_json::{Value, json};

/// A `Predictor` on blocks libtiff runs no predictor over, in every IFD:
/// ignored, as GDAL ignores it.
const PREDICTOR_IGNORED: &[u8] =
    include_bytes!("../../fieldglass-geotiff/tests/fixtures/hand/predictor_ignored.tif");
/// A `FillOrder` TIFF does not define, in IFD 3: ignored.
const FILL_ORDER: &[u8] =
    include_bytes!("../../fieldglass-geotiff/tests/fixtures/hand/fill_order.tif");
/// A no-data text for each cast GDAL makes of one.
const NODATA_CASTS: &[u8] =
    include_bytes!("../../fieldglass-geotiff/tests/fixtures/hand/nodata_casts.tif");
/// No problems at all.
const CLEAN_TIFF: &[u8] =
    include_bytes!("../../fieldglass-geotiff/tests/fixtures/scaled_i16_3band.tif");
const GRIB2: &[u8] = include_bytes!("fixtures/ecmwf_ifs_0p25_msl.grib2");
const NETCDF: &[u8] = include_bytes!("../../fieldglass-netcdf/tests/fixtures/cf_packed_data.nc");

fn findings(bytes: &[u8]) -> Vec<Finding> {
    Session::open(bytes.to_vec()).unwrap().findings()
}

/// The problems `fieldglass-geotiff` reports for the same bytes, which each
/// finding is held to.
fn problems(bytes: &[u8]) -> Vec<fieldglass_geotiff::Problem> {
    fieldglass_geotiff::Tiff::read(bytes)
        .unwrap()
        .problems()
        .to_vec()
}

/// The rule in the table a finding names.
fn rule_of(f: &Finding) -> Rule {
    rules()
        .into_iter()
        .find(|r| r.id() == f.rule())
        .unwrap_or_else(|| panic!("{} is not in the rule table", f.rule()))
}

/// A `GDAL_NODATA` an integer band can't hold is listed, one finding for each
/// such IFD of the GDAL-read casts fixture (#2621). Its IFDs
/// 0, 5, 13 and 15 hold a fraction in range, which is repaired instead;
/// 16 to 22 are 64-bit and 23 to 31 floating point.
#[test]
fn a_no_data_an_integer_band_cannot_hold_is_an_ignored_finding() {
    let ignored: Vec<_> = findings(NODATA_CASTS)
        .into_iter()
        .filter(|f| f.action() == ReaderAction::Ignored)
        .collect();
    let ifds: Vec<_> = ignored
        .iter()
        .filter_map(|f| f.location().message_index)
        .collect();
    assert_eq!(ifds, [1, 2, 3, 4, 6, 7, 8, 9, 10, 11, 12, 14]);
    for f in &ignored {
        assert_eq!(f.rule(), "gdal.tiff.nodata");
        assert_eq!(f.object(), Some("tag 42113"));
    }
    assert_eq!(ignored[0].found(), Some("-2.5"));
    assert!(
        ignored[0]
            .message()
            .contains("8-bit unsigned integer, cannot hold")
    );

    // The casts GDAL reads as other than stated, with the value masked.
    let repaired: Vec<_> = findings(NODATA_CASTS)
        .into_iter()
        .filter(|f| f.action() == ReaderAction::Repaired)
        .map(|f| {
            assert_eq!(f.rule(), "gdal.tiff.nodata");
            (
                f.location().message_index.unwrap(),
                f.used().unwrap().to_owned(),
            )
        })
        .collect();
    let repaired: Vec<_> = repaired.iter().map(|(i, v)| (*i, v.as_str())).collect();
    assert_eq!(
        repaired,
        [
            (0, "3 and 2"),
            (5, "-3 and -2"),
            (13, "1 and 0"),
            (15, "-3 and -2"),
            (17, "18446744073709551615"),
            (18, "1"),
            (20, "-9223372036854775808"),
            (21, "1"),
            (23, "inf"),
            (24, "-inf"),
            (28, "0"),
        ]
    );
}

/// One finding per problem, in the reader's order, each with the problem's
/// rule, place, tag and words, and the severity and action its action means.
#[test]
fn a_geotiff_problem_is_a_repaired_finding_with_its_rule_and_place() {
    for (name, bytes) in [
        ("predictor_ignored", PREDICTOR_IGNORED),
        ("fill_order", FILL_ORDER),
    ] {
        let found = findings(bytes);
        let problems = problems(bytes);
        assert!(!problems.is_empty(), "{name}: the fixture has no problem");
        assert_eq!(found.len(), problems.len(), "{name}: {found:#?}");
        for (f, p) in found.iter().zip(&problems) {
            assert_eq!(f.rule(), p.rule().id(), "{name}");
            assert_eq!(rule_of(f).title(), p.rule().title(), "{name}");
            assert_eq!(f.severity(), Severity::Repaired, "{name}");
            assert_eq!(f.action(), ReaderAction::Ignored, "{name}");
            assert_eq!(f.action(), p.action().reader_action(), "{name}");
            assert_eq!(
                f.location().message_index,
                Some(u32::try_from(p.ifd().unwrap()).unwrap()),
                "{name}"
            );
            assert_eq!(f.location().byte_offset, p.location().byte_offset);
            assert!(f.location().byte_offset.is_some(), "{name}");
            // At the entry, the 12 bytes of a classic TIFF's entry.
            assert_eq!(f.byte_length(), Some(12), "{name}");
            assert_eq!((f.found(), f.used()), (p.found(), p.used()), "{name}");
            assert_eq!(f.unlisted(), 0, "{name}");
            assert_eq!(f.object(), p.tag().map(|t| format!("tag {t}")).as_deref());
            assert_eq!(f.message(), p.message(), "{name}");
        }
    }
}

/// The predictor case in full: every IFD's `Predictor` (tag 317) ignored,
/// under TIFF's predictor rule, citing TIFF 6.0, with the value found and
/// the one used.
#[test]
fn an_ignored_predictor_cites_tiff_6() {
    let found = findings(PREDICTOR_IGNORED);
    let predictor: Vec<&Finding> = found
        .iter()
        .filter(|f| f.object() == Some("tag 317"))
        .collect();
    let ifds: BTreeSet<u32> = predictor
        .iter()
        .filter_map(|f| f.location().message_index)
        .collect();
    let tiff = fieldglass_geotiff::Tiff::read(PREDICTOR_IGNORED).unwrap();
    assert_eq!(ifds.len(), tiff.ifds().len(), "{found:#?}");
    for f in predictor {
        assert_eq!(f.rule(), "tiff.predictor");
        assert_eq!(f.action(), ReaderAction::Ignored);
        assert_eq!(f.severity(), Severity::Repaired);
        // The stored predictor (2 or 3), and the 1 read in its place.
        let stored = f.found().expect("the stored predictor");
        assert!(["2", "3"].contains(&stored), "{stored}");
        assert!(f.message().contains(&format!("predictor {stored}")));
        assert_eq!(f.used(), Some("1"));
        let rule = rule_of(f);
        let refs = rule.references();
        assert!(
            refs.iter()
                .any(|r| r.label().contains("Predictor") && r.edition().contains("6.0")),
            "{refs:?}"
        );
    }
}

/// A file the reader found nothing wrong with, and the formats whose readers
/// report no findings yet, answer an empty list rather than an error.
#[test]
fn nothing_found_is_an_empty_list() {
    assert!(problems(CLEAN_TIFF).is_empty());
    assert_eq!(findings(CLEAN_TIFF), Vec::<Finding>::new());
    assert_eq!(findings(GRIB2), Vec::<Finding>::new());
    assert_eq!(findings(NETCDF), Vec::<Finding>::new());
}

/// A finding crosses to a host as one object with every key, `null` where
/// nothing is known, the enums as their snake_case wire values, and its rule
/// as the id the rule table is keyed by.
#[test]
fn a_finding_on_the_wire_has_every_key() {
    let found = findings(FILL_ORDER);
    let fill = found
        .iter()
        .find(|f| f.object() == Some("tag 266"))
        .expect("the FillOrder problem");
    let wire = serde_json::to_value(fill).unwrap();
    let keys: BTreeSet<&str> = wire
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(
        keys,
        BTreeSet::from([
            "rule",
            "severity",
            "action",
            "location",
            "byteLength",
            "object",
            "found",
            "expected",
            "used",
            "unlisted",
            "message",
        ])
    );
    assert_eq!(wire["severity"], json!("repaired"));
    assert_eq!(wire["action"], json!("ignored"));
    assert_eq!(wire["object"], json!("tag 266"));
    assert_eq!(wire["byteLength"], json!(12));
    assert_eq!(wire["expected"], Value::Null);
    assert_eq!(wire["unlisted"], json!(0));
    assert_eq!(wire["location"]["messageIndex"], json!(3));
    assert_eq!(wire["rule"], json!("tiff.fill-order"));
    let table = serde_json::to_value(rules()).unwrap();
    let rule = table
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == wire["rule"])
        .expect("the rule is in the table");
    let reference = &rule["references"][0];
    let keys: BTreeSet<&str> = reference
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(keys, BTreeSet::from(["label", "edition", "url"]));
    let back: Finding = serde_json::from_value(wire).unwrap();
    assert_eq!(&back, fill);
}

/// Severity follows what the reader did, so the two never disagree.
#[test]
fn severity_follows_the_action() {
    assert_eq!(ReaderAction::Refused.severity(), Severity::Fatal);
    assert_eq!(ReaderAction::Repaired.severity(), Severity::Repaired);
    assert_eq!(ReaderAction::Ignored.severity(), Severity::Repaired);
    assert_eq!(ReaderAction::ReadAsWritten.severity(), Severity::Suspicious);
}

/// Every finding cites a rule in the table, and the table holds each rule
/// once, with a stable-looking id, a title, and at least one reference that
/// names its edition and links over HTTPS.
#[test]
fn every_rule_is_in_the_table_and_cites_an_edition_and_a_link() {
    let table = rules();
    assert!(!table.is_empty());
    let ids: Vec<&str> = table.iter().map(|r| r.id()).collect();
    let unique: BTreeSet<&str> = ids.iter().copied().collect();
    assert_eq!(unique.len(), ids.len(), "an id is listed twice: {ids:?}");
    let mut sorted = ids.clone();
    sorted.sort_unstable();
    assert_eq!(ids, sorted, "the table is in id order");
    for rule in &table {
        let id = rule.id();
        assert!(
            id.split('.').count() >= 2
                && id.split('.').all(|part| !part.is_empty()
                    && part
                        .chars()
                        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')),
            "{id}"
        );
        assert!(!rule.title().is_empty(), "{id}");
        assert!(!rule.references().is_empty(), "{id}");
        for r in rule.references() {
            assert!(!r.label().trim().is_empty(), "{id}");
            assert!(!r.edition().trim().is_empty(), "{id}: {}", r.label());
            assert!(r.url().starts_with("https://"), "{id}: {}", r.url());
        }
    }
    for bytes in [PREDICTOR_IGNORED, FILL_ORDER] {
        for f in findings(bytes) {
            assert!(ids.contains(&f.rule()), "{}", f.rule());
        }
    }
}

/// A classic little-endian TIFF of one 1 x 1 byte image and `extra` private
/// tags, each of three LONGs whose values run past the end of the file, so
/// each is one ignored entry of rule `tiff.ifd.entry-value`.
fn past_end_entries(extra: u16) -> Vec<u8> {
    let mut entries: Vec<(u16, u16, u32, u32)> = vec![
        (256, 4, 1, 1), // ImageWidth
        (257, 4, 1, 1), // ImageLength
        (273, 4, 1, 8), // StripOffsets: the byte after the header
        (279, 4, 1, 1), // StripByteCounts
    ];
    for i in 0..extra {
        entries.push((50_000 + i, 4, 3, u32::MAX - 16));
    }
    let mut out = b"II*\0".to_vec();
    out.extend(10u32.to_le_bytes()); // the IFD, after the pixel and a pad
    out.extend([7, 0]);
    out.extend((entries.len() as u16).to_le_bytes());
    for (tag, kind, count, value) in entries {
        out.extend(tag.to_le_bytes());
        out.extend(kind.to_le_bytes());
        out.extend(count.to_le_bytes());
        out.extend(value.to_le_bytes());
    }
    out.extend(0u32.to_le_bytes());
    out
}

/// A rule's findings stop at `FINDINGS_PER_RULE`, and the last one listed
/// counts the rest, so nothing is dropped unsaid; under the cap every one is
/// listed and none counts more.
#[test]
fn findings_of_one_rule_stop_at_the_cap_and_count_the_rest() {
    let extra = 250u16;
    let bytes = past_end_entries(extra);
    // The reader keeps the first hundred and counts the rest; the findings
    // carry the count.
    assert_eq!(problems(&bytes).len(), FINDINGS_PER_RULE);
    let found = findings(&bytes);
    assert_eq!(found.len(), FINDINGS_PER_RULE, "{:?}", found.last());
    assert!(found.iter().all(|f| f.rule() == "tiff.ifd.entry-value"));
    let (last, rest) = found.split_last().unwrap();
    assert!(rest.iter().all(|f| f.unlisted() == 0));
    assert_eq!(last.unlisted(), u64::from(extra) - FINDINGS_PER_RULE as u64);
    // In the reader's order: the first 100 entries.
    assert_eq!(found[0].object(), Some("tag 50000"));
    assert_eq!(last.object(), Some("tag 50099"));

    let under = findings(&past_end_entries(3));
    assert_eq!(under.len(), 3);
    assert!(under.iter().all(|f| f.unlisted() == 0));
}

// ---------------------------------------------------------------------------
// The recorded rule table
// ---------------------------------------------------------------------------

#[cfg(all(feature = "grib1", feature = "zarr"))]
/// The rule table as JSON, relative to this crate's manifest directory.
const RULES_PATH: &str = "schema/rules.json";

#[cfg(all(feature = "grib1", feature = "zarr"))]
/// Set to rewrite [`RULES_PATH`] rather than compare against it.
const UPDATE_RULES_ENV: &str = "FIELDGLASS_UPDATE_RULES";

/// `schema/rules.json` is [`rules`] as it is now, so `tools/rule_links.py`
/// checks the links the readers actually cite.
///
/// Compared only in a build with every format, where [`rules`] holds every
/// rule. With [`UPDATE_RULES_ENV`] set it rewrites the file and then fails,
/// so an update is never mistaken for a pass.
#[cfg(all(feature = "grib1", feature = "zarr"))]
#[test]
fn the_recorded_rule_table_is_current() {
    let mut text = serde_json::to_string_pretty(&json!({ "rules": rules() })).unwrap();
    text.push('\n');
    if std::env::var_os(UPDATE_RULES_ENV).is_some() {
        std::fs::write(RULES_PATH, &text).unwrap();
        panic!("{RULES_PATH} rewritten. Unset {UPDATE_RULES_ENV} and run again.");
    }
    let recorded = include_str!("../schema/rules.json");
    assert!(
        recorded == text,
        "{RULES_PATH} is stale. Run `{UPDATE_RULES_ENV}=1 cargo test -p fieldglass --test \
         findings the_recorded_rule_table_is_current`, then run it again without the variable."
    );
}

/// A source whose reader returns 150 findings of one rule, more than the cap,
/// as a source outside this workspace might.
struct Overflowing(fieldglass_core::array::Group);

static OVERFLOWING_RULE: fieldglass_core::Rule = fieldglass_core::Rule::new(
    "test.overflowing",
    "a rule a fake source breaks 150 times",
    &[],
);

impl fieldglass_core::array::ArraySource for Overflowing {
    fn group(&self) -> &fieldglass_core::array::Group {
        &self.0
    }

    fn read_region(
        &self,
        _array: &str,
        _region: &[std::ops::Range<u64>],
    ) -> Result<Vec<Option<f64>>, fieldglass_core::FieldglassError> {
        Ok(Vec::new())
    }

    fn findings(&self) -> Vec<fieldglass_core::Finding> {
        (0..150)
            .map(|i| {
                fieldglass_core::Finding::new(
                    &OVERFLOWING_RULE,
                    fieldglass_core::ReaderAction::Ignored,
                    fieldglass_core::FieldglassErrorLocation::default(),
                    format!("fault {i}"),
                )
            })
            .collect()
    }
}

/// `findings_of`, which `Session::findings` calls, holds the cap whatever a
/// source returns: 100 listed, the last counting the 50 dropped.
#[test]
fn findings_of_caps_a_source_that_returns_too_many() {
    let found = fieldglass::findings_of(&Overflowing(Default::default()));
    assert_eq!(found.len(), FINDINGS_PER_RULE);
    assert!(found.iter().all(|f| f.rule() == "test.overflowing"));
    let (last, rest) = found.split_last().unwrap();
    assert!(rest.iter().all(|f| f.unlisted() == 0));
    assert_eq!(last.unlisted(), 150 - FINDINGS_PER_RULE as u64);
    assert_eq!(found[0].message(), "fault 0");
    assert_eq!(last.message(), format!("fault {}", FINDINGS_PER_RULE - 1));
}

/// A HEALPix message whose ordering Code Table 3.12 leaves to local use,
/// between two messages that break rules. A session opens the file and lists
/// all three (#2279); `validate_grib2` gives the HEALPix message no finding,
/// since it breaks no rule, and validates the messages around it, which are
/// entries 0 and 2.
#[test]
fn validate_grib2_reads_a_message_whose_healpix_ordering_is_not_read() {
    let bytes =
        include_bytes!("../../fieldglass-grib2/tests/validator_fixtures/unread_between.grib2");
    let session = Session::open(bytes.to_vec()).expect("opens");
    assert_eq!(session.count(), 3);
    let err = session
        .decode(1, &fieldglass::DecodeOptions::default())
        .expect_err("not drawn");
    assert_eq!(err.code(), "unsupported", "{err}");
    let found = fieldglass::validate_grib2(bytes.to_vec()).expect("never an error today");
    let seen: Vec<(String, Severity, Option<u32>)> = found
        .iter()
        .map(|f| {
            (
                f.rule().to_string(),
                f.severity(),
                f.location().message_index,
            )
        })
        .collect();
    assert_eq!(
        seen,
        vec![
            ("grib2.data.count".to_string(), Severity::Repaired, Some(0)),
            ("grib2.data.count".to_string(), Severity::Repaired, Some(2)),
            (
                "grib2.grid.point-count".to_string(),
                Severity::Fatal,
                Some(2)
            ),
        ],
        "{found:#?}"
    );
}

/// A zipped Zarr store's repairs, through `Session::open`, the path both
/// hosts take (#2338): the hand-built archives of
/// `tools/build_zarr_repair_fixtures.py`, each repair a finding whose rule is
/// in the table, and an archive zarr-python wrote, which gives none.
#[cfg(feature = "zarr")]
#[test]
fn a_zarr_stores_repairs_are_findings_through_session() {
    const REPAIRS_V2: &[u8] =
        include_bytes!("../../fieldglass-zarr/tests/fixtures/zips/repairs_v2.zarr.zip");
    const REPAIRS_V3: &[u8] =
        include_bytes!("../../fieldglass-zarr/tests/fixtures/zips/repairs_v3.zarr.zip");
    const WRITTEN: &[u8] =
        include_bytes!("../../fieldglass-zarr/tests/fixtures/zips/written_v3.zarr.zip");
    let ids = |bytes: &[u8]| -> Vec<(String, ReaderAction)> {
        findings(bytes)
            .iter()
            .map(|f| {
                assert_eq!(f.severity(), Severity::Repaired, "{f:?}");
                assert!(!rule_of(f).references().is_empty());
                (f.rule().to_string(), f.action())
            })
            .collect()
    };
    let v2 = ids(REPAIRS_V2);
    assert_eq!(v2.len(), 7, "{v2:?}");
    assert_eq!(v2[0], ("zip.name.separator".into(), ReaderAction::Repaired));
    assert!(v2.contains(&("zarr.attributes.object".into(), ReaderAction::Ignored)));
    assert_eq!(
        ids(REPAIRS_V3),
        [
            ("zarr.metadata.zarr-format".into(), ReaderAction::Repaired),
            ("zarr.metadata.node-type".into(), ReaderAction::Repaired),
            ("zarr.metadata.zarr-format".into(), ReaderAction::Repaired),
        ]
    );
    assert_eq!(findings(WRITTEN), Vec::<Finding>::new());
    // The table holds every rule the Zarr reader can cite.
    let table: Vec<String> = rules().iter().map(|r| r.id().to_string()).collect();
    for rule in fieldglass_zarr::RULES {
        assert!(table.iter().any(|id| id == rule.id()), "{}", rule.id());
    }
}

/// A TIFF whose first IFD can't be read is refused citing
/// `tiff.ifd.chain`, the rule the same fault in a later IFD ends the chain
/// under, so the refusal is a `fatal` finding (#2376). Its words are the
/// reader's, and the place is its location, not said again in the text.
#[test]
fn a_tiff_refused_at_its_first_ifd_is_a_fatal_chain_finding() {
    let mut bytes = CLEAN_TIFF.to_vec();
    assert_eq!(&bytes[..4], b"II*\0");
    let past_end = u32::try_from(bytes.len()).expect("small");
    bytes[4..8].copy_from_slice(&past_end.to_le_bytes());

    let err = Session::open(bytes).expect_err("refused");
    let refused = Finding::refused(&err).expect("a rule");
    assert_eq!(refused.rule(), "tiff.ifd.chain");
    assert_eq!(refused.severity(), Severity::Fatal);
    assert_eq!(refused.action(), ReaderAction::Refused);
    // The header's first-IFD offset field, in no message (#2407).
    let mut at_the_offset = ErrorLocation::default();
    at_the_offset.byte_offset = Some(4);
    assert_eq!(*refused.location(), at_the_offset);
    // The reader's words alone (#2408): the error's own text says
    // `parse error: TIFF: ` before them and the place after them.
    assert_eq!(
        refused.message(),
        format!("the first IFD starts past the end of the {past_end}-byte file")
    );
    let place = format!(" (at {})", refused.location());
    assert_eq!(
        err.message(),
        format!("parse error: TIFF: {}{place}", refused.message())
    );
    assert!(
        !refused.message().contains(" (at "),
        "{}",
        refused.message()
    );
}

/// `bytes` opened by a session, which refuses them as damaged.
fn refusal(bytes: Vec<u8>) -> fieldglass::Error {
    let err = Session::open(bytes).expect_err("refused");
    assert_eq!(err.code(), "decode", "{err}");
    err
}

/// A refused finding's message is the reader's words and nothing else: no
/// `parse error: ` its error's text opens with, no format named before them
/// (`TIFF: `), and no place its location already carries (#2408). The
/// thrown error keeps its text, its place after it in parentheses.
#[test]
fn a_refused_findings_message_is_the_readers_words_alone() {
    // GRIB2: a message whose last octet is not the `7777`'s.
    let mut grib2 = GRIB2.to_vec();
    let last = grib2.len() - 1;
    grib2[last] = b'8';
    let err = refusal(grib2);
    let refused = Finding::refused(&err).expect("a rule");
    assert_eq!(refused.rule(), "grib2.message.end-marker");
    assert_eq!(
        refused.message(),
        "the message is missing its trailing 7777 marker"
    );
    assert_eq!(refused.location().message_index, Some(0));
    assert_eq!(
        err.message(),
        format!(
            "parse error: the message is missing its trailing 7777 marker (at {})",
            refused.location()
        )
    );

    // GeoTIFF: a header whose first IFD offset is 0.
    let mut tiff = CLEAN_TIFF.to_vec();
    tiff[4..8].copy_from_slice(&[0; 4]);
    let err = refusal(tiff);
    let refused = Finding::refused(&err).expect("a rule");
    assert_eq!(refused.rule(), "tiff.ifd.chain");
    assert_eq!(
        refused.message(),
        "the header's first IFD offset is 0, so the file holds no image"
    );
    assert_eq!(
        err.message(),
        format!(
            "parse error: TIFF: the header's first IFD offset is 0, so the file holds no \
             image (at {})",
            refused.location()
        )
    );

    // The same error after it crosses the wire, with no cause, gives the
    // same finding.
    let crossed: fieldglass::Error =
        serde_json::from_value(serde_json::to_value(&err).expect("serializes")).expect("reads");
    assert!(std::error::Error::source(&crossed).is_none());
    assert!(std::error::Error::source(&err).is_some());
    assert_eq!(Finding::refused(&crossed), Some(refused));

    // NetCDF cites no rule when it refuses, so its refusal is no finding.
    let mut netcdf = NETCDF.to_vec();
    netcdf.truncate(64);
    let err = refusal(netcdf);
    assert_eq!(Finding::refused(&err), None, "{err}");
}

/// GRIB1 cites no rule when it refuses, so its refusal is no finding
/// (#2408).
#[cfg(feature = "grib1")]
#[test]
fn a_grib1_refusal_is_no_finding() {
    let mut grib1 =
        include_bytes!("../../fieldglass-grib1/tests/fixtures/cmc_wind_300_2010052400_p012.grib")
            .to_vec();
    let last = grib1.len() - 1;
    grib1[last] = b'8';
    let err = refusal(grib1);
    assert_eq!(Finding::refused(&err), None, "{err}");
}

/// BUFR cites no rule when it refuses, so its refusal is no finding
/// (#2408).
#[cfg(feature = "bufr")]
#[test]
fn a_bufr_refusal_is_no_finding() {
    // Section 0 stating a message of 8 octets, too few for its sections. A
    // session lists the message, and refuses it when it is read.
    let session = Session::open(b"BUFR\x00\x00\x08\x04".to_vec()).expect("opens");
    let err = session.report(0, 0).expect_err("refused");
    assert_eq!(err.code(), "decode", "{err}");
    assert_eq!(Finding::refused(&err), None, "{err}");
}

/// Every finding the committed fixtures give, through the paths a host
/// takes: `validate_grib2` over each GRIB2 fixture the validator's tests
/// read, and `Session::findings` over the GeoTIFF and Zarr ones.
fn every_committed_finding() -> Vec<(String, Finding)> {
    let mut out = Vec::new();
    for dir in [
        "../fieldglass-grib2/tests/validator_fixtures",
        "../fieldglass-grib2/tests/fixtures",
        "tests/fixtures",
    ] {
        let mut paths: Vec<_> = std::fs::read_dir(dir)
            .unwrap_or_else(|e| panic!("{dir}: {e}"))
            .map(|e| e.expect("entry").path())
            .filter(|p| p.extension().is_some_and(|x| x == "grib2" || x == "grb2"))
            .collect();
        paths.sort();
        for path in paths {
            let name = path.display().to_string();
            let bytes = std::fs::read(&path).unwrap_or_else(|e| panic!("{name}: {e}"));
            for f in fieldglass::validate_grib2(bytes).expect("in memory") {
                out.push((name.clone(), f));
            }
        }
    }
    // A Lambert conformal message of shape of the earth 1, a sphere of a
    // stated radius, that codes the radius as missing: repaired.
    let mut earth =
        include_bytes!("../../fieldglass-grib2/tests/fixtures/eta_lambert_msg0.grib2").to_vec();
    let mut at = 16;
    while earth[at + 4] != 3 {
        at += u32::from_be_bytes(earth[at..at + 4].try_into().expect("4 bytes")) as usize;
    }
    earth[at + 14] = 1;
    earth[at + 15..at + 20].fill(0xFF);
    for f in fieldglass::validate_grib2(earth).expect("in memory") {
        out.push(("radius missing".into(), f));
    }
    // A single strip whose byte count runs past the file: computed.
    let mut counted = past_end_entries(0);
    counted[56..60].copy_from_slice(&1000u32.to_le_bytes());
    let mut tiffs: Vec<(String, Vec<u8>)> = vec![
        ("past_end_entries".into(), past_end_entries(2)),
        ("byte count past the end".into(), counted),
        ("predictor_ignored".into(), PREDICTOR_IGNORED.to_vec()),
        ("fill_order".into(), FILL_ORDER.to_vec()),
    ];
    for hand in ["nodata_casts", "nodata_fractional"] {
        let path = format!("../fieldglass-geotiff/tests/fixtures/hand/{hand}.tif");
        tiffs.push((hand.into(), std::fs::read(&path).expect("committed")));
    }
    #[cfg(feature = "zarr")]
    for zip in ["repairs_v2", "repairs_v3"] {
        let path = format!("../fieldglass-zarr/tests/fixtures/zips/{zip}.zarr.zip");
        tiffs.push((zip.into(), std::fs::read(&path).expect("committed")));
    }
    for (name, bytes) in tiffs {
        for f in findings(&bytes) {
            out.push((name.clone(), f));
        }
    }
    out
}

/// `found`, `expected` and `used` hold values bare, or a short phrase where
/// no one value is: never a JSON string with its quotes, never a sentence,
/// never empty (#2408). Each rule that sets one is listed, so a new one is
/// held to this too.
#[test]
fn found_expected_and_used_are_bare() {
    let mut setting: BTreeSet<String> = BTreeSet::new();
    for (name, f) in every_committed_finding() {
        for (key, value) in [
            ("found", f.found()),
            ("expected", f.expected()),
            ("used", f.used()),
        ] {
            let Some(v) = value else { continue };
            setting.insert(f.rule().to_string());
            let what = format!("{name}: {} {key} {v:?}", f.rule());
            assert!(!v.is_empty(), "{what}");
            assert_eq!(v, v.trim(), "{what}");
            assert!(!v.starts_with('"') && !v.ends_with('"'), "{what}");
            assert!(!v.contains(['\n', ';']) && !v.ends_with('.'), "{what}");
            assert!(v.split(' ').count() <= 4, "{what}");
        }
    }
    // Every rule a reader sets one of the three for, as the readers stand.
    let readers = [
        "fieldglass.grib2.validation-budget",
        "gdal.tiff.nodata",
        "grib2.code-table.value",
        "grib2.data.count",
        "grib2.message.edition",
        "grib2.message.end-marker",
        "grib2.section.length",
        "grib2.template.number",
        "tiff.fill-order",
        "tiff.ifd.byte-counts",
        "tiff.predictor",
    ];
    let zarr: &[&str] = if cfg!(feature = "zarr") {
        &[
            "zarr.attributes.object",
            "zarr.consolidated.format",
            "zarr.key.path",
            "zarr.metadata.node-type",
            "zarr.metadata.zarr-format",
            "zip.name.separator",
        ]
    } else {
        &[]
    };
    let expected: Vec<&str> = readers.iter().chain(zarr).copied().collect();
    let setting: Vec<&str> = setting.iter().map(String::as_str).collect();
    assert_eq!(setting, expected, "the rules that set a value");
}

/// Whether `message` carries a lead an error's text opens with, or a format
/// named before the reader's words, which a finding leaves out (#2408).
fn has_an_errors_lead(message: &str) -> bool {
    ["parse error:", "unsupported:", "TIFF:"]
        .iter()
        .any(|lead| message.contains(lead))
}

/// Every finding object in `value`: one with a `rule`, an `action` and a
/// `message`.
fn finding_messages<'a>(value: &'a Value, out: &mut Vec<&'a str>) {
    match value {
        Value::Object(map) => {
            if let (Some(_), Some(_), Some(Value::String(m))) =
                (map.get("rule"), map.get("action"), map.get("message"))
            {
                out.push(m);
            }
            map.values().for_each(|v| finding_messages(v, out));
        }
        Value::Array(items) => items.iter().for_each(|v| finding_messages(v, out)),
        _ => {}
    }
}

/// No finding says `parse error:`, `unsupported:` or `TIFF:`: not one the
/// conformance suite records, of every host and format, nor one the
/// committed fixtures give here (#2408). An error's own text keeps them.
#[test]
fn no_finding_message_has_an_errors_lead() {
    let suite: Value =
        serde_json::from_str(include_str!("../conformance/suite.json")).expect("the suite");
    let mut messages = Vec::new();
    finding_messages(&suite, &mut messages);
    assert!(messages.len() >= 30, "{}", messages.len());
    for m in messages {
        assert!(!has_an_errors_lead(m), "{m}");
    }
    for (name, f) in every_committed_finding() {
        assert!(!has_an_errors_lead(f.message()), "{name}: {}", f.message());
    }
}

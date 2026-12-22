//! A spherical-harmonic message whose own counts disagree with its truncation
//! is read by the truncation and says so, or is refused when §7 is too short
//! for it (#2062).
//!
//! Every fixture under `fixtures/spectral_*_t63_*` is a byte edit of a
//! committed T63 fixture (`tools/build_spectral_count_fixtures.py`, recorded in
//! `fixtures/NOTICE.md`), so the coefficients a repaired decode returns must
//! be the original's, value for value.

use fieldglass_core::{FieldglassError, ReaderAction};
use fieldglass_grib2::Grib2Reader;

const COMPLEX: &[u8] = include_bytes!("fixtures/spectral_complex_t63.grib2");
const SIMPLE: &[u8] = include_bytes!("fixtures/spectral_simple_t63.grib2");

fn reader(bytes: &[u8]) -> Grib2Reader {
    Grib2Reader::from_bytes(bytes.to_vec()).expect("the fixture scans")
}

/// The crafted message decodes to the original's coefficients, and both the
/// header-only answer and the decode name every clause in `says`.
fn repaired(original: &[u8], crafted: &[u8], says: &[&str]) {
    let want = reader(original)
        .decode_spectral_message(0)
        .expect("the original decodes");
    assert_eq!(want.counts_disagree, None, "the original's counts agree");

    let r = reader(crafted);
    let got = r
        .decode_spectral_message(0)
        .expect("a count that disagrees is repaired, not refused");
    assert_eq!(
        got.coefficients, want.coefficients,
        "read by the truncation"
    );
    let note = got
        .counts_disagree
        .clone()
        .expect("the decode says the counts disagree");
    assert_eq!(
        r.spectral_counts_disagree(0).as_deref(),
        Some(note.as_str()),
        "the header-only answer is the decode's"
    );
    for clause in says {
        assert!(note.contains(clause), "{note:?} should say {clause:?}");
    }
    assert!(
        note.ends_with("The coefficients were read by the truncation."),
        "{note:?}"
    );
    repair_found(&r, &note);
}

/// The decode recorded the repair once, as a `grib2.data.count` finding
/// whose text is the note (#2004), however often it is decoded.
fn repair_found(r: &Grib2Reader, note: &str) {
    r.decode_spectral_message(0).expect("decodes again");
    let found = r.findings();
    let repairs: Vec<_> = found
        .iter()
        .filter(|f| f.rule().id() == "grib2.data.count")
        .collect();
    assert_eq!(repairs.len(), 1, "{found:#?}");
    assert_eq!(repairs[0].action(), ReaderAction::Repaired);
    assert_eq!(repairs[0].message(), note);
    // At the count that disagrees, when §5's or §3's does: four octets,
    // and the count they state.
    if repairs[0].byte_length().is_some() {
        assert!(
            matches!(repairs[0].location().section, Some(3 | 5)),
            "{note}"
        );
        assert_eq!(repairs[0].byte_length(), Some(4));
        assert!(note.contains(&format!("declares {}", repairs[0].found().expect("found"))));
    } else {
        assert!(
            !note.contains("data points where") && !note.contains(" values where"),
            "{note}"
        );
    }
}

#[test]
fn a_section_5_count_too_few_is_read_by_the_truncation_and_said() {
    repaired(
        COMPLEX,
        include_bytes!("fixtures/spectral_complex_t63_values_100.grib2"),
        &["§5 declares 100 values where truncation T63 holds 4160"],
    );
    repaired(
        SIMPLE,
        include_bytes!("fixtures/spectral_simple_t63_values_100.grib2"),
        &["§5 declares 100 values where truncation T63 holds 4160"],
    );
}

#[test]
fn a_section_5_count_too_many_is_read_by_the_truncation_and_said() {
    repaired(
        COMPLEX,
        include_bytes!("fixtures/spectral_complex_t63_values_9999.grib2"),
        &["§5 declares 9999 values where truncation T63 holds 4160"],
    );
}

#[test]
fn a_section_3_point_count_that_disagrees_is_said() {
    repaired(
        COMPLEX,
        include_bytes!("fixtures/spectral_complex_t63_points_100.grib2"),
        &["§3 declares 100 data points where truncation T63 holds 4160"],
    );
}

#[test]
fn a_subset_count_ts_that_disagrees_with_ks_is_said() {
    // KS = 20 holds 21·22 = 462 values; the fixture's TS says 100 (ECC-2337).
    repaired(
        COMPLEX,
        include_bytes!("fixtures/spectral_complex_t63_ts_100.grib2"),
        &["§5 declares 100 unpacked values (TS) where sub-truncation KS=20 holds 462"],
    );
}

#[test]
fn section_7_octets_past_the_truncation_are_said_not_read() {
    let clause = "§7 holds 8 octets past the last value of truncation T63, which were not read";
    repaired(
        COMPLEX,
        include_bytes!("fixtures/spectral_complex_t63_data_long.grib2"),
        &[clause],
    );
    repaired(
        SIMPLE,
        include_bytes!("fixtures/spectral_simple_t63_data_long.grib2"),
        &[clause],
    );
}

#[test]
fn a_section_7_too_short_for_the_truncation_is_refused() {
    for (name, bytes) in [
        (
            "complex",
            &include_bytes!("fixtures/spectral_complex_t63_data_short.grib2")[..],
        ),
        (
            "simple",
            &include_bytes!("fixtures/spectral_simple_t63_data_short.grib2")[..],
        ),
    ] {
        let r = reader(bytes);
        let err = r
            .decode_spectral_message(0)
            .expect_err("a §7 too short for T63 is refused");
        assert!(
            matches!(err.kind(), FieldglassError::Parse(_)),
            "{name}: {err:?}"
        );
        assert!(err.to_string().contains("T=63"), "{name}: {err}");
        // Too short is the decode's to refuse, not a count to note.
        assert_eq!(r.spectral_counts_disagree(0), None, "{name}");
    }
}

#[test]
fn the_t63_fixtures_agree_with_themselves() {
    for bytes in [COMPLEX, SIMPLE] {
        let r = reader(bytes);
        assert_eq!(r.spectral_counts_disagree(0), None);
        assert_eq!(r.decode_spectral_message(0).unwrap().counts_disagree, None);
    }
}

/// The T383 fixture is the case in the wild: the eccodes 2.48 wheel wrote its
/// coefficients with `codes_set_values` and left §5's count at the T63
/// sample's 4160 (its `fixtures/NOTICE.md` entry), while §3 and §7 hold
/// T383's 147,840. The decode reads T383, which the oracle tests in
/// `spectral_truncation.rs` hold to pyshtools, and says §5 disagrees.
#[test]
fn the_t383_fixture_says_its_stale_section_5_count() {
    let r = reader(include_bytes!("fixtures/spectral_simple_t383.grib2"));
    let note = "§5 declares 4160 values where truncation T383 holds 147840. \
                The coefficients were read by the truncation.";
    assert_eq!(r.spectral_counts_disagree(0).as_deref(), Some(note));
    let coefficients = r.decode_spectral_message(0).unwrap();
    assert_eq!(coefficients.coefficients.len(), 147_840);
    assert_eq!(coefficients.counts_disagree.as_deref(), Some(note));
    repair_found(&r, note);
    let found = r.findings();
    let f = found
        .iter()
        .find(|f| f.rule().id() == "grib2.data.count")
        .expect("the repair");
    assert_eq!(f.location().section, Some(5));
    assert_eq!(f.found(), Some("4160"));
}

#[test]
fn a_message_that_is_not_spectral_has_no_spectral_counts() {
    let r = reader(include_bytes!("fixtures/regular_latlon_surface.grib2"));
    assert_eq!(r.spectral_counts_disagree(0), None);
    assert_eq!(r.spectral_counts_disagree(99), None);
}

/// Offset of section `number`'s first octet in a one-message GRIB2 buffer.
fn section(bytes: &[u8], number: u8) -> usize {
    let mut at = 16;
    while &bytes[at..at + 4] != b"7777" {
        if bytes[at + 4] == number {
            return at;
        }
        at += u32::from_be_bytes(bytes[at..at + 4].try_into().unwrap()) as usize;
    }
    panic!("no section {number}");
}

/// A message the decode refuses is never said to have been read: a §7 too
/// short for the truncation reports no counts, whatever §5 says.
#[test]
fn a_short_section_7_is_refused_whatever_its_counts_say() {
    let mut bytes = include_bytes!("fixtures/spectral_complex_t63_data_short.grib2").to_vec();
    let s5 = section(&bytes, 5);
    bytes[s5 + 5..s5 + 9].copy_from_slice(&100u32.to_be_bytes());
    let r = reader(&bytes);
    assert_eq!(
        r.messages()[0].drs().num_data_points,
        100,
        "the edit landed"
    );
    assert!(r.decode_spectral_message(0).is_err());
    assert_eq!(r.spectral_counts_disagree(0), None);
}

/// `original` repacked at `bits` per value, with a §7 of `payload` zero
/// octets (§5 octet 20 and the §7 and total lengths rewritten to match).
fn repacked(original: &[u8], bits: u8, payload: usize) -> Vec<u8> {
    let s5 = section(original, 5);
    let s7 = section(original, 7);
    let mut out = original[..s7 + 5].to_vec();
    out[s5 + 19] = bits;
    out[s7..s7 + 4].copy_from_slice(&u32::try_from(5 + payload).unwrap().to_be_bytes());
    out.resize(s7 + 5 + payload, 0);
    out.extend_from_slice(b"7777");
    let total = u64::try_from(out.len()).unwrap();
    out[8..16].copy_from_slice(&total.to_be_bytes());
    out
}

/// A packed bit total that is not a whole number of octets ends in a part
/// octet, which the truncation reads: a §7 that ends there holds nothing past
/// it, and one an octet shorter is refused.
#[test]
fn a_packed_run_ending_inside_an_octet_is_counted_to_that_octet() {
    // 5.50 packs all but (0,0): 4159 values, at 12 bits 49908 bits.
    // 5.51 at KS=20 stores 462 values as 4-octet floats and packs 3698: at
    // 13 bits, 48074 bits.
    for (original, bits, octets) in [
        (SIMPLE, 12u8, 49_908usize.div_ceil(8)),
        (COMPLEX, 13, 462 * 4 + 48_074usize.div_ceil(8)),
    ] {
        let exact = reader(&repacked(original, bits, octets));
        assert!(exact.decode_spectral_message(0).is_ok(), "{bits} bits");
        assert_eq!(exact.spectral_counts_disagree(0), None, "{bits} bits");

        let short = reader(&repacked(original, bits, octets - 1));
        assert!(short.decode_spectral_message(0).is_err(), "{bits} bits");
        assert_eq!(short.spectral_counts_disagree(0), None, "{bits} bits");
    }
}

/// Template 5.51 with an unpacked-subset precision other than IEEE single
/// (code table 5.7, value 1) is refused, so it reports no counts.
#[test]
fn a_subset_precision_the_decode_refuses_reports_no_counts() {
    let mut bytes = include_bytes!("fixtures/spectral_complex_t63_values_100.grib2").to_vec();
    let s5 = section(&bytes, 5);
    assert_eq!(bytes[s5 + 34], 1, "the fixture's precision, octet 35");
    assert!(
        reader(&bytes).spectral_counts_disagree(0).is_some(),
        "the fixture's note"
    );
    bytes[s5 + 34] = 2;
    let r = reader(&bytes);
    assert!(r.decode_spectral_message(0).is_err());
    assert_eq!(r.spectral_counts_disagree(0), None);
}

/// The sub-truncation sweep (ECC-2337), as in `fieldglass-grib1`: a 5.51
/// subset `JS`, `KS`, `MS` (§5 octets 25-30) that is not triangular, or that
/// exceeds `J`, is refused, so it reports no counts even where §5's count
/// disagrees.
#[test]
fn a_sub_truncation_that_is_not_triangular_or_exceeds_j_is_refused() {
    let original = include_bytes!("fixtures/spectral_complex_t63_values_100.grib2");
    let s5 = section(original, 5);
    let subset = |b: &[u8]| -> [u16; 3] {
        [24, 26, 28].map(|at| u16::from_be_bytes([b[s5 + at], b[s5 + at + 1]]))
    };
    assert_eq!(subset(original), [20, 20, 20], "the fixture's subset");
    assert!(
        reader(original).spectral_counts_disagree(0).is_some(),
        "the fixture's note"
    );
    for (js, ks, ms, why) in [
        (21u16, 20u16, 20u16, "is not triangular"),
        (20, 20, 21, "is not triangular"),
        (64, 64, 64, "exceeds the truncation"),
    ] {
        let mut bytes = original.to_vec();
        for (at, v) in [(24, js), (26, ks), (28, ms)] {
            bytes[s5 + at..s5 + at + 2].copy_from_slice(&v.to_be_bytes());
        }
        assert_eq!(subset(&bytes), [js, ks, ms], "the edit landed");
        let r = reader(&bytes);
        assert!(
            r.decode_spectral_message(0).is_err(),
            "JS={js} KS={ks} MS={ms} {why}"
        );
        assert_eq!(
            r.spectral_counts_disagree(0),
            None,
            "JS={js} KS={ks} MS={ms} {why}"
        );
    }
}

/// More than 32 bits per value is refused by both packings, so such a message
/// reports no counts, even with §7 octets past what the width would read.
#[test]
fn a_width_the_decode_refuses_reports_no_counts() {
    for (original, read) in [
        (SIMPLE, (4159usize * 33).div_ceil(8)),
        (COMPLEX, 462 * 4 + (3698usize * 33).div_ceil(8)),
    ] {
        let r = reader(&repacked(original, 33, read + 8));
        assert!(r.decode_spectral_message(0).is_err());
        assert_eq!(r.spectral_counts_disagree(0), None);
    }
}

/// A 5.51 message whose sub-truncation is the whole truncation (KS = J)
/// packs no value, so a wide bits per value is never read and the message
/// decodes (#2155): it still says what its counts disagree on, as it does at
/// any other width. The fixture's KS is 20, so J, K and M (§3 octets 15-26)
/// become 20, and §3's point count and §7 still state T63's.
#[test]
fn a_wide_width_that_packs_no_value_still_reports_counts() {
    let at_truncation = |t: u8, bits: u8| {
        let mut bytes = COMPLEX.to_vec();
        let (s3, s5) = (section(&bytes, 3), section(&bytes, 5));
        for i in 0..3 {
            bytes[s3 + 14 + 4 * i..s3 + 18 + 4 * i].copy_from_slice(&u32::from(t).to_be_bytes());
        }
        bytes[s5 + 19] = bits;
        reader(&bytes)
    };
    let narrow = at_truncation(20, 16);
    let note = narrow
        .spectral_counts_disagree(0)
        .expect("T63's counts disagree with T20");
    let wide = at_truncation(20, 40);
    let decoded = wide.decode_spectral_message(0).expect("KS = J decodes");
    assert_eq!(decoded.counts_disagree.as_deref(), Some(note.as_str()));
    assert_eq!(wide.spectral_counts_disagree(0), Some(note));
    // One degree more packs values, and the width is refused again.
    let packed = at_truncation(21, 40);
    assert!(packed.decode_spectral_message(0).is_err());
    assert_eq!(packed.spectral_counts_disagree(0), None);
}

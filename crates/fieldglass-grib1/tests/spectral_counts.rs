//! A spherical-harmonic data section that disagrees with its truncation is read
//! by the truncation and says so, or is refused when it is too short (#2062).
//!
//! GRIB1 states no value count: the data section's length is the only one.
//! Every fixture under `fixtures/spectral_*_t63_*` is the committed T63
//! fixture with that section grown or cut by eight octets
//! (`tools/build_spectral_count_fixtures.py`, recorded in `fixtures/NOTICE.md`),
//! so a repaired decode must return the original's coefficients.

use fieldglass_core::FieldglassError;
use fieldglass_grib1::Grib1Reader;

const COMPLEX: &[u8] = include_bytes!("fixtures/spectral_complex_t63.grib1");
const SIMPLE: &[u8] = include_bytes!("fixtures/spectral_simple_t63.grib1");

fn reader(bytes: &[u8]) -> Grib1Reader {
    Grib1Reader::from_bytes(bytes.to_vec()).expect("the fixture scans")
}

#[test]
fn data_past_the_truncation_is_read_by_it_and_said() {
    for (original, crafted) in [
        (
            COMPLEX,
            &include_bytes!("fixtures/spectral_complex_t63_data_long.grib1")[..],
        ),
        (
            SIMPLE,
            &include_bytes!("fixtures/spectral_simple_t63_data_long.grib1")[..],
        ),
    ] {
        let want = reader(original).decode_spectral_message(0).unwrap();
        assert_eq!(want.counts_disagree, None, "the original agrees");

        let r = reader(crafted);
        let got = r
            .decode_spectral_message(0)
            .expect("a longer section is repaired, not refused");
        assert_eq!(
            got.coefficients, want.coefficients,
            "read by the truncation"
        );
        let note = "the data section holds 8 octets past the last value of truncation \
                    T63 (4160 values), which were not read. The coefficients were read by \
                    the truncation.";
        assert_eq!(got.counts_disagree.as_deref(), Some(note));
        assert_eq!(
            r.try_spectral_counts_disagree(0)
                .expect("a buffer read")
                .as_deref(),
            Some(note)
        );
    }
}

#[test]
fn a_data_section_too_short_for_the_truncation_is_refused() {
    for bytes in [
        &include_bytes!("fixtures/spectral_complex_t63_data_short.grib1")[..],
        &include_bytes!("fixtures/spectral_simple_t63_data_short.grib1")[..],
    ] {
        let r = reader(bytes);
        let err = r
            .decode_spectral_message(0)
            .expect_err("a section too short for T63 is refused");
        assert!(matches!(err.kind(), FieldglassError::Parse(_)), "{err:?}");
        assert!(err.to_string().contains("T=63"), "{err}");
        assert_eq!(
            r.try_spectral_counts_disagree(0).expect("a buffer read"),
            None
        );
    }
}

/// The pad octet that brings a section to an even length is not a surplus:
/// the simple T63 fixture's data ends one octet short of even, and carries it.
#[test]
fn the_committed_fixtures_agree_with_themselves() {
    for bytes in [
        COMPLEX,
        SIMPLE,
        &include_bytes!("fixtures/spectral_simple_t383.grib1")[..],
    ] {
        let r = reader(bytes);
        assert_eq!(
            r.try_spectral_counts_disagree(0).expect("a buffer read"),
            None
        );
        assert_eq!(r.decode_spectral_message(0).unwrap().counts_disagree, None);
    }
}

#[test]
fn a_message_that_is_not_spectral_has_no_spectral_counts() {
    let r = reader(include_bytes!("fixtures/j_consecutive_latlon.grib1"));
    assert_eq!(
        r.try_spectral_counts_disagree(0).expect("a buffer read"),
        None
    );
    assert_eq!(
        r.try_spectral_counts_disagree(99).expect("a buffer read"),
        None
    );
}

/// Offset of the BDS in a single-message GRIB1 buffer.
fn bds_offset(bytes: &[u8]) -> usize {
    let u24 = |at: usize| {
        usize::from(bytes[at]) << 16 | usize::from(bytes[at + 1]) << 8 | usize::from(bytes[at + 2])
    };
    let pds = 8;
    let flag = bytes[pds + 7];
    let mut at = pds + u24(pds);
    if flag & 0x80 != 0 {
        at += u24(at);
    }
    if flag & 0x40 != 0 {
        at += u24(at);
    }
    at
}

/// The complex T63 fixture with its sub-truncation `JS`, `KS`, `MS` (BDS
/// octets 16 to 18) set as given.
fn with_subset(js: u8, ks: u8, ms: u8) -> Vec<u8> {
    let mut bytes = COMPLEX.to_vec();
    let bds = bds_offset(&bytes);
    assert_eq!(
        bytes[bds + 15..bds + 18],
        [20, 20, 20],
        "the fixture's subset"
    );
    bytes[bds + 15..bds + 18].copy_from_slice(&[js, ks, ms]);
    bytes
}

/// The sub-truncation sweep (ECC-2337): GRIB1 states no subset count, so
/// what can disagree is `JS`, `KS`, `MS` with each other, or with `J`.
#[test]
fn a_sub_truncation_that_is_not_triangular_or_exceeds_j_is_refused() {
    for (bytes, says) in [
        (with_subset(20, 21, 20), "is not triangular"),
        (with_subset(64, 64, 64), "exceeds the truncation T=63"),
    ] {
        let r = reader(&bytes);
        let err = r.decode_spectral_message(0).expect_err("refused");
        assert!(err.to_string().contains(says), "{err}");
        assert_eq!(
            r.try_spectral_counts_disagree(0).expect("a buffer read"),
            None
        );
    }
}

/// eccodes 2.34.1 counts the long simple section's values by its length and
/// refuses it, so its oracle is the source fixture's eccodes values, which
/// the eight octets past the truncation did not touch:
/// `spectral_simple_t63_data_long_expected.json`, copied from the source's
/// snapshot by `tools/build_spectral_count_fixtures.py`.
#[test]
fn the_long_simple_section_decodes_to_its_sources_eccodes_values() {
    let expected: serde_json::Value = serde_json::from_str(include_str!(
        "fixtures/spectral_simple_t63_data_long_expected.json"
    ))
    .unwrap();
    let got = reader(include_bytes!(
        "fixtures/spectral_simple_t63_data_long.grib1"
    ))
    .decode_spectral_message(0)
    .unwrap();
    assert_eq!(
        got.coefficients.len() as u64,
        expected["count"].as_u64().unwrap()
    );
    let sample = expected["sample"].as_array().unwrap();
    assert!(sample.len() > 10, "the oracle samples the field");
    for point in sample {
        let i = point[0].as_u64().unwrap() as usize;
        let want = point[1].as_f64().unwrap();
        let have = got.coefficients[i];
        // `grib_dump -j` prints six significant figures.
        assert!(
            (have - want).abs() <= 1e-5 * want.abs().max(1e-3),
            "coefficient {i}: {have} against eccodes' {want}"
        );
    }
}

/// `original` repacked at `bits` per value, with a BDS of `len` octets: its
/// header kept and the rest zero (BDS octets 1-3, octet 4's unused-bit count
/// and octet 11, and the total length, rewritten to match).
fn repacked(original: &[u8], bits: u8, len: usize) -> Vec<u8> {
    let bds = bds_offset(original);
    let mut out = original[..bds + 18].to_vec();
    out.resize(bds + len, 0);
    out[bds..bds + 3].copy_from_slice(&u32::try_from(len).unwrap().to_be_bytes()[1..]);
    out[bds + 3] &= 0xF0;
    out[bds + 10] = bits;
    out.extend_from_slice(b"7777");
    let total = u32::try_from(out.len()).unwrap();
    out[4..7].copy_from_slice(&total.to_be_bytes()[1..]);
    out
}

/// A packed bit total that is not a whole number of octets ends in a part
/// octet, which the truncation reads. A section that ends there, plus the
/// octet that makes its length even, holds nothing past it; one that stops
/// an octet short of the part octet is refused.
#[test]
fn a_packed_run_ending_inside_an_octet_is_counted_to_that_octet() {
    // Simple packs all but (0,0) from octet 16: 4159 values at 20 bits is
    // 83180 bits. Complex stores 462 values as 4-octet floats from octet 19
    // and packs 3698: at 11 bits, 40678 bits. Both end on an odd octet, so
    // a padding octet follows.
    for (original, bits, end) in [
        (SIMPLE, 20u8, 15 + 83_180usize.div_ceil(8)),
        (COMPLEX, 11, 18 + 462 * 4 + 40_678usize.div_ceil(8)),
    ] {
        assert_eq!(end % 2, 1, "{bits} bits end on an odd octet");
        let exact = reader(&repacked(original, bits, end + 1));
        assert!(exact.decode_spectral_message(0).is_ok(), "{bits} bits");
        assert_eq!(
            exact
                .try_spectral_counts_disagree(0)
                .expect("a buffer read"),
            None,
            "{bits} bits"
        );

        let short = reader(&repacked(original, bits, end - 1));
        assert!(short.decode_spectral_message(0).is_err(), "{bits} bits");
        assert_eq!(
            short
                .try_spectral_counts_disagree(0)
                .expect("a buffer read"),
            None,
            "{bits} bits"
        );
    }
}

/// More than 32 bits per value is refused, so such a message reports no
/// counts, even with octets past what the width would read.
#[test]
fn a_width_the_decode_refuses_reports_no_counts() {
    for (original, end) in [
        (SIMPLE, 15 + (4159usize * 33).div_ceil(8)),
        (COMPLEX, 18 + 462 * 4 + (3698usize * 33).div_ceil(8)),
    ] {
        let r = reader(&repacked(original, 33, end + end % 2 + 8));
        assert!(r.decode_spectral_message(0).is_err());
        assert_eq!(
            r.try_spectral_counts_disagree(0).expect("a buffer read"),
            None
        );
    }
}

/// A complex message whose sub-truncation is the whole truncation (KS = J)
/// packs no value, so a wide bits per value is never read and the message
/// decodes (#2155): it still says its section holds octets past the
/// truncation, as it does at any other width. The fixture's KS is 20, so J,
/// K and M (GDS octets 7-12) become 20 over T63's section.
#[test]
fn a_wide_width_that_packs_no_value_still_reports_counts() {
    let at_truncation = |t: u16, bits: u8| {
        let mut bytes = COMPLEX.to_vec();
        let gds =
            8 + (usize::from(bytes[8]) << 16 | usize::from(bytes[9]) << 8 | usize::from(bytes[10]));
        for i in 0..3 {
            bytes[gds + 6 + 2 * i..gds + 8 + 2 * i].copy_from_slice(&t.to_be_bytes());
        }
        let bds = bds_offset(&bytes);
        assert_eq!(bytes[bds + 16], 20, "the fixture's KS");
        bytes[bds + 10] = bits;
        reader(&bytes)
    };
    let narrow = at_truncation(20, 16);
    let note = narrow
        .try_spectral_counts_disagree(0)
        .expect("a buffer read")
        .expect("T63's section is longer than T20 reads");
    let wide = at_truncation(20, 40);
    let decoded = wide.decode_spectral_message(0).expect("KS = J decodes");
    assert_eq!(decoded.counts_disagree.as_deref(), Some(note.as_str()));
    assert_eq!(
        wide.try_spectral_counts_disagree(0).expect("a buffer read"),
        Some(note)
    );
    // One degree more packs values, and the width is refused again.
    let packed = at_truncation(21, 40);
    assert!(packed.decode_spectral_message(0).is_err());
    assert_eq!(
        packed
            .try_spectral_counts_disagree(0)
            .expect("a buffer read"),
        None
    );
}

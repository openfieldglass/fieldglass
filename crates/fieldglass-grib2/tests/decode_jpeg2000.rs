//! End-to-end decode of GRIB2 JPEG 2000 packing (DRS template 5.40) against the
//! bundled eccodes oracle.
//!
//! `jpeg2000_regular_latlon.grib2` is `regular_latlon_surface.grib2` (a 16×31
//! regular lat/lon surface field) re-encoded by eccodes 2.34.1 into `grid_jpeg`
//! (lossless, `typeOfCompressionUsed = 0`). Its §7 is a raw JPEG 2000
//! codestream (ISO/IEC 15444-1 Annex A — no JP2 boxes).
//!
//! The sibling `jpeg2000_regular_latlon_expected.json` was produced by eccodes
//! `grib_get_data` / `grib_get` (count, min/max/mean, anchored samples, and the
//! full §5 JPEG 2000 parameters). The codestream is decoded by the pure-Rust
//! `rust_j2k` crate (see ADR-0001); this test is the byte-for-byte cross-check
//! against the eccodes oracle that gates that dependency. Provenance in
//! `tests/fixtures/NOTICE.md`.

use fieldglass_grib2::{Grib2Reader, GridTemplate};
use serde_json::Value;
use std::path::Path;
use std::time::{Duration, Instant};

/// Decode `seed`'s first message, which must be refused, and say what it
/// was refused for. The refusal must cost far less than a real decode: at
/// most ten times the decode of the small committed 16×31 field. The two are
/// timed alternately (decode, refuse, decode, ...) for five runs each, the
/// least of each, so a burst of load falls on both and a slow or
/// instrumented runner moves both. Decoding the seed's stated 8192 × 8192
/// image takes seconds where this takes microseconds, so the factor leaves
/// room for noise and still fails the regression. A decode too quick to
/// measure would make the ceiling noise, so it counts as at least 1 ms, and
/// the refusal then has at least 10 ms; the failure message prints the
/// ceiling that was used.
#[track_caller]
fn refusal_costs_less_than_a_small_decode(seed: &[u8]) -> String {
    const SMALL: &[u8] = include_bytes!("fixtures/jpeg2000_regular_latlon.grib2");
    let small = Grib2Reader::from_bytes(SMALL.to_vec()).expect("parse");
    let reader = Grib2Reader::from_bytes(seed.to_vec()).expect("parse");
    let (decode, refuse) = alternating(
        5,
        || small.decode_message_values(0).expect("decodes"),
        || reader.decode_message_values(0).expect_err("refused"),
    );
    let ceiling = decode.max(Duration::from_millis(1)) * 10;
    println!(
        "margin jpeg2000 refusal: {:.2}",
        ceiling.as_secs_f64() / refuse.as_secs_f64()
    );
    assert!(
        refuse <= ceiling,
        "the refusal took {refuse:?}, over the {ceiling:?} that ten times a real decode \
         ({decode:?}, at least 1 ms) allows"
    );
    reader
        .decode_message_values(0)
        .expect_err("refused")
        .to_string()
}

/// The least of `runs` timings each of `a` and `b`, taken alternately.
fn alternating<A, B>(
    runs: u32,
    mut a: impl FnMut() -> A,
    mut b: impl FnMut() -> B,
) -> (Duration, Duration) {
    let (mut least_a, mut least_b) = (Duration::MAX, Duration::MAX);
    for _ in 0..runs {
        let start = Instant::now();
        std::hint::black_box(a());
        least_a = least_a.min(start.elapsed());
        let start = Instant::now();
        std::hint::black_box(b());
        least_b = least_b.min(start.elapsed());
    }
    (least_a, least_b)
}

/// Load a fixture's bytes and its `*_expected.json` value oracle.
fn load(fixture: &str) -> (Vec<u8>, Value) {
    let dir = Path::new("tests/fixtures");
    let bytes =
        std::fs::read(dir.join(fixture)).unwrap_or_else(|e| panic!("read fixture {fixture}: {e}"));
    let stem = fixture
        .strip_suffix(".grib2")
        .expect("fixture is a .grib2 file");
    let oracle_path = dir.join(format!("{stem}_expected.json"));
    let text = std::fs::read_to_string(&oracle_path)
        .unwrap_or_else(|e| panic!("read oracle {}: {e}", oracle_path.display()));
    let oracle = serde_json::from_str(&text)
        .unwrap_or_else(|e| panic!("parse oracle {}: {e}", oracle_path.display()));
    (bytes, oracle)
}

#[test]
fn jpeg2000_decodes_against_eccodes_oracle() {
    // Re-encoded 16×31 regular lat/lon: the small, controlled case.
    check_against_oracle("jpeg2000_regular_latlon.grib2");
}

#[test]
fn jpeg2000_on_a_lambert_grid_decodes_against_eccodes_oracle() {
    // Real NCEP RAP surface temperature: JPEG 2000 on a 451×337 Lambert
    // (3.30) grid. The synthetic fixtures cover the packing on a lat/lon grid
    // and other packings on Lambert; nothing covered a producer shipping this
    // combination, which is what RAP actually emits.
    let fixture = "rap_jpeg2000_lambert.grib2";
    check_against_oracle(fixture);

    let bytes = std::fs::read(Path::new("tests/fixtures").join(fixture)).expect("fixture");
    let reader = Grib2Reader::from_bytes(bytes).expect("fixture parses");
    assert!(
        matches!(
            reader.messages()[0].gds().template,
            GridTemplate::Lambert(_)
        ),
        "{fixture}: GDS template 3.30 (Lambert Conformal)"
    );
}

fn check_against_oracle(fixture: &str) {
    let (bytes, oracle) = load(fixture);
    let reader = Grib2Reader::from_bytes(bytes).expect("fixture parses");
    assert_eq!(
        reader.messages().len(),
        1,
        "{fixture}: single-message fixture"
    );

    let msg = &reader.messages()[0];
    assert_eq!(
        msg.drs().template_number,
        40,
        "{fixture}: DRS template 5.40"
    );
    assert_eq!(
        msg.drs().template_name(),
        "jpeg",
        "{fixture}: template name"
    );

    // §5 packing parameters must match the eccodes oracle exactly.
    let s5 = &oracle["section5"];
    let t = msg
        .drs()
        .jpeg2000()
        .unwrap_or_else(|| panic!("{fixture}: §5 carries the JPEG 2000 template"));
    assert_eq!(
        t.bits_per_value as u64,
        s5["bitsPerValue"].as_u64().unwrap(),
        "{fixture}: bitsPerValue",
    );
    assert_eq!(
        t.binary_scale_factor as i64,
        s5["binaryScaleFactor"].as_i64().unwrap(),
        "{fixture}: binaryScaleFactor",
    );
    assert_eq!(
        t.decimal_scale_factor as i64,
        s5["decimalScaleFactor"].as_i64().unwrap(),
        "{fixture}: decimalScaleFactor",
    );
    assert_eq!(
        t.type_of_compression_used as u64,
        s5["typeOfCompressionUsed"].as_u64().unwrap(),
        "{fixture}: typeOfCompressionUsed",
    );

    let present: Vec<f64> = reader
        .decode_message_values(0)
        .unwrap_or_else(|e| panic!("{fixture}: JPEG 2000 decode succeeds: {e:?}"))
        .into_iter()
        .map(|v| v.expect("no missing values"))
        .collect();

    let count = oracle["count"].as_u64().expect("oracle count") as usize;
    let tol = oracle["tolerance_absolute"]
        .as_f64()
        .expect("oracle tolerance");
    assert_eq!(present.len(), count, "{fixture}: value count");

    let min = present.iter().cloned().fold(f64::INFINITY, f64::min);
    let max = present.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
    let mean: f64 = present.iter().sum::<f64>() / present.len() as f64;

    let want_min = oracle["min"].as_f64().expect("oracle min");
    let want_max = oracle["max"].as_f64().expect("oracle max");
    let want_mean = oracle["mean"].as_f64().expect("oracle mean");
    assert!(
        (min - want_min).abs() < tol,
        "{fixture}: min {min} vs {want_min}"
    );
    assert!(
        (max - want_max).abs() < tol,
        "{fixture}: max {max} vs {want_max}"
    );
    assert!(
        (mean - want_mean).abs() < tol,
        "{fixture}: mean {mean} vs {want_mean}"
    );

    let samples = oracle["samples"].as_object().expect("oracle samples");
    assert!(
        !samples.is_empty(),
        "{fixture}: oracle anchors at least one sample"
    );
    for (idx, want) in samples {
        let i: usize = idx.parse().expect("sample index is an integer");
        let want = want.as_f64().expect("sample value is a number");
        let got = present[i];
        assert!(
            (got - want).abs() < tol,
            "{fixture}: values[{i}] was {got}, expected {want}"
        );
    }
}

/// A codestream whose SIZ states a far larger image than the field is refused
/// on that statement, before any of it is decoded (#848).
///
/// The committed fuzz seed (provenance in `fuzz/README.md`) is
/// `jpeg2000_regular_latlon.grib2` on a 1 × 1 grid with a 102-byte codestream
/// stating 8192 × 8192. Decoding it in full took about 14 s before the sample
/// count refused it. The refusal now names SIZ, which only the pre-decode
/// check does. The issue asks for under 10 ms; the test holds the refusal to ten
/// times a real small decode (at least 1 ms), timed in the same run, which a
/// loaded runner moves along with it.
#[test]
fn a_codestream_far_larger_than_its_field_is_refused_before_decoding() {
    let bytes = include_bytes!("fuzz_seeds/jpeg2000_codestream_8192x8192_on_1x1.grib2");
    let err = refusal_costs_less_than_a_small_decode(bytes);
    assert!(
        err.contains("SIZ states a 8192×8192 image (67108864 samples) but 1 values are required"),
        "{err}"
    );
    let reader = Grib2Reader::from_bytes(bytes.to_vec()).expect("parse");
    let err = reader.decode_message_values(0).expect_err("refused");
    assert_eq!(
        err.rule().map(|r| r.id()),
        Some("grib2.data.values"),
        "{err}"
    );
}

/// A JP2 file in §7 is refused before it is decoded (#1801).
///
/// Template 5.40 carries a raw JPEG 2000 codestream, which opens with SOC
/// (`FF 4F`). rust-j2k 0.4.0 also decodes JP2 files, so the seed (provenance in
/// `tools/build_grib2_jp2_fuzz_seed.py`) went around the SIZ check above:
/// its 337-byte JP2 states 8192 × 8192 on a 1 × 1 grid, and was decoded in
/// full, 67 M samples and 266 MB, before the sample count refused it. eccodes
/// refuses it too ("openjpeg: Expected a SOC marker").
#[test]
fn a_jp2_file_in_section_7_is_refused_before_decoding() {
    let bytes = include_bytes!("fuzz_seeds/jpeg2000_jp2_8192x8192_on_1x1.grib2");
    let err = refusal_costs_less_than_a_small_decode(bytes);
    assert!(
        err.contains("does not start with a JPEG 2000 codestream's SOC marker"),
        "{err}"
    );
}

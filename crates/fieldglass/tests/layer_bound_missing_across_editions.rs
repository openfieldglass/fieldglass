//! One layer, `500 hPa top, bottom unknown`, in each edition, against the
//! single level at 500 hPa, in both functions that compare levels:
//! `Session::vector_mismatch` and `fetchplan::verify_message` (#2543).
//!
//! The editions differ on purpose, and each function follows its edition's
//! rule. A GRIB2 layer whose second surface has the first's type and its
//! value coded missing may mean the producer wrote no bottom, so it matches
//! the single level (#2500, #2539). A GRIB1 layer of type 101 with its
//! bottom coded missing is a layer by its type, so it is not an isobaric
//! level of type 100 (#2514; ADR 0024). Both messages rewrite a committed
//! one in memory: `uv_mismatch.grib1`'s first message and
//! `gfs_c255_latlon.grib2` (see `fixtures/NOTICE.md`).

use fieldglass::Session;
use fieldglass::api::MessageInfo;
use fieldglass::fetchplan::{Expectation, Manifest, Mismatch, Wgrib2Idx, verify_message};

const UV1: &[u8] = include_bytes!("fixtures/uv_mismatch.grib1");
const GFS: &[u8] = include_bytes!("../../fieldglass-grib2/tests/fixtures/gfs_c255_latlon.grib2");

/// `uv_mismatch.grib1`'s first message at level type `kind`, PDS octets
/// 11-12 `octets`.
fn grib1_at(kind: u8, octets: [u8; 2]) -> Vec<u8> {
    let length = usize::from(UV1[4]) << 16 | usize::from(UV1[5]) << 8 | usize::from(UV1[6]);
    let mut msg = UV1[..length].to_vec();
    msg[8 + 9] = kind;
    msg[8 + 10..8 + 12].copy_from_slice(&octets);
    msg
}

/// `gfs_c255_latlon.grib2` with its first and second fixed surfaces (type,
/// scale factor, scaled value) rewritten.
fn grib2_at(first: (u8, u8, u32), second: (u8, u8, u32)) -> Vec<u8> {
    let mut msg = GFS.to_vec();
    let mut at = 16;
    while msg[at + 4] != 4 {
        at += u32::from_be_bytes(msg[at..at + 4].try_into().unwrap()) as usize;
    }
    for (octet, (kind, scale, value)) in [(at + 22, first), (at + 28, second)] {
        msg[octet] = kind;
        msg[octet + 1] = scale;
        msg[octet + 2..octet + 6].copy_from_slice(&value.to_be_bytes());
    }
    msg
}

/// A wgrib2-style line at `level`, with no name, reference time or
/// forecast, so only the level is compared.
fn line(level: &str) -> Expectation {
    let text = format!("1:0:d=2026090400:UGRD:{level}:anl:\n");
    let mut expect = Wgrib2Idx::parse("o", &text)
        .expect("the line parses")
        .items()[0]
        .expectation
        .clone();
    expect.abbreviation = None;
    expect.reference_time = None;
    expect.forecast = None;
    expect
}

fn holds(level: &str, info: &MessageInfo) -> bool {
    match verify_message(&line(level), info) {
        Ok(()) => true,
        Err(Mismatch::Field { field: "level", .. }) => false,
        Err(other) => panic!("{level}: refused for another reason: {other:?}"),
    }
}

/// Each edition's `500 hPa top, bottom unknown` against `500 hPa`.
#[test]
fn an_unknown_bottom_against_the_single_level_at_its_top() {
    let grib1 = Session::open([grib1_at(101, [50, 0xFF]), grib1_at(100, [0x01, 0xF4])].concat())
        .expect("opens");
    let grib2 = Session::open(
        [
            grib2_at((100, 0, 50_000), (100, 0, u32::MAX)),
            grib2_at((100, 0, 50_000), (255, 0xFF, u32::MAX)),
        ]
        .concat(),
    )
    .expect("opens");
    let level = |s: &Session, u, v| s.vector_mismatch(u, v).expect("answers").level;
    let message = |s: &Session, i| s.message(i).expect("lists");

    // GRIB1: a layer type is no single level, in both functions.
    assert_eq!(
        level(&grib1, 0, 1),
        Some(["500 hPa top, bottom missing".into(), "500 hPa".into()])
    );
    assert!(!holds("500 mb", &message(&grib1, 0)));
    assert!(holds("500-850 mb", &message(&grib1, 0)));
    assert!(holds("500 mb", &message(&grib1, 1)));

    // GRIB2: the unknown bottom may be no bottom, in both functions.
    assert_eq!(level(&grib2, 0, 1), None);
    assert!(holds("500 mb", &message(&grib2, 0)));
    assert!(holds("500-850 mb", &message(&grib2, 0)));
    assert!(holds("500 mb", &message(&grib2, 1)));
}

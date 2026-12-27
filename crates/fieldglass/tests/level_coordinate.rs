//! `MessageInfo::level_coordinate` (#2565): a GRIB message's level as one
//! number on a vertical coordinate, read from Code Table 3 at the message's
//! center or from Code Table 4.5, through `Session::message` and
//! `Session::message_listing`.
//!
//! Each case patches one level into a real message: ECMWF's
//! `j_consecutive_latlon.grib1` and NCEP's GFS groups fixture
//! (`tests/fixtures/NOTICE.md`).
//!
//! An integration test because it reads files under `tests/fixtures`, which
//! the published crate leaves out.
#![cfg(all(feature = "grib1", feature = "grib2"))]

use fieldglass::Session;
use fieldglass_grib1::{level_unit, lookup_level_type};

const GRIB1_BASE: &[u8] =
    include_bytes!("../../fieldglass-grib1/tests/fixtures/j_consecutive_latlon.grib1");
const GFS: &[u8] = include_bytes!("fixtures/gfs_1p00_groups.grib2");

/// The coordinate of message 0 of `bytes` as JSON, after checking the
/// listing says the same.
fn coordinate(bytes: Vec<u8>) -> String {
    let session = Session::open(bytes).expect("the message opens");
    let info = session.message(0).expect("message 0");
    let listing = session.message_listing(0).expect("message 0");
    assert_eq!(listing.level_coordinate, info.level_coordinate);
    serde_json::to_string(&info.level_coordinate).expect("JSON")
}

/// The GRIB1 base message from `centre` at level type `kind`, PDS octets 11
/// and 12 `octets`.
fn grib1(centre: u8, kind: u8, octets: [u8; 2]) -> String {
    let mut message = GRIB1_BASE.to_vec();
    // PDS octets 5 (center) and 10 to 12, after the 8-octet Indicator Section.
    message[8 + 4] = centre;
    message[8 + 9] = kind;
    message[8 + 10..8 + 12].copy_from_slice(&octets);
    coordinate(message)
}

const ECMWF: u8 = 98;
const NCEP: u8 = 7;
const JMA: u8 = 34;

#[test]
fn a_grib1_level_is_placed_by_code_table_3_at_its_center() {
    let one = |value: u16| value.to_be_bytes();
    let cases: &[(u8, u8, [u8; 2], &str)] = &[
        // Pressure, in pascals, from hectopascals and from pascals.
        (
            ECMWF,
            100,
            one(850),
            r#"{"kind":"pressure","pascals":85000.0}"#,
        ),
        (
            NCEP,
            100,
            one(850),
            r#"{"kind":"pressure","pascals":85000.0}"#,
        ),
        (
            ECMWF,
            210,
            one(50_000),
            r#"{"kind":"pressure","pascals":50000.0}"#,
        ),
        (
            NCEP,
            126,
            one(50_000),
            r#"{"kind":"pressure","pascals":50000.0}"#,
        ),
        // One octet of all ones is part of a value; only both are missing.
        (
            ECMWF,
            105,
            [0xFF, 0xFE],
            r#"{"kind":"height_above_ground","meters":65534.0}"#,
        ),
        (
            ECMWF,
            105,
            [0, 0xFF],
            r#"{"kind":"height_above_ground","meters":255.0}"#,
        ),
        // At NCEP, 210 is the boundary layer cloud top, which takes no value.
        (NCEP, 210, one(50_000), "null"),
        // 126 is NCEP's own: at ECMWF the code has no name, and is placed by
        // its value as written.
        (
            ECMWF,
            126,
            one(500),
            r#"{"kind":"other","levelType":126,"value":500.0}"#,
        ),
        // Heights above ground, in meters, from meters and from centimeters.
        (
            ECMWF,
            105,
            one(10),
            r#"{"kind":"height_above_ground","meters":10.0}"#,
        ),
        (
            ECMWF,
            125,
            one(1_000),
            r#"{"kind":"height_above_ground","meters":10.0}"#,
        ),
        (
            ECMWF,
            125,
            one(250),
            r#"{"kind":"height_above_ground","meters":2.5}"#,
        ),
        // The ground and mean sea level, apart, whatever their octets hold.
        (ECMWF, 1, one(7), r#"{"kind":"ground"}"#),
        (NCEP, 102, one(0), r#"{"kind":"mean_sea_level"}"#),
        // Every other type of one value, in its table's unit.
        (
            ECMWF,
            20,
            one(27_315),
            r#"{"kind":"other","levelType":20,"value":273.15}"#,
        ),
        (
            ECMWF,
            103,
            one(1_500),
            r#"{"kind":"other","levelType":103,"value":1500.0}"#,
        ),
        (
            ECMWF,
            107,
            one(9_950),
            r#"{"kind":"other","levelType":107,"value":0.995}"#,
        ),
        (
            ECMWF,
            113,
            one(320),
            r#"{"kind":"other","levelType":113,"value":320.0}"#,
        ),
        (
            ECMWF,
            115,
            one(30),
            r#"{"kind":"other","levelType":115,"value":30.0}"#,
        ),
        (
            ECMWF,
            160,
            one(5),
            r#"{"kind":"other","levelType":160,"value":5.0}"#,
        ),
        (
            NCEP,
            235,
            one(205),
            r#"{"kind":"other","levelType":235,"value":20.5}"#,
        ),
        (
            NCEP,
            241,
            one(4),
            r#"{"kind":"other","levelType":241,"value":4.0}"#,
        ),
        (
            JMA,
            213,
            one(3),
            r#"{"kind":"other","levelType":213,"value":3.0}"#,
        ),
        // A code no table names.
        (
            ECMWF,
            150,
            one(7),
            r#"{"kind":"other","levelType":150,"value":7.0}"#,
        ),
        // Nothing to place: a value coded missing, a layer, a type that
        // takes no value, and level type 255.
        (ECMWF, 100, [0xFF, 0xFF], "null"),
        (ECMWF, 210, [0xFF, 0xFF], "null"),
        (ECMWF, 101, [50, 100], "null"),
        (ECMWF, 106, [0, 1], "null"),
        (ECMWF, 2, one(0), "null"),
        (ECMWF, 200, one(0), "null"),
        (ECMWF, 255, one(0), "null"),
    ];
    for &(centre, kind, octets, expected) in cases {
        assert_eq!(
            grib1(centre, kind, octets),
            expected,
            "type {kind} at center {centre}, octets {octets:?}"
        );
    }
}

/// The rows the coordinate reads a pressure from by their unit are all
/// isobaric levels: every type of one value Code Table 3 states in pascals,
/// at the centers that have a table of their own and at any other.
#[test]
fn every_grib1_level_stated_in_pascals_is_isobaric() {
    let mut seen = Vec::new();
    for centre in [0, NCEP, JMA, ECMWF] {
        for kind in 0..=u8::MAX {
            if level_unit(kind, centre) != Some("Pa") {
                continue;
            }
            let name = lookup_level_type(kind, centre).expect("a row with a unit is named");
            assert!(name.contains("Isobaric"), "type {kind} at {centre}: {name}");
            assert_eq!(
                grib1(centre, kind, 1_000u16.to_be_bytes()),
                r#"{"kind":"pressure","pascals":1000.0}"#,
                "type {kind} at {centre}"
            );
            seen.push((centre, kind));
        }
    }
    assert_eq!(seen, [(0, 210), (NCEP, 126), (JMA, 210), (ECMWF, 210)]);
}

/// A GRIB2 fixed surface as `(type, scale factor octet, scaled value)`.
type Surface = (u64, u64, u64);

/// The GFS message 8 with its first surface `first` and second `second`,
/// each `(type, scale factor octet, scaled value)` as §4 octets 23-28 and
/// 29-34 write them.
fn grib2(first: Surface, second: Surface) -> String {
    let mut message = split(GFS).swap_remove(8);
    let s4 = section(&message, 4);
    let mut set = |octet: usize, width: usize, value: u64| {
        let at = s4 + octet - 1;
        message[at..at + width].copy_from_slice(&value.to_be_bytes()[8 - width..]);
    };
    set(23, 1, first.0);
    set(24, 1, first.1);
    set(25, 4, first.2);
    set(29, 1, second.0);
    set(30, 1, second.1);
    set(31, 4, second.2);
    coordinate(message)
}

const NONE: Surface = (255, 0xFF, 0xFFFF_FFFF);
const MISSING: u64 = 0xFFFF_FFFF;

#[test]
fn a_grib2_level_is_placed_by_its_first_surface() {
    let cases: &[(Surface, Surface, &str)] = &[
        (
            (100, 0, 85_000),
            NONE,
            r#"{"kind":"pressure","pascals":85000.0}"#,
        ),
        // A negative scale factor, sign and magnitude: 850 × 10² Pa.
        (
            (100, 0x82, 850),
            NONE,
            r#"{"kind":"pressure","pascals":85000.0}"#,
        ),
        (
            (103, 0, 10),
            NONE,
            r#"{"kind":"height_above_ground","meters":10.0}"#,
        ),
        (
            (103, 1, 25),
            NONE,
            r#"{"kind":"height_above_ground","meters":2.5}"#,
        ),
        ((1, 0, 0), NONE, r#"{"kind":"ground"}"#),
        ((101, 0xFF, MISSING), NONE, r#"{"kind":"mean_sea_level"}"#),
        (
            (107, 0, 320),
            NONE,
            r#"{"kind":"other","levelType":107,"value":320.0}"#,
        ),
        (
            (104, 4, 9_950),
            NONE,
            r#"{"kind":"other","levelType":104,"value":0.995}"#,
        ),
        (
            (108, 0, 3_000),
            NONE,
            r#"{"kind":"other","levelType":108,"value":3000.0}"#,
        ),
        // A second surface of the first's type with its value coded missing
        // leaves a single level (#2500).
        (
            (100, 0, 50_000),
            (100, 0xFF, MISSING),
            r#"{"kind":"pressure","pascals":50000.0}"#,
        ),
        (
            (103, 0, 10),
            (103, 0, MISSING),
            r#"{"kind":"height_above_ground","meters":10.0}"#,
        ),
        (
            (103, 0, 10),
            (103, 0xFF, 5),
            r#"{"kind":"height_above_ground","meters":10.0}"#,
        ),
        // Nothing to place: a surface that names a place other than the
        // ground or the sea, a value or a first surface coded missing, and a
        // layer, a second surface of another type with its value missing
        // included, as a named one of the first's type.
        ((2, 0, 0), NONE, "null"),
        ((100, 0xFF, MISSING), NONE, "null"),
        ((100, 0, MISSING), NONE, "null"),
        (NONE, NONE, "null"),
        ((100, 0, 50_000), (100, 0, 85_000), "null"),
        ((103, 0, 10), (100, 0xFF, MISSING), "null"),
        ((1, 0, 0), (1, 0xFF, MISSING), "null"),
        ((1, 0, 0), (8, 0xFF, MISSING), "null"),
        ((10, 0, 0), (10, 0xFF, MISSING), "null"),
        ((103, 0, 10), (103, 0, 100), "null"),
    ];
    for &(first, second, expected) in cases {
        assert_eq!(grib2(first, second), expected, "{first:?} {second:?}");
    }
}

/// The messages of a file, each as its bytes.
fn split(mut bytes: &[u8]) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    while bytes.len() >= 16 {
        assert_eq!(&bytes[..4], b"GRIB");
        let length = usize::try_from(u64::from_be_bytes(
            bytes[8..16].try_into().expect("8 bytes"),
        ))
        .expect("a length");
        out.push(bytes[..length].to_vec());
        bytes = &bytes[length..];
    }
    out
}

/// Where GRIB2 section `number` of `message` starts.
fn section(message: &[u8], number: u8) -> usize {
    let mut at = 16;
    while &message[at..at + 4] != b"7777" {
        if message[at + 4] == number {
            return at;
        }
        at += usize::try_from(u32::from_be_bytes(
            message[at..at + 4].try_into().expect("4 bytes"),
        ))
        .expect("a section length");
    }
    panic!("no section {number}");
}

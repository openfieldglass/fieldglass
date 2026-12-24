//! `MessageFilter`'s `typeOfLevel` and the GRIB1 layers its `level` reads by
//! their top, checked through `Session::find_messages` on messages patched
//! from the `j_consecutive_latlon` bases (#2053).
//!
//! An integration test because both read files under `tests/fixtures`, which
//! the published `fieldglass` crate leaves out: a unit test in `src/` that
//! included them would not compile from the `.crate`.

// A build without one of these leaves out the tests that read it, and so
// leaves some helpers and fixtures here unused (#2394).
#![cfg_attr(not(feature = "grib2"), allow(dead_code, unused_imports))]

use fieldglass::{KeyCondition, MessageFilter, Session};

const BASE1: &[u8] =
    include_bytes!("../../fieldglass-grib1/tests/fixtures/j_consecutive_latlon.grib1");
const BASE2: &[u8] =
    include_bytes!("../../fieldglass-grib2/tests/fixtures/j_consecutive_latlon.grib2");
const ORACLE: &str = include_str!("fixtures/type_of_level.eccodes.ref.json");

/// GRIB1 PDS octets, as 0-based indices into a message whose PDS starts at
/// byte 8: the originating center (octet 5), the level type (octet 10) and
/// the two level octets (11 and 12).
const G1_CENTRE: usize = 8 + 4;
const G1_LEVEL_TYPE: usize = 8 + 9;
const G1_LEVEL: usize = 8 + 10;

/// Where GRIB2 section `number` of `message` starts.
fn grib2_section(message: &[u8], number: u8) -> usize {
    let mut at = 16;
    while &message[at..at + 4] != b"7777" {
        let length = u32::from_be_bytes(message[at..at + 4].try_into().expect("4 bytes"));
        if message[at + 4] == number {
            return at;
        }
        at += usize::try_from(length).expect("a section length");
    }
    panic!("no section {number}");
}

/// The messages `typeOfLevel` `name` keeps in `message`.
fn kept(message: Vec<u8>, key: MessageFilter) -> Vec<u32> {
    Session::open(message)
        .expect("the patched message opens")
        .find_messages(&key)
        .expect("a filter over messages")
}

fn type_of_level(name: &str) -> MessageFilter {
    MessageFilter::new().type_of_level(KeyCondition::one_of([name]))
}

/// The name eccodes 2.34.1 gives, for every GRIB2 first-surface type alone
/// and as a layer at ECMWF and NCEP, and every GRIB1 level type at every
/// center with a local file and two without, is the one a filter keeps the
/// message by. The oracle's messages are these bases with the center and
/// types rewritten by `grib_set` (`tools/gen_type_of_level.py --oracle`), so
/// the GRIB2 surfaces keep the base's scale factors and values, coded
/// missing, and the GRIB1 level octets are 0. The patches here write the
/// same surface, center and level octets, which are all `typeOfLevel`
/// reads. The files are not byte for byte the same: for a GRIB1 center
/// other than ECMWF, `grib_set` also drops the base's ECMWF local extension
/// from section 1.
#[cfg(feature = "grib2")]
#[test]
fn every_surface_type_is_named_as_eccodes_names_it() {
    let oracle: serde_json::Value = serde_json::from_str(ORACLE).expect("the oracle reads");
    let number = |case: &serde_json::Value, key: &str| {
        u8::try_from(case[key].as_u64().expect("a number in the oracle")).expect("an octet")
    };
    let section1 = grib2_section(BASE2, 1);
    let section4 = grib2_section(BASE2, 4);
    assert_eq!(BASE2[section4 + 7..section4 + 9], [0, 0], "template 4.0");
    let mut checked = 0;
    for case in oracle["grib2"].as_array().expect("GRIB2 cases") {
        let mut message = BASE2.to_vec();
        message[section1 + 5..section1 + 7].copy_from_slice(&[0, number(case, "centre")]);
        // §4 template 4.0 octets 23 and 29: the two surface types.
        message[section4 + 22] = number(case, "first");
        message[section4 + 28] = number(case, "second");
        let name = case["typeOfLevel"].as_str().expect("a name");
        assert_eq!(kept(message, type_of_level(name)), [0], "{case}");
        checked += 1;
    }
    for case in oracle["grib1"].as_array().expect("GRIB1 cases") {
        let mut message = BASE1.to_vec();
        message[G1_CENTRE] = number(case, "centre");
        message[G1_LEVEL_TYPE] = number(case, "type");
        message[G1_LEVEL..G1_LEVEL + 2].copy_from_slice(&[0, 0]);
        let name = case["typeOfLevel"].as_str().expect("a name");
        assert_eq!(kept(message, type_of_level(name)), [0], "{case}");
        checked += 1;
    }
    assert_eq!(checked, 2 * 256 * 2 + 7 * 256);
}

/// The GRIB1 layers `level` reads by their top octet are the layers of the
/// GRIB1 reader's own Code Table 3, the one its level text comes from, at
/// every center with a table of its own and at one without, so the two lists
/// cannot drift apart. With level octets 1 and 2, a layer's `level` is `1`
/// and any other type's is `258`; a type whose octets mean nothing has none.
#[test]
fn the_grib1_layers_are_the_readers() {
    let level = |l: &str| MessageFilter::new().level(KeyCondition::one_of([l]));
    for centre in [7, 34, 74, 98] {
        for code in 0..=255 {
            let mut message = BASE1.to_vec();
            message[G1_CENTRE] = centre;
            message[G1_LEVEL_TYPE] = code;
            message[G1_LEVEL..G1_LEVEL + 2].copy_from_slice(&[1, 2]);
            let reader = fieldglass_grib1::Grib1Reader::from_bytes(message.clone())
                .expect("the patched message opens");
            let shown = fieldglass_grib1::level_value_str(reader.messages()[0].pds());
            let by_top = kept(message.clone(), level("1"));
            let whole = kept(message, level("258"));
            let none: [u32; 0] = [];
            match shown {
                None => assert_eq!((by_top, whole), (none.to_vec(), none.to_vec())),
                Some(text) if text.contains(" \u{2013} ") => {
                    assert_eq!(
                        (by_top, whole),
                        (vec![0], none.to_vec()),
                        "{code} at {centre}"
                    );
                }
                Some(_) => {
                    assert_eq!(
                        (by_top, whole),
                        (none.to_vec(), vec![0]),
                        "{code} at {centre}"
                    );
                }
            }
        }
    }
}

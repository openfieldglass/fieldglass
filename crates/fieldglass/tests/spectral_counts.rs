//! A spectral message that disagrees with its own truncation says so to every
//! host, in the message and the message list, before anything is decoded, and
//! its map is still drawn by the truncation (#2062).
//!
//! The counts and the coefficients have their oracle in the format crates
//! (`tests/spectral_counts.rs` in each). What is pinned here is the routing:
//! that the format crate's text reaches the DTO every host binds, for both
//! editions, and stays `None` on a message that agrees.

// Every test here reads a GRIB message, of either edition.
#![cfg(any(feature = "grib1", feature = "grib2"))]

use fieldglass::{DecodeOptions, Session};

fn session(bytes: &[u8]) -> Session {
    Session::open(bytes.to_vec()).expect("open")
}

/// The message and its listing carry `says`, and the map still decodes.
fn routed(bytes: &[u8], says: &str) {
    let s = session(bytes);
    let info = s.message(0).expect("message");
    let note = info
        .counts_disagree
        .expect("the message says its counts disagree");
    assert!(note.contains(says), "{note:?} should say {says:?}");
    assert_eq!(
        s.message_listing(0)
            .expect("listing")
            .counts_disagree
            .as_deref(),
        Some(note.as_str()),
        "the listing says what the message says"
    );
    let json = serde_json::to_value(s.message(0).unwrap()).unwrap();
    assert_eq!(json["countsDisagree"].as_str(), Some(note.as_str()));
    let field = s
        .decode(0, &DecodeOptions::default())
        .expect("the map is drawn by the truncation");
    assert!(field.stats.valid_count > 0);
}

#[cfg(feature = "grib2")]
#[test]
fn a_grib2_message_whose_counts_disagree_says_so() {
    routed(
        include_bytes!(
            "../../fieldglass-grib2/tests/fixtures/spectral_complex_t63_values_100.grib2"
        ),
        "§5 declares 100 values where truncation T63 holds 4160",
    );
}

#[cfg(feature = "grib1")]
#[test]
fn a_grib1_section_longer_than_its_truncation_says_so() {
    routed(
        include_bytes!(
            "../../fieldglass-grib1/tests/fixtures/spectral_complex_t63_data_long.grib1"
        ),
        "the data section holds 8 octets past the last value of truncation T63",
    );
}

#[cfg(all(feature = "grib1", feature = "grib2"))]
#[test]
fn a_message_whose_counts_agree_says_nothing() {
    for bytes in [
        &include_bytes!("../../fieldglass-grib2/tests/fixtures/spectral_complex_t63.grib2")[..],
        &include_bytes!("../../fieldglass-grib1/tests/fixtures/spectral_complex_t63.grib1")[..],
        &include_bytes!("../../fieldglass-grib2/tests/fixtures/regular_latlon_surface.grib2")[..],
    ] {
        let s = session(bytes);
        assert_eq!(s.message(0).unwrap().counts_disagree, None);
        assert_eq!(s.message_listing(0).unwrap().counts_disagree, None);
    }
}

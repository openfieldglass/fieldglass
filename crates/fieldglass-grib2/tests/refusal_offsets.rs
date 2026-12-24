//! Where a refusal's byte offset points (#2286): at the first octet its
//! check is about, which is where the `fatal` finding for it starts, on every
//! route a check is made by. The validator's tests hold the findings to
//! `grib_dump -O`; these hold the routes no validator fixture reaches.

use fieldglass_grib2::{Grib2Reader, RasterOptions};

/// Where §3 of the message at the start of `bytes` starts: after §0 and §1,
/// and §2 when there is one.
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

/// `bytes` with §3 octets 7-10, its number of data points, one more.
fn one_point_more(mut bytes: Vec<u8>) -> (Vec<u8>, u64) {
    let at = section_3(&bytes);
    let count = u32::from_be_bytes(bytes[at + 6..at + 10].try_into().expect("4"));
    bytes[at + 6..at + 10].copy_from_slice(&(count + 1).to_be_bytes());
    (bytes, at as u64)
}

/// A reduced raster, which a JPEG 2000 message gives, checks §3's count on
/// its own route, and refuses it at octet 7, as the full decode does.
#[test]
fn a_reduced_raster_refuses_the_point_count_at_its_octets() {
    let (bytes, s3) = one_point_more(
        std::fs::read("tests/fixtures/jpeg2000_regular_latlon.grib2").expect("fixture"),
    );
    let reader = Grib2Reader::from_bytes(bytes).expect("opens");
    let full = reader.decode_message_values(0).expect_err("refused");
    let reduced = reader
        .decode_message_raster_with(0, RasterOptions::new(1))
        .expect_err("refused");
    for err in [&full, &reduced] {
        let at = err.location().expect("a location");
        assert_eq!(at.section, Some(3), "{err}");
        assert_eq!(at.byte_offset, Some(s3 + 6), "{err}");
        assert_eq!(err.rule().map(|r| r.id()), Some("grib2.grid.point-count"));
    }
}

/// A matrix decode checks §3's count on its own route too.
#[test]
fn a_matrix_decode_refuses_the_point_count_at_its_octets() {
    let (bytes, s3) = one_point_more(
        std::fs::read("tests/fixtures/matrix_reshape_16x31.grib2").expect("fixture"),
    );
    let reader = Grib2Reader::from_bytes(bytes).expect("opens");
    let err = reader.decode_matrix_message(0).expect_err("refused");
    let at = err.location().expect("a location");
    assert_eq!(at.section, Some(3), "{err}");
    assert_eq!(at.byte_offset, Some(s3 + 6), "{err}");
    assert_eq!(err.rule().map(|r| r.id()), Some("grib2.grid.point-count"));
}

/// A count rule a section's own parser cites is placed by the reader that
/// locates the parser's error: an `Nside` past 2^24 implies more points than
/// §3's count can state, so it is refused at §3 octet 7.
#[test]
fn a_rule_a_section_parser_cites_is_placed_at_its_octets() {
    let mut bytes = std::fs::read("tests/fixtures/healpix_n4_ring.grib2").expect("fixture");
    let s3 = section_3(&bytes);
    assert_eq!(&bytes[s3 + 31..s3 + 35], &4u32.to_be_bytes(), "Nside 4");
    bytes[s3 + 31..s3 + 35].copy_from_slice(&(1u32 << 30).to_be_bytes());
    let err = Grib2Reader::from_bytes(bytes).expect_err("refused");
    let at = err.location().expect("a location");
    assert_eq!(err.rule().map(|r| r.id()), Some("grib2.grid.point-count"));
    assert_eq!(at.section, Some(3), "{err}");
    assert_eq!(at.byte_offset, Some(s3 as u64 + 6), "{err}");
}

/// A section after §0 that is not §1 is refused at its octet 5, its
/// number.
#[test]
fn a_section_1_of_another_number_is_refused_at_its_number() {
    let mut bytes = std::fs::read("tests/fixtures/regular_latlon_surface.grib2").expect("fixture");
    assert_eq!(bytes[16 + 4], 1, "section 1 follows section 0");
    bytes[16 + 4] = 2;
    let err = Grib2Reader::from_bytes(bytes).expect_err("refused");
    let at = err.location().expect("a location");
    assert_eq!(err.rule().map(|r| r.id()), Some("grib2.section.order"));
    assert_eq!(at.section, Some(1), "{err}");
    assert_eq!(at.byte_offset, Some(20), "{err}");
}

/// A message read at an offset the caller gives, and not found by the scan,
/// is held to the edition itself, refused at §0 octet 8.
#[test]
fn an_edition_read_at_an_offset_is_refused_at_its_octet() {
    let mut bytes = vec![0; 3];
    bytes.extend(std::fs::read("tests/fixtures/regular_latlon_surface.grib2").expect("fixture"));
    bytes[3 + 7] = 3;
    let err = Grib2Reader::from_message_at(bytes.as_slice(), 3).expect_err("refused");
    let at = err.location().expect("a location");
    assert_eq!(err.rule().map(|r| r.id()), Some("grib2.message.edition"));
    assert_eq!(at.section, Some(0), "{err}");
    assert_eq!(at.byte_offset, Some(10), "{err}");
}

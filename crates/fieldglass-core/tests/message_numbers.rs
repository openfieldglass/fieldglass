//! Messages built from a count give the noun, and any verb, the count's
//! number (#2366). Each is compared whole, at 1 and, where the wording
//! changes, at more than 1.

use fieldglass_core::FieldglassError;
use fieldglass_core::array::ArrayError;
use fieldglass_core::bits::BitReader;
use fieldglass_core::bytes::PrefetchedObjects;
use fieldglass_core::detect::detection_from_bytes;
use fieldglass_core::matrix::expand_matrix;
use fieldglass_core::sht::evaluate_spherical_harmonic;

fn parse(text: &str) -> String {
    format!("parse error: {text}")
}

#[test]
fn array_refusals() {
    let wrong_rank = |expected, found| ArrayError::WrongRank { expected, found }.to_string();
    assert_eq!(wrong_rank(1, 2), "this array has 1 axis, but 2 were given");
    assert_eq!(wrong_rank(2, 1), "this array has 2 axes, but 1 was given");
    assert_eq!(
        ArrayError::RankMismatch {
            shape: 1,
            chunks: 2
        }
        .to_string(),
        "the shape has 1 axis and the chunk shape has 2"
    );
    assert_eq!(
        ArrayError::ChunkIndexOutOfRange {
            axis: 0,
            index: 3,
            extent: 1
        }
        .to_string(),
        "chunk index 3 is past the end of axis 0, which has 1 chunk"
    );
    assert_eq!(
        ArrayError::PointOutOfRange {
            axis: 0,
            index: 3,
            extent: 1
        }
        .to_string(),
        "index 3 is past the end of axis 0, which has 1 element"
    );
}

#[test]
fn a_short_read() {
    let short = |got, wanted| FieldglassError::ShortRead { at: 0, got, wanted }.to_string();
    assert_eq!(short(0, 1), "the source served 0 of 1 byte at 0");
    assert_eq!(short(1, 2), "the source served 1 of 2 bytes at 0");
}

#[test]
fn a_range_given_with_two_sizes() {
    let mut store = PrefetchedObjects::new();
    store.insert_range("s", 1, 0, b"0".to_vec()).unwrap();
    let error = store.insert_range("s", 5, 0, b"ab".to_vec()).unwrap_err();
    assert_eq!(
        error.to_string(),
        "invalid request: \"s\" was given as 1 byte long, and now as 5"
    );
}

#[test]
fn an_address_past_a_one_byte_source() {
    let source = vec![0u8];
    for error in [
        fieldglass_core::bytes::read_head(&source, 2, 1).unwrap_err(),
        fieldglass_core::bytes::read_up_to(&source, 2, 1).unwrap_err(),
    ] {
        assert_eq!(
            error.to_string(),
            parse("address 2 past end of file (1 byte)")
        );
    }
}

#[test]
fn one_bit_past_the_end() {
    let error = BitReader::new(&[]).read_bits(1).unwrap_err();
    assert_eq!(
        error.to_string(),
        parse("bit reader exhausted at offset 0 reading 1 bit")
    );
}

#[test]
fn matrix_of_values_counts() {
    let error = expand_matrix(&[], Vec::new(), Some(&[true]), 2, 1).unwrap_err();
    assert_eq!(
        error.to_string(),
        parse("matrix-of-values: primary bitmap has 1 bit for 2 grid points")
    );
    let error = expand_matrix(&[true], Vec::new(), None, 2, 1).unwrap_err();
    assert_eq!(
        error.to_string(),
        parse("matrix-of-values: 1 secondary bit for 2 present points of 1 cell each")
    );
    let error = expand_matrix(&[true], Vec::new(), None, 1, 1).unwrap_err();
    assert_eq!(
        error.to_string(),
        parse("matrix-of-values: 0 coded values but the secondary bitmaps set 1 cell")
    );
}

#[test]
fn one_coefficient() {
    let error = evaluate_spherical_harmonic(&[0.0], 0, 0.0, 0.0).unwrap_err();
    assert_eq!(
        error.to_string(),
        "invalid request: spectral synthesis: got 1 coefficient value, expected (T+1)(T+2) = 2 \
         for T=0"
    );
}

#[cfg(feature = "render")]
#[test]
fn a_color_table_row_of_one_field() {
    let error = fieldglass_core::color_table::parse_cpt("0\n").unwrap_err();
    assert_eq!(
        error.message(),
        "expected `z0 color z1 color`, found 1 field"
    );
}

/// One stray byte before a message.
#[test]
fn one_skipped_byte() {
    // One stray byte, then the least a GRIB edition 2 message can be to
    // detection: section 0, stating 20 bytes, and the end marker.
    let bytes = b"xGRIB\0\0\0\x02\0\0\0\0\0\0\0\x147777";
    let found = detection_from_bytes(bytes).into_findings();
    assert_eq!(
        found[0].message(),
        "the 1 byte before the GRIB edition 2 message at byte 1 is not bulletin framing as \
         WMO-No. 386 gives it, and was skipped to read the message"
    );
}

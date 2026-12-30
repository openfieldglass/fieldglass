//! Every `Grib1Reader` call that takes a message index refuses one past the
//! last message as `OutOfRange`, naming the index and the count, as
//! `bds_header` and the decode calls do, not as `Parse`, which says the file
//! is damaged (#2697).

use fieldglass_core::FieldglassError;
use fieldglass_grib1::Grib1Reader;

const ECMWF_LOCAL_1: &[u8] = include_bytes!("fixtures/reduced_gg_n32.grib1");

/// `got` is `OutOfRange` for `index` of the reader's one message.
fn past_the_end<T: std::fmt::Debug>(what: &str, got: Result<T, FieldglassError>, index: usize) {
    match got {
        Err(FieldglassError::OutOfRange { index: i, bound }) => {
            assert_eq!((i, bound), (index, 1), "{what}");
        }
        other => panic!("{what}: {other:?}"),
    }
}

#[test]
fn an_index_past_the_last_message_is_out_of_range() {
    let reader = Grib1Reader::from_bytes(ECMWF_LOCAL_1.to_vec()).expect("fixture parses");
    assert_eq!(reader.messages().len(), 1);
    for index in [1, 7, usize::MAX] {
        past_the_end("pds_extension", reader.pds_extension(index), index);
        past_the_end("number_included", reader.number_included(index), index);
        past_the_end("ensemble_member", reader.ensemble_member(index), index);
        past_the_end(
            "ensemble_member_octets",
            reader.ensemble_member_octets(index),
            index,
        );
        past_the_end("gds_octets", reader.gds_octets(index), index);
        // The sibling that already answered so.
        past_the_end("bds_header", reader.bds_header(index), index);
    }
    // And each answers for the message the file holds.
    assert!(reader.pds_extension(0).is_ok());
    assert!(reader.number_included(0).is_ok());
    assert!(reader.ensemble_member(0).is_ok());
    assert!(reader.ensemble_member_octets(0).is_ok());
    assert!(reader.gds_octets(0).is_ok());
}

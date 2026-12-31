//! `Grib2Reader::geometry_fingerprint` refuses an entry index past the last
//! as `OutOfRange`, naming the index and the count, as the decode calls do,
//! not as `Parse`, which says the file is damaged (#2697).

use fieldglass_core::FieldglassError;
use fieldglass_grib2::Grib2Reader;

const GAUSSIAN: &[u8] = include_bytes!("fixtures/band_cut_gaussian_n8.grib2");

#[test]
fn a_fingerprint_past_the_last_entry_is_out_of_range() {
    let reader = Grib2Reader::from_bytes(GAUSSIAN.to_vec()).expect("fixture parses");
    let count = reader.message_count();
    assert!(count > 0);
    for index in [count, count + 3, usize::MAX] {
        match reader.geometry_fingerprint(index) {
            Err(FieldglassError::OutOfRange { index: i, bound }) => {
                assert_eq!((i, bound), (index, count));
            }
            other => panic!("{index}: {other:?}"),
        }
    }
    assert!(reader.geometry_fingerprint(count - 1).is_ok());
}

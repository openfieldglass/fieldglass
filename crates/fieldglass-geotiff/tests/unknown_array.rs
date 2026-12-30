//! A region read of an array the GeoTIFF does not hold is the caller's
//! request, `InvalidRequest`, not `Parse`, which says the file is damaged
//! (#2697). Read through `ArraySource`, as a host reads it.

use fieldglass_core::FieldglassError;
use fieldglass_core::array::ArraySource;
use fieldglass_geotiff::{BAND_DATA, GeoTiffArrays};

const TIF: &[u8] = include_bytes!("fixtures/alpha_u8_gray.tif");

fn refused(err: &FieldglassError) {
    match err.kind() {
        FieldglassError::InvalidRequest { detail, .. } => {
            assert_eq!(detail, "this GeoTIFF holds no array \"nothing\"");
        }
        other => panic!("not InvalidRequest: {other:?}"),
    }
}

#[test]
fn a_region_of_an_array_the_file_does_not_hold_is_the_callers() {
    let arrays = GeoTiffArrays::open(TIF.to_vec()).expect("opens");
    let region = [0..1, 0..1, 0..1];
    assert!(arrays.read_region(BAND_DATA, &region).is_ok());
    refused(&arrays.read_region("nothing", &region).unwrap_err());
    refused(&arrays.read_region_physical("nothing", &region).unwrap_err());
}

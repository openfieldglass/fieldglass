//! A region read of an array the GeoTIFF does not hold is the caller's
//! request, `InvalidRequest`, not `Parse`, which says the file is damaged
//! (#2697). Read through `ArraySource`, as a host reads it.

use fieldglass_core::FieldglassError;
use fieldglass_core::array::ArraySource;
use fieldglass_geotiff::{BAND_DATA, GeoTiffArrays};

const TIF: &[u8] = include_bytes!("fixtures/alpha_u8_gray.tif");
/// Three one-row images, the second with no `ImageWidth`, so it is left out.
const NO_WIDTH: &[u8] = include_bytes!("fixtures/hand/second_ifd_no_width.tif");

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

/// An image the file holds and left out is refused as its listing says, not
/// as the caller's request.
#[test]
fn a_region_of_an_image_left_out_is_the_files() {
    let arrays = GeoTiffArrays::open(NO_WIDTH.to_vec()).expect("opens");
    let left_out = arrays.left_out();
    let [entry] = left_out.as_slice() else {
        panic!("{left_out:?}")
    };
    let region = [0..1, 0..1, 0..1];
    for err in [
        arrays.read_region(&entry.name, &region).unwrap_err(),
        arrays
            .read_region_physical(&entry.name, &region)
            .unwrap_err(),
    ] {
        assert!(
            !matches!(err.kind(), FieldglassError::InvalidRequest { .. }),
            "{err}"
        );
        assert_eq!(err.to_string(), entry.refusal().to_string());
    }
}

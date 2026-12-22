//! 16-bit floats through `Session` (#2064): a GeoTIFF `Float16` band and an
//! HDF5 `f2` dataset hold the same kind of value, so both are listed with
//! the same type, `float16`, and both mask the cells their file says hold
//! no data.

#![cfg(all(feature = "geotiff", feature = "netcdf", feature = "render"))]

use fieldglass::Selection;
use fieldglass::{DecodeOptions, Session};

const GEOTIFF: &[u8] =
    include_bytes!("../../fieldglass-geotiff/tests/fixtures/tiles_be_f16_deflate_pred3.tif");
const HDF5: &[u8] = include_bytes!("../../fieldglass-netcdf/tests/fixtures/hdf5_float16.h5");

/// The CHIRPS crop as `Float16`, no-data -9999: the 1068 sea cells hold
/// -10000, the nearest half, and are masked.
#[test]
fn a_geotiff_float16_band_is_float16_and_masks_its_sea() {
    let session = Session::open(GEOTIFF.to_vec()).expect("opens");
    let vars = session.variables();
    assert_eq!(vars.len(), 1, "{vars:?}");
    assert_eq!(vars[0].dtype, "float16");
    let field = session
        .decode_slice(
            vars[0].index,
            1,
            2,
            &Selection::new(),
            &DecodeOptions::default(),
        )
        .expect("decodes");
    assert_eq!((field.ni, field.nj), (64, 48));
    assert_eq!(field.stats.valid_count, 64 * 48 - 1068);
    assert!(field.stats.min.unwrap() >= 0.0, "{:?}", field.stats.min);
}

/// Every `f2` dataset is `float16`, as a GeoTIFF band is. `half_chunked_fill`
/// masks its `_FillValue`, -10000, which the 24 cells of its unwritten
/// chunks read as.
#[test]
fn an_hdf5_f2_dataset_is_float16_and_masks_its_fill_value() {
    let session = Session::open(HDF5.to_vec()).expect("opens");
    let vars = session.variables();
    assert_eq!(vars.len(), 4, "{vars:?}");
    for var in &vars {
        assert_eq!(var.dtype, "float16", "{}", var.name);
        assert!(var.unreadable.is_none(), "{}", var.name);
    }
    let chunked = vars
        .iter()
        .find(|v| v.name == "half_chunked_fill")
        .expect("listed");
    let field = session
        .decode_slice(
            chunked.index,
            0,
            1,
            &Selection::new(),
            &DecodeOptions::default(),
        )
        .expect("decodes");
    assert_eq!((field.ni, field.nj), (8, 6));
    assert_eq!(field.stats.valid_count, 48 - 24);
    // The written cells: 0 to 5 (row 1 ends at 15 / 3), and the hand values
    // of rows 4 and 5, -6e4 to 6e4, which halves hold exactly.
    assert_eq!(field.stats.min, Some(-60_000.0));
    assert_eq!(field.stats.max, Some(60_000.0));
}

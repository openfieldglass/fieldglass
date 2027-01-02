//! A `NaN` `_FillValue` or `missing_value` masks every `NaN` cell in the raw
//! read of a netCDF variable, as the physical read and netCDF4-python mask
//! it (#2788). Before, the raw read compared with `==`, which no `NaN`
//! passes, so `read_region` and `read_region_physical` disagreed.
//!
//! The fixtures are built by `tools/build_netcdf_nan_sentinel_fixtures.py`
//! with netCDF4-python 1.7.4; `tests/fixtures/NOTICE.md` records what
//! netCDF4-python reads of each. On `x` (4):
//!
//! - `fv`: `float` 1, NaN, 3, 4 with `_FillValue` NaN;
//! - `mv`: `double` 1, NaN, 3, 4 with `missing_value` NaN;
//! - `nn`: `float` 1, NaN, 3, -999 with `_FillValue` -999.
//!
//! The NetCDF-4 file also holds `part`, a `float` with `_FillValue` NaN on
//! the unlimited `t` (4), written for its first two records only.

use fieldglass_core::array::ArraySource;
use fieldglass_netcdf::{NetcdfArrays, NetcdfReader};

const CLASSIC: &[u8] = include_bytes!("fixtures/nan_sentinel_classic.nc");
const NETCDF4: &[u8] = include_bytes!("fixtures/nan_sentinel_netcdf4.nc");

/// The cells a read masks, by position.
fn masked(values: &[Option<f64>]) -> Vec<usize> {
    values
        .iter()
        .enumerate()
        .filter_map(|(i, v)| v.is_none().then_some(i))
        .collect()
}

/// `name`'s raw and physical reads of its first four cells.
fn reads(arrays: &NetcdfArrays, name: &str) -> (Vec<Option<f64>>, Vec<Option<f64>>) {
    let all = std::slice::from_ref(&(0..4));
    let raw = arrays.read_region(name, all).expect("reads");
    let physical = arrays.read_region_physical(name, all).expect("reads");
    (raw, physical)
}

/// The variable at `name`'s decode index.
fn index(reader: &NetcdfReader, name: &str) -> usize {
    reader
        .view()
        .expect("a view")
        .vars
        .iter()
        .find(|v| v.name() == name)
        .map(|v| v.decode_index)
        .unwrap_or_else(|| panic!("{name} is listed"))
}

/// The issue's four variable and format pairs, and a `NaN` cell under a
/// sentinel that is not `NaN`, which stays data. The reader's
/// `decode_variable_raw` and `decode_region_raw` mask as `read_region`
/// does.
#[test]
fn a_nan_sentinel_masks_nan_cells_in_the_raw_read_as_in_the_physical() {
    for (file, label) in [(CLASSIC, "classic"), (NETCDF4, "NetCDF-4")] {
        let reader = NetcdfReader::from_bytes(file.to_vec()).expect("the file opens");
        let decoded: Vec<_> = ["fv", "mv", "nn"]
            .into_iter()
            .map(|name| {
                let at = index(&reader, name);
                let whole = reader.decode_variable_raw(at).expect("decodes");
                let region = reader
                    .decode_region_raw(at, std::slice::from_ref(&(0..4)))
                    .expect("decodes");
                (name, whole, region)
            })
            .collect();
        let arrays = NetcdfArrays::open(reader).expect("a view");
        for (name, whole, region) in decoded {
            let (raw, physical) = reads(&arrays, name);
            let want = if name == "nn" { vec![3] } else { vec![1] };
            assert_eq!(masked(&raw), want, "{label} {name}: raw {raw:?}");
            assert_eq!(masked(&physical), want, "{label} {name}: physical");
            assert_eq!(masked(&whole), want, "{label} {name}: decode_variable_raw");
            assert_eq!(masked(&region), want, "{label} {name}: decode_region_raw");
            for (i, cell) in raw.iter().enumerate() {
                let kept = [1.0, f64::NAN, 3.0, 4.0][i];
                if let Some(value) = cell {
                    // The `NaN` under `nn`'s -999 comes back as itself.
                    assert!(
                        value.to_bits() == kept.to_bits() || (value.is_nan() && kept.is_nan()),
                        "{label} {name} [{i}]: {value}"
                    );
                }
            }
        }
    }
}

/// A read past a NetCDF-4 dataset's extent gives its fill, `NaN` here,
/// which is masked, in the raw read as in the physical one.
#[test]
fn a_nan_fill_past_the_dataset_extent_is_masked() {
    let reader = NetcdfReader::from_bytes(NETCDF4.to_vec()).expect("the file opens");
    let arrays = NetcdfArrays::open(reader).expect("a view");
    let (raw, physical) = reads(&arrays, "part");
    assert_eq!(raw, [Some(1.0), Some(2.0), None, None]);
    assert_eq!(physical, raw);
}

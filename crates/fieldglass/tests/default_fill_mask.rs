//! netCDF's default fill is missing in a variable with no `_FillValue`
//! (#2496), on the classic and the NetCDF-4 backings alike.
//!
//! The fixtures were written by `tools/build_netcdf_default_fill_fixture.py`
//! with netCDF4-python 1.7.4 (netCDF-C 4.9.3) and h5py 3.16.0. Every expected
//! value here is what `ncdump` (netCDF-C 4.9.2) prints, `_` being a masked
//! cell, recorded in the fixtures' NOTICE.md:
//!
//! - a variable with no `_FillValue` has its type's default fill masked
//!   (`NC_FILL_FLOAT`, -32767 for a `short` and the rest);
//! - a byte or ubyte keeps -127 and 255, which the netCDF attribute
//!   conventions count as valid when no `_FillValue` is set;
//! - a `_FillValue` replaces the default, which is then data;
//! - a `missing_value` does not, so both mask;
//! - a 64-bit integer is compared as an integer, so the default fill's
//!   neighbors, which widen to the same `f64`, stay data, in the raw read
//!   and the physical one;
//! - a `_FillValue` that is no value of the variable's type is not used,
//!   and the default fill is masked in its place;
//! - the mask is in packed units, before `scale_factor` and `add_offset`;
//! - a NetCDF-4 variable made with `NC_NOFILL` masks its default fill too,
//!   and so does an h5py dataset, whatever value its HDF5 fill holds.
//!
//! One known divergence: netCDF4-python 1.7.4 also masks -127 and 255 in a
//! byte or ubyte variable with fill on (`b`, `ub`, and the classic file's,
//! all `[--, 1, 2, 3]`), and keeps them only under `NC_NOFILL` (`nfb`,
//! `hb`). `ncdump` keeps them in every case, as do the conventions, which
//! Fieldglass follows, and netCDF4-python 1.7.6, which fixed this
//! (Unidata/netcdf4-python#1545).

use std::ops::Range;

use fieldglass::netcdf::{NetcdfArrays, NetcdfReader};
use fieldglass_core::array::ArraySource;

const CLASSIC: &[u8] =
    include_bytes!("../../fieldglass-netcdf/tests/fixtures/netcdf_default_fill_cdf5.nc");
const NETCDF4: &[u8] =
    include_bytes!("../../fieldglass-netcdf/tests/fixtures/netcdf4_default_fill.nc");
const H5PY: &[u8] = include_bytes!("../../fieldglass-netcdf/tests/fixtures/h5py_default_fill.h5");

/// netCDF's default `float` fill, as the reader widens it.
const FLOAT_FILL: f64 = 9.969_21e36_f32 as f64;
/// `i64::MIN`, and its two neighbors above, as `f64`.
const I64_MIN: f64 = -9_223_372_036_854_775_808.0;
/// `u64::MAX` and its two neighbors below, as `f64`: 2^64.
const U64_TOP: f64 = 18_446_744_073_709_551_616.0;

fn arrays(file: &[u8]) -> NetcdfArrays {
    NetcdfArrays::open(NetcdfReader::from_bytes(file.to_vec()).expect("opens")).expect("lists")
}

/// Every cell of a variable on `x`.
const WHOLE: Range<u64> = 0..4;

fn raw(source: &NetcdfArrays, array: &str) -> Vec<Option<f64>> {
    source
        .read_region(array, std::slice::from_ref(&WHOLE))
        .unwrap_or_else(|e| panic!("{array} reads: {e}"))
}

fn physical(source: &NetcdfArrays, array: &str) -> Vec<Option<f64>> {
    source
        .read_region_physical(array, std::slice::from_ref(&WHOLE))
        .unwrap_or_else(|e| panic!("{array} reads: {e}"))
}

/// `[None, 1, 2, 3]`: the first cell the default fill, masked.
fn first_masked() -> Vec<Option<f64>> {
    vec![None, Some(1.0), Some(2.0), Some(3.0)]
}

/// What both backings hold in the variables they share.
fn check_common(name: &str, file: &[u8]) {
    let source = arrays(file);
    let want: &[(&str, Vec<Option<f64>>)] = &[
        ("f", vec![None, None, Some(2.0), Some(3.0)]),
        ("d", vec![None, None, Some(2.0), Some(3.0)]),
        // -32768 is one past the short fill, and is data.
        ("s", vec![None, Some(2.0), Some(-32768.0), Some(3.0)]),
        ("i", first_masked()),
        ("us", first_masked()),
        ("ui", first_masked()),
        ("i64", first_masked()),
        ("u64", first_masked()),
        // 64-bit sentinels compare as integers: the default fill alone is
        // masked, not its neighbors, which widen to the same `f64`.
        ("i64n", vec![Some(I64_MIN), Some(I64_MIN), None, Some(5.0)]),
        ("u64n", vec![Some(U64_TOP), None, Some(U64_TOP), Some(5.0)]),
        // A `_FillValue` of the minimum plus 1 masks that value alone.
        ("i64f", vec![Some(I64_MIN), None, Some(I64_MIN), Some(5.0)]),
        // Every entry of a `missing_value`, the minimum plus 1 and 5, and
        // the default fill.
        ("i64m", vec![Some(I64_MIN), None, None, None]),
        // A `_FillValue` of the maximum masks that value alone.
        ("u64f", vec![None, Some(U64_TOP), Some(U64_TOP), Some(5.0)]),
        // A one-byte type has no default fill.
        ("b", vec![Some(-127.0), Some(1.0), Some(2.0), Some(3.0)]),
        ("ub", vec![Some(255.0), Some(1.0), Some(2.0), Some(3.0)]),
        // The `_FillValue`, -999, replaces the default, which is data here.
        ("fa", vec![None, Some(FLOAT_FILL), Some(1.0), Some(2.0)]),
        // A `missing_value` does not: -5 and the default both mask.
        ("mv", vec![None, None, Some(1.0), Some(2.0)]),
        // Packed: masked in stored units.
        ("sp", vec![None, Some(2.0), Some(4.0), Some(6.0)]),
    ];
    for (array, values) in want {
        assert_eq!(&raw(&source, array), values, "{name}: {array}");
    }
    // The physical read of a 64-bit integer variable masks what the raw one
    // does and nothing more: its sentinels are not compared again in `f64`,
    // where their neighbors are the same number.
    for array in ["i64n", "u64n", "i64f", "i64m", "u64f"] {
        let (_, values) = want.iter().find(|(n, _)| *n == array).expect("listed");
        assert_eq!(
            &physical(&source, array),
            values,
            "{name}: {array} physical"
        );
    }
    // The packed short's -32767 is masked before it is unpacked, rather than
    // read as 10 - 16383.5.
    assert_eq!(
        physical(&source, "sp"),
        [None, Some(11.0), Some(12.0), Some(13.0)],
        "{name}: sp"
    );
    assert_eq!(
        physical(&source, "fa"),
        [None, Some(FLOAT_FILL), Some(1.0), Some(2.0)],
        "{name}: fa"
    );
}

#[test]
fn a_classic_variable_masks_its_default_fill() {
    check_common("classic", CLASSIC);
    let source = arrays(CLASSIC);
    // `rv` was written for 2 of the 4 records; netCDF-C fills the other two.
    assert_eq!(raw(&source, "rw"), [1.0, 2.0, 3.0, 4.0].map(Some));
    assert_eq!(raw(&source, "rv"), [Some(5.0), Some(6.0), None, None]);
}

#[test]
fn a_netcdf4_variable_masks_its_default_fill() {
    check_common("netcdf4", NETCDF4);
    let source = arrays(NETCDF4);
    // The unwritten chunk reads as the Fill Value message, the default.
    assert_eq!(raw(&source, "uw"), [Some(1.0), Some(2.0), None, None]);
    // `NC_NOFILL` does not stop the mask, as in `ncdump` and netCDF4-python,
    // and a byte keeps -127 either way.
    assert_eq!(raw(&source, "nf"), first_masked());
    assert_eq!(raw(&source, "nfs"), first_masked());
    assert_eq!(
        raw(&source, "nfb"),
        [Some(-127.0), Some(1.0), Some(2.0), Some(3.0)]
    );
    // `g/a`, in a group, was written for 2 of `t`'s 4 records; the other two
    // are the default fill, masked, raw and physical alike.
    let past = [Some(5.0), Some(6.0), None, None];
    assert_eq!(raw(&source, "g/a"), past);
    assert_eq!(physical(&source, "g/a"), past);
    // A region read masks as the whole one does.
    assert_eq!(
        source
            .read_region("f", std::slice::from_ref(&(1..3)))
            .expect("reads"),
        [None, Some(2.0)]
    );
}

#[test]
fn an_h5py_dataset_masks_the_default_fill_and_not_its_own() {
    let source = arrays(H5PY);
    assert_eq!(raw(&source, "hf"), first_masked());
    assert_eq!(
        raw(&source, "hb"),
        [Some(-127.0), Some(1.0), Some(2.0), Some(3.0)]
    );
    // `hfill`'s HDF5 fill is 7, and no `_FillValue` names it: 7 is data, and
    // the default float fill is still masked.
    assert_eq!(
        raw(&source, "hfill"),
        [None, Some(7.0), Some(2.0), Some(3.0)]
    );
    // A `_FillValue` the dataset's type cannot hold is not used, and the
    // default fill is masked in its place, as netCDF4-python and `ncdump`
    // read it: 0.5 on an int64 and an int16, -1 on a uint64.
    let want: &[(&str, [Option<f64>; 4])] = &[
        ("fhalf", [Some(0.0), Some(1.0), None, Some(5.0)]),
        ("fneg", [Some(U64_TOP), None, Some(3.0), Some(5.0)]),
        ("shalf", [Some(0.0), None, Some(2.0), Some(3.0)]),
        // An int32 -7 is an int64, and replaces the default, which is data,
        // as netCDF4-python reads it (`ncdump` masks the default instead).
        ("fi32", [None, Some(I64_MIN), Some(2.0), Some(5.0)]),
        // A float64 `_FillValue` on a float32: 1e-46 narrows to 0 and 1.1 to
        // another number, so neither is used and the default fill is masked;
        // 1.5 is a float32, so it is used and the default is data.
        ("ftiny", [None, Some(0.0), Some(1.0), Some(2.0)]),
        (
            "fpoint",
            [None, Some(f64::from(1.1_f32)), Some(2.0), Some(3.0)],
        ),
        ("fexact", [Some(FLOAT_FILL), None, Some(2.0), Some(3.0)]),
    ];
    for (array, values) in want {
        assert_eq!(&raw(&source, array), values, "{array}");
        assert_eq!(&physical(&source, array), values, "{array} physical");
    }
}

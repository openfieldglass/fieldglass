//! A variable left out for its type still lengthens the unlimited dimension
//! it is on, as netCDF-C (`nc4_find_dim_len`) counts it (#2491).
//!
//! `netcdf4_unlimited_left_out_variable.nc` was written by netCDF4-python
//! 1.7.4 (netCDF-C 4.9.3), with h5py 3.16.0 adding the datasets netCDF4-python
//! cannot make. On each unlimited dimension a `float` field over `x` is shorter
//! than a variable Fieldglass leaves out for its type: on `t`, `field` has 4
//! records, a string `names` 6 and a compound `cv` 7; on `u` an enum of 5; on
//! `w` a vlen of 6; on `o` an opaque of 3; on `n` a compound in the nested
//! group `g` of 4; on `q` the string coordinate `stn(stn, q)` of 5; on `p` a
//! vlen of the committed compound `pair`, of 8; and on `m` a compound with a
//! member of the committed vlen `ragged`, of 3. On `k`, `be` and `ro` a vlen
//! of 6 has a base that differs from a committed type as stored: on `k` a
//! packed compound that netCDF4-python committed aligned, on `be` `pair` in
//! big-endian order, and on `ro` `pair` with its members stored `b`, `a`.
//! netCDF-C compares types by their native forms, so the first two are the
//! committed types and the third is not. On `h` a vlen of 6 is of `pair`
//! with a 2-byte float, which is half precision natively, so it is not
//! `pair`. netCDF-C reads `t` as 7, `u` 5, `w` 6, `o` 3, `n` 4, `q` 5, `p` 8,
//! `m` 3, `k` 6, `be` 6, `ro` 2 and `h` 2. On `r` it skips a
//! reference, an array and a bit field of 9 each, as datasets of no type it
//! has, so `r` is its field's 2. On `s` it skips five datasets of 6 whose
//! types have a part of a user-defined type the file commits nothing equal
//! to: a vlen of a compound, a compound with a compound, an enum or a vlen
//! member, and a vlen of an enum. netCDF-C resolves such a part only through
//! a type it has already read, so `s` is 2. Before, Fieldglass gave every
//! one of those dimensions its field's length, and the records past it could
//! not be read.
//!
//! `netcdf4_unlimited_left_out_unread_list.nc` holds five compounds on `t`,
//! beside `field` of 2. Four of 9 records have a `DIMENSION_LIST` that cannot
//! be read: an `int` in its place, a list naming the dataset itself, three
//! axes on a dataset of one, and one axis naming the fixed `x` of 2. The
//! fifth, `wide(t, x)` of 8 by 3, has a list naming `t` and `x`, but `x` is 2
//! long. None is counted, as a listed variable with such a list is kept on
//! anonymous axes, so `t` is 2. netCDF-C 4.9.3 crashes on the `int` and on
//! the three axes (a segmentation fault, and "double free or corruption").
//! It reads the dataset naming itself and the one naming `x` as 9 records of
//! `t`, from the `_Netcdf4Coordinates` it writes beside the list, and `wide`,
//! which has none, as 8 records of `t` from its list. netCDF-C checks no
//! axis against its dimension's length: Fieldglass names a variable's
//! dimensions from the list, the dimension scales the format defines, and
//! counts a variable only on axes that match them, for a listed variable as
//! for one left out. The evidence is in the fixtures' NOTICE.md.

#![cfg(feature = "netcdf")]

use std::ops::Range;

use fieldglass::Session;
use fieldglass::netcdf::{NetcdfArrays, NetcdfReader};
use fieldglass_core::array::ArraySource;

const FILE: &[u8] =
    include_bytes!("../../fieldglass-netcdf/tests/fixtures/netcdf4_unlimited_left_out_variable.nc");

const UNREAD: &[u8] = include_bytes!(
    "../../fieldglass-netcdf/tests/fixtures/netcdf4_unlimited_left_out_unread_list.nc"
);

fn arrays_of(file: &[u8]) -> NetcdfArrays {
    NetcdfArrays::open(NetcdfReader::from_bytes(file.to_vec()).expect("opens")).expect("lists")
}

fn shape_of(source: &NetcdfArrays, array: &str) -> Vec<u64> {
    let group = source.group();
    let a = group
        .arrays
        .iter()
        .find(|a| a.name == array)
        .unwrap_or_else(|| panic!("{array} listed"));
    a.dimensions
        .iter()
        .map(|n| {
            group
                .dimensions
                .iter()
                .find(|d| &d.name == n)
                .unwrap_or_else(|| panic!("{n} listed"))
                .length
        })
        .collect()
}

/// The whole of `array` through the array seam, on the shape the group gives it.
fn whole(source: &NetcdfArrays, array: &str) -> Vec<Option<f64>> {
    let region: Vec<Range<u64>> = shape_of(source, array).iter().map(|&n| 0..n).collect();
    source
        .read_region(array, &region)
        .unwrap_or_else(|e| panic!("{array} reads: {e}"))
}

fn dimensions(session: &Session) -> Vec<(String, u64)> {
    let mut dimensions: Vec<(String, u64)> = session
        .dimensions()
        .into_iter()
        .map(|d| (d.name, d.length))
        .collect();
    dimensions.sort();
    dimensions
}

fn left_out(session: &Session) -> Vec<String> {
    let mut names: Vec<String> = session.left_out().iter().map(|l| l.name.clone()).collect();
    names.sort();
    names
}

#[test]
fn a_variable_left_out_for_its_type_lengthens_its_unlimited_dimension() {
    let session = Session::open(FILE.to_vec()).expect("the file opens");
    // netCDF-C 4.9.3's lengths, every one.
    let want: Vec<(String, u64)> = [
        ("be", 6),
        ("h", 2),
        ("k", 6),
        ("m", 3),
        ("n", 4),
        ("o", 3),
        ("p", 8),
        ("q", 5),
        ("r", 2),
        ("ro", 2),
        ("s", 2),
        ("stn", 2),
        ("t", 7),
        ("u", 5),
        ("w", 6),
        ("x", 2),
    ]
    .into_iter()
    .map(|(name, length)| (name.to_string(), length))
    .collect();
    assert_eq!(dimensions(&session), want);
    // The variables that lengthen them are still left out, for their type.
    assert_eq!(
        left_out(&session),
        [
            "arr", "bits", "ce", "cr", "cv", "cvl", "e", "g/cn", "names", "nest", "op", "ref",
            "stn", "vbe", "vc", "ve", "vh", "vk", "vl", "vp", "vro"
        ]
    );
}

#[test]
fn a_field_reads_past_its_records_to_the_left_out_variables_length() {
    let source = arrays_of(FILE);
    for (name, records) in [
        ("field", 7),
        ("on_u", 5),
        ("on_w", 6),
        ("on_o", 3),
        ("on_r", 2),
        ("on_n", 4),
        ("on_q", 5),
        ("on_s", 2),
        ("on_p", 8),
        ("on_m", 3),
        ("on_k", 6),
        ("on_be", 6),
        ("on_ro", 2),
        ("on_h", 2),
    ] {
        assert_eq!(shape_of(&source, name), [records, 2], "{name}");
    }
    // `field` holds 4 records, and its records 5 to 7 are its `_FillValue`,
    // -999, masked.
    let mut want: Vec<Option<f64>> = (0..8).map(|v| Some(f64::from(v))).collect();
    want.extend([None; 6]);
    assert_eq!(whole(&source, "field"), want);
    // So does a region wholly past them.
    assert_eq!(
        source.read_region("field", &[5..7, 0..2]).expect("reads"),
        [None; 4]
    );
    // Past the listed length is refused, as before.
    assert!(source.read_region("field", &[0..8, 0..2]).is_err());
}

#[test]
fn the_axis_has_every_record() {
    let session = Session::open(FILE.to_vec()).expect("the file opens");
    let field = session
        .variables()
        .into_iter()
        .find(|v| v.name == "field")
        .expect("field listed");
    let axis = session.axis_values(field.index, 0).expect("the axis");
    assert_eq!(axis.dimension, "t");
    assert_eq!(axis.length, 7);
    // `t` has no coordinate variable.
    assert_eq!(axis.coordinates, None);
}

#[test]
fn a_left_out_variable_whose_list_does_not_read_is_not_counted() {
    let session = Session::open(UNREAD.to_vec()).expect("the file opens");
    assert_eq!(
        dimensions(&session),
        [("t".to_string(), 2), ("x".to_string(), 2)]
    );
    assert_eq!(
        left_out(&session),
        ["itself", "not_a_list", "on_fixed", "too_many", "wide"]
    );
    let source = arrays_of(UNREAD);
    assert_eq!(shape_of(&source, "field"), [2, 2]);
    assert_eq!(
        whole(&source, "field"),
        (0..4).map(|v| Some(f64::from(v))).collect::<Vec<_>>()
    );
}

const NOFILL: &[u8] =
    include_bytes!("../../fieldglass-netcdf/tests/fixtures/netcdf4_unlimited_left_out_nofill.nc");

/// `netcdf4_unlimited_left_out_nofill.nc`: a coordinate `t(t)` of 4 records,
/// `nofill(t, x)` of 4 written with `fill_value=False`, and a compound
/// `cv(t)` of 7 that lengthens `t` to 7. The records of `t` and `nofill` past
/// their 4 are no data whatever the fill mode, and netCDF4-python masks them:
/// neither the axis nor the variable shows the default fill 9.97e36 there.
#[test]
fn records_past_a_variables_extent_are_masked_whatever_its_fill_mode() {
    let session = Session::open(NOFILL.to_vec()).expect("the file opens");
    assert_eq!(
        dimensions(&session),
        [("t".to_string(), 7), ("x".to_string(), 2)]
    );
    let nofill = session
        .variables()
        .into_iter()
        .find(|v| v.name == "nofill")
        .expect("nofill listed");
    let axis = session.axis_values(nofill.index, 0).expect("the axis");
    assert_eq!(axis.dimension, "t");
    assert_eq!(axis.length, 7);
    // `t` has a hole past its 4 records, so the axis is its index, as
    // `AxisValues::coordinates` promises, and no fill value is shown.
    assert_eq!(axis.coordinates, None);
    let source = arrays_of(NOFILL);
    assert_eq!(
        source.read_region("nofill", &[0..7, 0..2]).expect("reads"),
        (10..18)
            .map(|v| Some(f64::from(v)))
            .chain([None; 6])
            .collect::<Vec<_>>()
    );
    assert_eq!(
        source
            .read_region("t", std::slice::from_ref(&(0..7)))
            .expect("reads"),
        [Some(0.0), Some(1.0), Some(2.0), Some(3.0), None, None, None]
    );
}

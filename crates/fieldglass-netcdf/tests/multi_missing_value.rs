//! The raw read of a netCDF variable masks every entry of a multi-valued
//! `missing_value`, as the physical read does (#2782). Before, it masked
//! the first entry only, and the CF rule of the physical read the rest, so
//! `read_region` and `read_region_physical` disagreed.
//!
//! The fixtures are built by `tools/build_netcdf_multi_missing_value_fixtures.py`
//! with netCDF4-python 1.7.4; `tests/fixtures/NOTICE.md` records what
//! netCDF4-python reads of each. On `x` (8), none with a `_FillValue`, so
//! the type's default fill is masked too:
//!
//! - `t`, `n`, `s`: `short`s -50, 0, 1, 2, 3, 5000, -32767, 7, with a
//!   `missing_value` of the `NC_CHAR` `"1 2 3"`, the `short`s 1, 2, 3, and
//!   (NetCDF-4 only) the `NC_STRING` `"1 2"`;
//! - `u`: `short` -50, 0, -2, -1, 3, 5000, -32767, 7 with `_Unsigned =
//!   "true"` and the `int`s 65534 and 65535, the unsigned values of -2 and
//!   -1;
//! - `f`: `float` -50, 0, 1e20, 2.5, 3, 5000, 9.96921e36, 7 with the
//!   `double`s 1e20 and 2.5, the first read as the nearest `float`.

use fieldglass_core::array::ArraySource;
use fieldglass_netcdf::{NetcdfArrays, NetcdfReader};

const CLASSIC: &[u8] = include_bytes!("fixtures/multi_missing_value_classic.nc");
const NETCDF4: &[u8] = include_bytes!("fixtures/multi_missing_value_netcdf4.nc");

/// The cells a read masks, by position.
fn masked(values: &[Option<f64>]) -> Vec<usize> {
    values
        .iter()
        .enumerate()
        .filter_map(|(i, v)| v.is_none().then_some(i))
        .collect()
}

/// `name`'s raw and physical reads, through `read_region`,
/// `read_region_physical`, and the reader's `decode_variable_raw` and
/// `decode_region_raw`, the last two checked to agree with the first.
fn reads(file: &[u8], name: &str) -> (Vec<Option<f64>>, Vec<Option<f64>>) {
    let reader = NetcdfReader::from_bytes(file.to_vec()).expect("the file opens");
    let index = reader
        .view()
        .expect("a view")
        .vars
        .iter()
        .find(|v| v.name() == name)
        .map(|v| v.decode_index)
        .unwrap_or_else(|| panic!("{name} is listed"));
    let all = std::slice::from_ref(&(0..8));
    let whole = reader.decode_variable_raw(index).expect("decodes");
    let region = reader.decode_region_raw(index, all).expect("decodes");
    let arrays = NetcdfArrays::open(reader).expect("a view");
    let raw = arrays.read_region(name, all).expect("reads");
    let physical = arrays.read_region_physical(name, all).expect("reads");
    assert_eq!(masked(&whole), masked(&raw), "{name}: decode_variable_raw");
    assert_eq!(masked(&region), masked(&raw), "{name}: decode_region_raw");
    (raw, physical)
}

/// A file, its label, a variable and the cells both reads give.
type Case = (&'static [u8], &'static str, &'static str, Vec<Option<f64>>);

#[test]
fn every_missing_value_entry_is_masked_in_the_raw_read_as_in_the_physical() {
    let shorts = |mask: &[usize]| -> Vec<Option<f64>> {
        [-50.0, 0.0, 1.0, 2.0, 3.0, 5000.0, -32767.0, 7.0]
            .into_iter()
            .enumerate()
            .map(|(i, v)| (!mask.contains(&i)).then_some(v))
            .collect()
    };
    let cases: [Case; 7] = [
        (CLASSIC, "classic", "t", shorts(&[2, 3, 4, 6])),
        (CLASSIC, "classic", "n", shorts(&[2, 3, 4, 6])),
        (NETCDF4, "NetCDF-4", "t", shorts(&[2, 3, 4, 6])),
        (NETCDF4, "NetCDF-4", "n", shorts(&[2, 3, 4, 6])),
        (NETCDF4, "NetCDF-4", "s", shorts(&[2, 3, 6])),
        (
            CLASSIC,
            "classic",
            "f",
            vec![
                Some(-50.0),
                Some(0.0),
                None,
                None,
                Some(3.0),
                Some(5000.0),
                None,
                Some(7.0),
            ],
        ),
        (
            NETCDF4,
            "NetCDF-4",
            "f",
            vec![
                Some(-50.0),
                Some(0.0),
                None,
                None,
                Some(3.0),
                Some(5000.0),
                None,
                Some(7.0),
            ],
        ),
    ];
    for (file, label, name, expected) in cases {
        let (raw, physical) = reads(file, name);
        assert_eq!(raw, expected, "{label} {name}: raw");
        assert_eq!(physical, expected, "{label} {name}: physical");
    }
}

/// On an `_Unsigned` short, each entry stated as an unsigned value is the
/// stored value it stands for, in the raw read as in the physical one,
/// which gives the survivors as unsigned.
#[test]
fn every_unsigned_missing_value_entry_masks_its_stored_value() {
    for (file, label) in [(CLASSIC, "classic"), (NETCDF4, "NetCDF-4")] {
        let (raw, physical) = reads(file, "u");
        let survivors = [
            (0, -50.0, 65486.0),
            (1, 0.0, 0.0),
            (4, 3.0, 3.0),
            (5, 5000.0, 5000.0),
            (7, 7.0, 7.0),
        ];
        let (want_raw, want_physical): (Vec<_>, Vec<_>) = (0..8)
            .map(|i| {
                survivors
                    .iter()
                    .find(|(at, ..)| *at == i)
                    .map_or((None, None), |&(_, r, p)| (Some(r), Some(p)))
            })
            .unzip();
        assert_eq!(raw, want_raw, "{label}: raw");
        assert_eq!(physical, want_physical, "{label}: physical");
    }
}

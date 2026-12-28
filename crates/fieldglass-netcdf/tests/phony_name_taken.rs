//! An anonymous axis never takes the name of a dimension scale called
//! `phony_dim_N` (#2640). Before, a scale named `phony_dim_0` and an
//! unattached dataset in the same file gave the group two dimensions of
//! that name, and the dataset was read on the scale's length.
//!
//! The fixtures and their netCDF-C oracles are built by
//! `tools/build_netcdf4_phony_name_taken_fixtures.py`; `NOTICE.md` records
//! where this reader and netCDF-C 4.9.3 differ.

use fieldglass_core::array::ArraySource;
use fieldglass_netcdf::{NetcdfArrays, NetcdfReader};
use serde_json::Value;

const FLAT: &[u8] = include_bytes!("fixtures/netcdf4_phony_name_taken.nc");
const FLAT_ORACLE: &str = include_str!("fixtures/netcdf4_phony_name_taken.nc.oracle.json");
const IN_CHILD: &[u8] = include_bytes!("fixtures/netcdf4_phony_name_taken_in_child.nc");
const IN_CHILD_ORACLE: &str =
    include_str!("fixtures/netcdf4_phony_name_taken_in_child.nc.oracle.json");
const BY_CHILD: &[u8] = include_bytes!("fixtures/netcdf4_phony_name_taken_by_child.nc");
const AHEAD: &[u8] = include_bytes!("fixtures/netcdf4_phony_name_taken_ahead.nc");
const SAME_LENGTH: &[u8] = include_bytes!("fixtures/netcdf4_phony_name_taken_same_length.nc");

type Listing = (Vec<(String, u64)>, Vec<(String, Vec<String>)>);

/// The group's dimensions in order, and each array's axes, as the seam
/// every host reads gives them.
fn listing(bytes: &[u8]) -> Listing {
    let reader = NetcdfReader::from_bytes(bytes.to_vec()).expect("recognized NetCDF-4");
    let arrays = NetcdfArrays::open(reader).expect("the view resolves");
    let group = arrays.group();
    let dimensions = group
        .dimensions
        .iter()
        .map(|d| (d.name.clone(), d.length))
        .collect();
    let axes = group
        .arrays
        .iter()
        .map(|a| (a.name.clone(), a.dimensions.clone()))
        .collect();
    (dimensions, axes)
}

fn owned<const N: usize>(items: [(&str, u64); N]) -> Vec<(String, u64)> {
    items.iter().map(|&(n, l)| (n.to_string(), l)).collect()
}

fn axes_of<'a>(listing: &'a Listing, array: &str) -> &'a [String] {
    &listing
        .1
        .iter()
        .find(|(name, _)| name == array)
        .unwrap_or_else(|| panic!("{array} is listed"))
        .1
}

/// One group of a netCDF-C oracle, by path: its dimensions in order and
/// each variable's axes.
fn oracle_group(oracle: &str, path: &str) -> Listing {
    let oracle: Value = serde_json::from_str(oracle).expect("oracle parses");
    let group = oracle["groups"]
        .as_array()
        .expect("netCDF-C opened the file")
        .iter()
        .find(|g| g["path"] == path)
        .unwrap_or_else(|| panic!("the oracle lists {path}"));
    let dimensions = group["dimensions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| {
            (
                d["name"].as_str().unwrap().to_string(),
                d["length"].as_u64().unwrap(),
            )
        })
        .collect();
    let axes = group["variables"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| {
            let names = v["dimensions"].as_array().unwrap();
            (
                v["name"].as_str().unwrap().to_string(),
                names
                    .iter()
                    .map(|d| d.as_str().unwrap().to_string())
                    .collect(),
            )
        })
        .collect();
    (dimensions, axes)
}

/// The issue's case, one group: netCDF-C numbers past the scale's name, and
/// so does the reader, so every dimension and every variable's axes are
/// netCDF-C's.
#[test]
fn an_anonymous_axis_is_numbered_past_a_scale_of_its_name() {
    let got = listing(FLAT);
    assert_eq!(
        got.0,
        owned([("phony_dim_0", 7), ("phony_dim_1", 5), ("phony_dim_2", 4)])
    );
    let mut want = oracle_group(FLAT_ORACLE, "/");
    want.1.sort();
    let mut axes = got.1.clone();
    axes.sort();
    assert_eq!(axes, want.1);
    assert_eq!(got.0, want.0);
}

/// A scale in the root group named `phony_dim_0` is in scope in a child
/// group, and netCDF-C numbers the child's anonymous axes past it. The
/// reader lists every dimension in the root, so the names are netCDF-C's
/// and only their group differs (`NOTICE.md`).
#[test]
fn a_child_group_s_anonymous_axis_is_numbered_past_the_root_s_scale() {
    let got = listing(IN_CHILD);
    assert_eq!(
        got.0,
        owned([("phony_dim_0", 7), ("phony_dim_1", 5), ("phony_dim_2", 4)])
    );
    let child = oracle_group(IN_CHILD_ORACLE, "/g");
    let (_, want_b) = child.1.iter().find(|(n, _)| n == "b").unwrap();
    assert_eq!(axes_of(&got, "g/b"), want_b.as_slice());
    assert_eq!(&got.0[1..], child.0.as_slice());
}

/// A scale named `phony_dim_0` in a child group is `g/phony_dim_0` here,
/// a name no anonymous axis is given, so the root's anonymous axes start
/// at `phony_dim_0` as on master. netCDF-C numbers them from its count of
/// dimensions, `phony_dim_1` and `phony_dim_2`, a rule this reader does
/// not follow in any file that has a scale (`NOTICE.md`).
#[test]
fn a_child_group_s_scale_takes_no_name_from_the_root() {
    let got = listing(BY_CHILD);
    assert_eq!(
        got.0,
        owned([("g/phony_dim_0", 7), ("phony_dim_0", 5), ("phony_dim_1", 4)])
    );
    assert_eq!(axes_of(&got, "b"), ["phony_dim_0", "phony_dim_1"]);
    assert_eq!(axes_of(&got, "g/a"), ["g/phony_dim_0"]);
}

/// A scale named past the first number free: the reader passes over its
/// number and goes on, so `b` is on `phony_dim_0` and `phony_dim_2`.
/// netCDF-C 4.9.3 names `b`'s first axis `phony_dim_1` as well, so its
/// root group lists two dimensions of that name, and netCDF4-python cannot
/// open the file. This reader never lists two dimensions of one name.
#[test]
fn a_scale_named_ahead_of_the_numbering_is_passed_over() {
    let got = listing(AHEAD);
    assert_eq!(
        got.0,
        owned([("phony_dim_1", 7), ("phony_dim_0", 5), ("phony_dim_2", 4)])
    );
    assert_eq!(axes_of(&got, "b"), ["phony_dim_0", "phony_dim_2"]);
    assert_eq!(axes_of(&got, "a"), ["phony_dim_1"]);
}

/// A scale named `phony_dim_0` of the same length as an unnamed axis.
/// Master listed `phony_dim_0` twice, both of 5, so nothing was misread,
/// and `c` was on (`phony_dim_0`, `phony_dim_1`, `phony_dim_2`). Its axes
/// now have new names, so a saved view that held one may need its axis
/// chosen again. netCDF-C puts `c`'s first axis on the scale's own
/// dimension, by length, and so keeps master's names; this reader does not
/// reuse a scale for an unnamed axis (`NOTICE.md`).
#[test]
fn an_unnamed_axis_of_the_scale_s_length_gets_a_name_of_its_own() {
    let got = listing(SAME_LENGTH);
    assert_eq!(
        got.0,
        owned([
            ("phony_dim_0", 5),
            ("phony_dim_1", 5),
            ("phony_dim_2", 4),
            ("phony_dim_3", 3)
        ])
    );
    assert_eq!(
        axes_of(&got, "c"),
        ["phony_dim_1", "phony_dim_2", "phony_dim_3"]
    );
    assert_eq!(axes_of(&got, "a"), ["phony_dim_0"]);
}

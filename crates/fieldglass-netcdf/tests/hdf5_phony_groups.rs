//! Anonymous dimensions named as netCDF-C names them, across groups and
//! beside real dimensions (#2752).
//!
//! netCDF-C's `create_phony_dims` (`libhdf5/hdf5open.c`) gives each axis of a
//! dataset with no `DIMENSION_LIST` a dimension of its own group: the first
//! one, a dimension scale first, that has the axis's length, agrees about
//! growing and is not already on the dataset, or a new `phony_dim_N`, `N`
//! the next dimension id, counted across the file. `rec_match_dimscales`
//! visits each group's child groups before its own datasets.
//!
//! The fixtures and their netCDF-C oracles are built by
//! `tools/build_hdf5_phony_groups_fixtures.py`. Each test reads the file
//! through the seam every host reads, `NetcdfArrays`, and compares every
//! dimension and every variable's axes with what netCDF-C gives, a nested
//! group's names under the group's path. The `netcdf4_phony_name_taken*`
//! files of #2640 are read against their oracles the same way.

use fieldglass_core::array::ArraySource;
use fieldglass_netcdf::{NetcdfArrays, NetcdfReader};
use serde_json::Value;
use std::collections::BTreeMap;

const GROUPS: &[u8] = include_bytes!("fixtures/hdf5_phony_groups.h5");
const GROUPS_ORACLE: &str = include_str!("fixtures/hdf5_phony_groups.h5.oracle.json");
const BESIDE: &[u8] = include_bytes!("fixtures/hdf5_phony_beside_scales.h5");
const BESIDE_ORACLE: &str = include_str!("fixtures/hdf5_phony_beside_scales.h5.oracle.json");
const JOIN: &[u8] = include_bytes!("fixtures/hdf5_phony_join_rules.h5");
const JOIN_ORACLE: &str = include_str!("fixtures/hdf5_phony_join_rules.h5.oracle.json");
const DIMIDS: &[u8] = include_bytes!("fixtures/netcdf4_phony_past_dimids.nc");
const DIMIDS_ORACLE: &str = include_str!("fixtures/netcdf4_phony_past_dimids.nc.oracle.json");
const ORDER: &[u8] = include_bytes!("fixtures/netcdf4_phony_creation_order.nc");
const ORDER_ORACLE: &str = include_str!("fixtures/netcdf4_phony_creation_order.nc.oracle.json");
const FIRST_AXIS: &[u8] = include_bytes!("fixtures/netcdf4_phony_scale_first_axis.nc");
const FIRST_AXIS_ORACLE: &str =
    include_str!("fixtures/netcdf4_phony_scale_first_axis.nc.oracle.json");
const UNORDERED: &[u8] = include_bytes!("fixtures/hdf5_phony_unordered_links.h5");
const UNORDERED_ORACLE: &str = include_str!("fixtures/hdf5_phony_unordered_links.h5.oracle.json");
const IN_CHILD: &[u8] = include_bytes!("fixtures/netcdf4_phony_name_taken_in_child.nc");
const IN_CHILD_ORACLE: &str =
    include_str!("fixtures/netcdf4_phony_name_taken_in_child.nc.oracle.json");
const BY_CHILD: &[u8] = include_bytes!("fixtures/netcdf4_phony_name_taken_by_child.nc");
const BY_CHILD_ORACLE: &str =
    include_str!("fixtures/netcdf4_phony_name_taken_by_child.nc.oracle.json");
const SAME_LENGTH: &[u8] = include_bytes!("fixtures/netcdf4_phony_name_taken_same_length.nc");
const SAME_LENGTH_ORACLE: &str =
    include_str!("fixtures/netcdf4_phony_name_taken_same_length.nc.oracle.json");

/// Every dimension, by name, with its length and, where the oracle gives
/// it, whether it is unlimited; and every variable's axes, by name.
#[derive(Debug, PartialEq)]
struct Listing {
    dimensions: BTreeMap<String, (u64, Option<bool>)>,
    axes: BTreeMap<String, Vec<String>>,
}

/// The file as the reader lists it: the dimensions of the view every host
/// reads, with whether each is unlimited from the HDF5 metadata, and each
/// array's axes. `unlimited` says whether to keep that flag, which the
/// #2640 oracles do not record.
fn read(bytes: &[u8], unlimited: bool) -> Listing {
    let reader = NetcdfReader::from_bytes(bytes.to_vec()).expect("recognized NetCDF-4");
    let meta = reader.hdf5_metadata().expect("the metadata resolves");
    let arrays = NetcdfArrays::open(reader).expect("the view resolves");
    let group = arrays.group();
    let dimensions = group
        .dimensions
        .iter()
        .map(|d| {
            let grows = meta
                .dimensions
                .iter()
                .find(|m| m.name.trim_start_matches('/') == d.name)
                .map(|m| m.is_unlimited);
            assert!(grows.is_some(), "{} is in the metadata too", d.name);
            (d.name.clone(), (d.length, grows.filter(|_| unlimited)))
        })
        .collect();
    let axes = group
        .arrays
        .iter()
        .map(|a| (a.name.clone(), a.dimensions.clone()))
        .collect();
    Listing { dimensions, axes }
}

/// A name of the group at `path`, as the reader lists it: bare in the root,
/// under the group's path otherwise.
fn qualified(path: &str, name: &str) -> String {
    if path == "/" {
        name.to_string()
    } else {
        format!("{}/{name}", path.trim_start_matches('/'))
    }
}

/// netCDF-C's answer, every group's names qualified as the reader lists
/// them. A variable's dimension is looked up in its own group and then each
/// group above it, as netCDF-C scopes a dimension name.
fn oracle(json: &str) -> Listing {
    let oracle: Value = serde_json::from_str(json).expect("the oracle parses");
    let groups = oracle["groups"]
        .as_array()
        .expect("netCDF-C opened the file");
    let by_path: BTreeMap<&str, &Value> = groups
        .iter()
        .map(|g| (g["path"].as_str().unwrap(), g))
        .collect();
    let has = |path: &str, name: &str| {
        by_path[path]["dimensions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["name"] == name)
    };
    let mut dimensions = BTreeMap::new();
    let mut axes = BTreeMap::new();
    for group in groups {
        let path = group["path"].as_str().unwrap();
        for d in group["dimensions"].as_array().unwrap() {
            dimensions.insert(
                qualified(path, d["name"].as_str().unwrap()),
                (d["length"].as_u64().unwrap(), d["unlimited"].as_bool()),
            );
        }
        for v in group["variables"].as_array().unwrap() {
            let names = v["dimensions"].as_array().unwrap().iter().map(|d| {
                let name = d.as_str().unwrap();
                let mut scope = path;
                while !has(scope, name) {
                    assert_ne!(scope, "/", "{name} is in no group above {path}");
                    scope = match scope.rsplit_once('/') {
                        Some(("", _)) | None => "/",
                        Some((parent, _)) => parent,
                    };
                }
                qualified(scope, name)
            });
            axes.insert(
                qualified(path, v["name"].as_str().unwrap()),
                names.collect(),
            );
        }
    }
    Listing { dimensions, axes }
}

fn names(listing: &Listing) -> Vec<(&str, u64)> {
    listing
        .dimensions
        .iter()
        .map(|(n, &(l, _))| (n.as_str(), l))
        .collect()
}

/// The issue's case: no scales, in nested groups. netCDF-C numbers `/g/h`
/// first, then `/g`, then the root, and shares an axis only within a group.
#[test]
fn nested_groups_are_numbered_children_first_and_share_within_a_group() {
    let got = read(GROUPS, true);
    assert_eq!(got, oracle(GROUPS_ORACLE));
    assert_eq!(got.axes["g/h/d"], ["g/h/phony_dim_0", "g/h/phony_dim_1"]);
    assert_eq!(got.axes["g/b"], ["g/phony_dim_2"]);
    // 3 long, as `d`'s first axis is, but in another group.
    assert_eq!(got.axes["g/c"], ["g/phony_dim_3"]);
    assert_eq!(got.axes["a"], ["phony_dim_4"]);
}

/// A scale-less axis is put on a real dimension of its length, and the
/// anonymous ones are numbered past the real dimension's id.
#[test]
fn an_axis_joins_a_scale_of_its_length_and_is_numbered_past_it() {
    let got = read(BESIDE, true);
    assert_eq!(got, oracle(BESIDE_ORACLE));
    assert_eq!(got.axes["w"], ["x"]);
    assert_eq!(got.axes["z"], ["phony_dim_1", "phony_dim_2"]);
    assert_eq!(
        names(&got),
        [("phony_dim_1", 3), ("phony_dim_2", 5), ("x", 4)]
    );
}

/// What an axis may join: only a dimension that agrees about growing, an
/// unlimited coordinate variable at its own extent but not a pure unlimited
/// dimension, which netCDF-C holds at 0, each scale of the group
/// once per dataset in name order, and none of another group. The
/// anonymous axes are numbered past the root's `_Netcdf4Dimid` of 9 and
/// `/g`'s scales after it.
#[test]
fn an_axis_joins_only_a_matching_scale_of_its_own_group() {
    let got = read(JOIN, true);
    assert_eq!(got, oracle(JOIN_ORACLE));
    assert_eq!(got.axes["s"], ["t"]);
    assert_eq!(got.axes["e"], ["phony_dim_15"]);
    assert_eq!(got.axes["f"], ["phony_dim_16"]);
    assert_eq!(got.axes["u"], ["phony_dim_17"]);
    assert_eq!(got.axes["b"], ["phony_dim_14"]);
    assert_eq!(got.dimensions["phony_dim_15"], (2, Some(true)));
    assert_eq!(got.dimensions["phony_dim_17"], (4, Some(true)));
    assert_eq!(got.dimensions["phony_dim_14"], (4, Some(false)));
    assert_eq!(got.axes["g/m"], ["g/a", "g/c", "g/phony_dim_12"]);
    assert_eq!(got.axes["g/q"], ["g/a", "g/c"]);
    assert_eq!(got.axes["g/w"], ["g/a"]);
    // 5 long, as the root's `x` is, which is not `/g`'s.
    assert_eq!(got.axes["g/n"], ["g/phony_dim_13"]);
}

/// A file netCDF-C wrote, with datasets added that have no scales: the
/// anonymous axes are numbered past the largest `_Netcdf4Dimid`, and an
/// unlimited axis is not put on the pure dimension `t`, which netCDF-C
/// holds at 0 when it matches axes.
#[test]
fn a_netcdf_file_s_added_axes_are_numbered_past_its_dimension_ids() {
    let got = read(DIMIDS, true);
    assert_eq!(got, oracle(DIMIDS_ORACLE));
    assert_eq!(got.axes["q"], ["x"]);
    assert_eq!(got.axes["r"], ["phony_dim_3"]);
    assert_eq!(got.axes["s"], ["phony_dim_4"]);
    assert_eq!(got.dimensions["t"], (3, Some(true)));
}

/// A group that tracks the creation order of its links, as every group
/// netCDF-C writes does, is read in that order: `y` was made before `x`,
/// so the square `sf` is on (`y`, `x`), not on (`x`, `y`) as name order
/// would put it; the group `z`, made before `a`, is numbered first; and
/// `q`, made before `p`, takes the lower number.
#[test]
fn a_group_that_tracks_creation_order_is_read_in_it() {
    let got = read(ORDER, true);
    assert_eq!(got, oracle(ORDER_ORACLE));
    assert_eq!(got.axes["sf"], ["y", "x"]);
    assert_eq!(got.axes["z/k"], ["z/phony_dim_2"]);
    assert_eq!(got.axes["a/k"], ["a/phony_dim_3"]);
    assert_eq!(got.axes["q"], ["phony_dim_4"]);
    assert_eq!(got.axes["p"], ["phony_dim_5"]);
}

/// A dimension scale's length, and whether it can grow, are its first
/// axis's: the coordinate variable `x` on (`x`, `time`) is on a fixed `x`,
/// though its second axis is unlimited, and `w` of its length is put on
/// it.
#[test]
fn a_scale_grows_only_if_its_first_axis_does() {
    let got = read(FIRST_AXIS, true);
    assert_eq!(got, oracle(FIRST_AXIS_ORACLE));
    assert_eq!(got.dimensions["x"], (4, Some(false)));
    assert_eq!(got.axes["w"], ["x"]);
}

/// A group that tracks the creation order of its links, one of which
/// states none, is read by name, and `v`, with no scale, joins none of its
/// dimensions, which the order would choose: it is on an axis of its own,
/// past `x`. It is reported as repaired. netCDF-C reads the missing order as
/// 0, the order `x` has, and puts `v` on `x`.
#[test]
fn a_group_with_a_link_of_no_creation_order_is_read_by_name_and_reported() {
    let got = read(UNORDERED, true);
    assert_eq!(got.axes["x"], ["x"]);
    assert_eq!(got.axes["v"], ["phony_dim_1"]);
    let mut netcdf_c = oracle(UNORDERED_ORACLE);
    assert_eq!(netcdf_c.axes.remove("v").unwrap(), ["x"]);
    assert_eq!(got.axes.get("x"), netcdf_c.axes.get("x"));

    let reader = NetcdfReader::from_bytes(UNORDERED.to_vec()).unwrap();
    let arrays = NetcdfArrays::open(reader).unwrap();
    let findings: Vec<_> = arrays
        .findings()
        .into_iter()
        .filter(|f| f.rule().id() == "hdf5.link.creation-order")
        .collect();
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert_eq!(findings[0].object(), Some("/"));
    assert_eq!(
        findings[0].action(),
        fieldglass_core::ReaderAction::Repaired
    );
    assert!(
        findings[0]
            .message()
            .starts_with("the root group records the creation order of only some of its links"),
        "{}",
        findings[0].message()
    );
    // A file whose groups state every order reports none.
    let reader = NetcdfReader::from_bytes(ORDER.to_vec()).unwrap();
    let arrays = NetcdfArrays::open(reader).unwrap();
    assert!(
        arrays
            .findings()
            .iter()
            .all(|f| f.rule().id() != "hdf5.link.creation-order")
    );
}

/// The #2640 files whose names netCDF-C gives now: a child group's axes
/// are listed under its path, numbered past a scale in another group, and
/// an axis is put on a scale of its length.
#[test]
fn the_taken_name_files_read_as_netcdf_c_reads_them() {
    for (label, bytes, json) in [
        ("in_child", IN_CHILD, IN_CHILD_ORACLE),
        ("by_child", BY_CHILD, BY_CHILD_ORACLE),
        ("same_length", SAME_LENGTH, SAME_LENGTH_ORACLE),
    ] {
        assert_eq!(read(bytes, false), oracle(json), "{label}");
    }
}

/// The values are read on the axes they are named on: `w` on `x` reads its
/// own 4 values, and `/g/h/d` its 12.
#[test]
fn a_joined_or_nested_axis_reads_its_own_values() {
    let read_all = |bytes: &[u8], name: &str| -> Vec<Option<f64>> {
        let reader = NetcdfReader::from_bytes(bytes.to_vec()).unwrap();
        let arrays = NetcdfArrays::open(reader).unwrap();
        let shape: Vec<u64> = arrays
            .array(name)
            .unwrap()
            .dimensions
            .iter()
            .map(|d| {
                arrays
                    .group()
                    .dimensions
                    .iter()
                    .find(|g| &g.name == d)
                    .unwrap()
                    .length
            })
            .collect();
        let region: Vec<_> = shape.iter().map(|&n| 0..n).collect();
        arrays.read_region(name, &region).unwrap()
    };
    let counting = |n: u32| (1..=n).map(|v| Some(f64::from(v))).collect::<Vec<_>>();
    assert_eq!(read_all(BESIDE, "w"), counting(4));
    assert_eq!(read_all(GROUPS, "g/h/d"), counting(12));
    assert_eq!(read_all(JOIN, "g/m"), counting(64));
}

//! A variable netCDF-C stored under the prefix `_nc4_non_coord_` is listed
//! without it, as netCDF-C lists it (#2768).
//!
//! netCDF-C stores a variable named like a dimension of its group that is
//! not that dimension's coordinate variable, `x(y, x)` here, as
//! `_nc4_non_coord_x`, since the dimension's scale has the name `x`
//! (`give_var_secret_name`, `libhdf5/hdf5var.c`). Its `read_var`
//! (`libhdf5/hdf5open.c`) takes the prefix off any dataset name longer
//! than it, in any HDF5 file. This reader did not, so `x` was listed as
//! `_nc4_non_coord_x`, and a `coordinates` attribute that names `x` named
//! nothing.
//!
//! The fixtures and their netCDF4-python oracles are built by
//! `tools/build_netcdf4_non_coord_fixtures.py`. Each test reads the file
//! through the seam every host reads, `NetcdfArrays`, and compares each
//! variable's name, axes and values with what netCDF-C gives.

// A region over a one-dimensional array is a slice of one range.
#![allow(clippy::single_range_in_vec_init)]

use fieldglass_core::array::{ArraySource, Group};
use fieldglass_netcdf::{NetcdfArrays, NetcdfReader};
use serde_json::Value;
use std::collections::BTreeMap;

const NAMED_DIMS: &[u8] = include_bytes!("fixtures/netcdf4_non_coord_named_dims.nc");
const NAMED_DIMS_ORACLE: &str =
    include_str!("fixtures/netcdf4_non_coord_named_dims.nc.oracle.json");
const PREFIX: &[u8] = include_bytes!("fixtures/hdf5_non_coord_prefix.h5");
const PREFIX_ORACLE: &str = include_str!("fixtures/hdf5_non_coord_prefix.h5.oracle.json");

fn open(bytes: &[u8]) -> NetcdfArrays {
    NetcdfArrays::open(NetcdfReader::from_bytes(bytes.to_vec()).expect("recognized NetCDF-4"))
        .expect("the view resolves")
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

/// Each variable netCDF4-python lists, by its qualified name, with its
/// axes, each qualified by the nearest group that declares it, and its
/// values.
fn oracle(json: &str) -> BTreeMap<String, (Vec<String>, Vec<Option<f64>>)> {
    let oracle: Value = serde_json::from_str(json).expect("the oracle parses");
    let groups = oracle["groups"]
        .as_array()
        .expect("netCDF-C opened the file");
    let by_path: BTreeMap<&str, &Value> = groups
        .iter()
        .map(|g| (g["path"].as_str().unwrap(), g))
        .collect();
    let declares = |path: &str, name: &str| {
        by_path[path]["dimensions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["name"] == name)
    };
    let mut variables = BTreeMap::new();
    for group in groups {
        let path = group["path"].as_str().unwrap();
        for v in group["variables"].as_array().unwrap() {
            let axes = v["dimensions"]
                .as_array()
                .unwrap()
                .iter()
                .map(|d| {
                    let name = d.as_str().unwrap();
                    let mut scope = path;
                    while !declares(scope, name) {
                        assert_ne!(scope, "/", "{name} is in no group above {path}");
                        scope = match scope.rsplit_once('/') {
                            Some(("", _)) | None => "/",
                            Some((parent, _)) => parent,
                        };
                    }
                    qualified(scope, name)
                })
                .collect();
            let values = v["values"]
                .as_array()
                .unwrap()
                .iter()
                .map(Value::as_f64)
                .collect();
            variables.insert(qualified(path, v["name"].as_str().unwrap()), (axes, values));
        }
    }
    variables
}

/// Each array of `group` with its axes and its whole values.
fn listed(
    arrays: &NetcdfArrays,
    group: &Group,
) -> BTreeMap<String, (Vec<String>, Vec<Option<f64>>)> {
    listed_but(arrays, group, &[])
}

/// [`listed`], but for the variables named in `refused`, whose reads are
/// not made.
fn listed_but(
    arrays: &NetcdfArrays,
    group: &Group,
    refused: &[&str],
) -> BTreeMap<String, (Vec<String>, Vec<Option<f64>>)> {
    group
        .arrays
        .iter()
        .filter(|a| !refused.contains(&a.name.as_str()))
        .map(|a| {
            let region: Vec<_> = a
                .dimensions
                .iter()
                .map(|name| {
                    let dim = group
                        .dimensions
                        .iter()
                        .find(|d| &d.name == name)
                        .unwrap_or_else(|| panic!("{name} is a dimension"));
                    0..dim.length
                })
                .collect();
            let values = arrays.read_region(&a.name, &region).expect("reads");
            (a.name.clone(), (a.dimensions.clone(), values))
        })
        .collect()
}

/// The issue's case, from netCDF4-python: `x(y, x)` and `g/z(time, z)` are
/// listed as netCDF-C lists them, on their own axes and with their own
/// values. The dimensions `x` and `g/z` stay dimensions.
#[test]
fn a_variable_named_like_a_dimension_it_is_not_the_coordinate_of_keeps_its_name() {
    let arrays = open(NAMED_DIMS);
    let got = listed(&arrays, arrays.group());
    assert_eq!(got, oracle(NAMED_DIMS_ORACLE));
    assert_eq!(got["x"].0, ["y", "x"]);
    assert_eq!(got["g/z"].0, ["time", "g/z"]);
    let mut dimensions: Vec<_> = arrays
        .group()
        .dimensions
        .iter()
        .map(|d| (d.name.as_str(), d.length))
        .collect();
    dimensions.sort_unstable();
    assert_eq!(dimensions, [("g/z", 2), ("time", 2), ("x", 4), ("y", 3)]);
    // No name keeps the prefix, in the listing or among the left out.
    let meta = NetcdfReader::from_bytes(NAMED_DIMS.to_vec())
        .unwrap()
        .hdf5_metadata()
        .unwrap();
    assert!(
        meta.variables
            .iter()
            .all(|v| !v.name.contains("_nc4_non_coord_")),
        "{:?}",
        meta.variables.iter().map(|v| &v.name).collect::<Vec<_>>()
    );
    assert!(meta.unsupported.is_empty());
    let x = meta.variables.iter().find(|v| v.name == "x").unwrap();
    assert!(!x.is_coordinate);
}

/// A finding about the variable names it as the listing does: `x`'s
/// `missing_value` is stated as text.
#[test]
fn a_finding_names_the_variable_by_its_listed_name() {
    let arrays = open(NAMED_DIMS);
    let at: Vec<_> = arrays
        .findings()
        .into_iter()
        .map(|f| f.location().variable.clone())
        .collect();
    assert_eq!(at, [Some("x".to_string())]);
}

/// `v`'s `coordinates` names `lat` and `x`, the 2-D latitude and longitude
/// it is placed by: the name is found as netCDF-C lists it.
#[test]
fn a_coordinates_attribute_finds_the_variable_by_its_listed_name() {
    let arrays = open(NAMED_DIMS);
    let v = arrays.array("v").expect("v is listed");
    let coordinates = v
        .attributes
        .iter()
        .find(|a| a.name == "coordinates")
        .and_then(|a| a.value.text())
        .expect("v states its coordinates");
    for name in coordinates.split_whitespace() {
        assert!(arrays.array(name).is_some(), "{name} is listed");
    }
    let pair = fieldglass_core::cf::curvilinear_pair(arrays.group(), "v")
        .expect("v is placed by a 2-D latitude and longitude");
    assert_eq!((pair.lat.as_str(), pair.lon.as_str()), ("lat", "x"));
}

/// The names netCDF-C never writes, from h5py. The prefix comes off in a
/// file that is not NetCDF-4, as netCDF-C takes it off, and off nothing
/// else: not the prefix alone, not the prefix in capitals, and not a
/// dimension's name, as netCDF-C names a dimension by its scale's HDF5
/// name.
///
/// One difference from netCDF-C: `_nc4_non_coord_x` keeps its name, as
/// the root has the variable `x` already. netCDF-C lists two variables
/// named `x` (the oracle's `libnetcdf_root`), and netCDF4-python, which
/// keys them by name, shows only the one a lookup by `x` finds. Both stay
/// listed here, each under a name of its own. A group `w` does not keep
/// `_nc4_non_coord_w` from `w`, as netCDF-C lists the two side by side.
///
/// Two datasets with the prefix are not read. `_nc4_non_coord_r` holds
/// object references, which netCDF-C leaves out too, and is left out
/// under the name `r`. `_nc4_non_coord_q` is stored with HDF5's
/// scale-offset filter, which this reader does not decode: it is listed
/// as `q`, on the axes netCDF-C gives it, named `q` among the arrays a
/// read cannot decode, and its read is refused.
#[test]
fn the_prefix_comes_off_only_as_netcdf_c_takes_it_off() {
    let arrays = open(PREFIX);
    let names =
        |l: Vec<fieldglass_core::array::LeftOut>| l.into_iter().map(|l| l.name).collect::<Vec<_>>();
    assert_eq!(names(arrays.left_out()), ["r"]);
    assert_eq!(names(arrays.undecodable()), ["q"]);
    let mut expected = oracle(PREFIX_ORACLE);
    let q = expected.remove("q").expect("netCDF-C reads q");
    assert_eq!(q.1, [Some(81.0), Some(82.0), Some(83.0)]);
    let listed_q = arrays.group().arrays.iter().find(|a| a.name == "q");
    assert_eq!(listed_q.map(|a| &a.dimensions), Some(&q.0));
    let err = arrays
        .read_region("q", &[0..3])
        .expect_err("the scale-offset filter is not decoded");
    assert!(err.to_string().contains("filter id 6"), "{err}");
    let mut got = listed_but(&arrays, arrays.group(), &["q"]);
    let kept = got
        .remove("_nc4_non_coord_x")
        .expect("the variable whose name is taken keeps its own");
    assert_eq!(kept.1, [Some(11.0), Some(12.0), Some(13.0)]);
    assert_eq!(kept.0, ["x"]);
    let axes = |got: &BTreeMap<String, (Vec<String>, Vec<Option<f64>>)>| {
        got.iter()
            .map(|(name, (axes, values))| (name.clone(), axes.clone(), values.clone()))
            .collect::<Vec<_>>()
    };
    assert_eq!(axes(&got), axes(&expected));
    let oracle: Value = serde_json::from_str(PREFIX_ORACLE).unwrap();
    let libnetcdf: Vec<&str> = oracle["libnetcdf_root"]["variables"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["name"].as_str().unwrap())
        .collect();
    assert_eq!(libnetcdf.iter().filter(|&&n| n == "x").count(), 2);
    // The scale keeps its HDF5 name as the dimension's name, as netCDF-C
    // names the dimension, and lists its values as `s`.
    assert_eq!(got["s"].0, ["_nc4_non_coord_s"]);
    assert_eq!(got["t"].0, ["_nc4_non_coord_s"]);
    for name in ["y", "w", "_nc4_non_coord_", "_NC4_NON_COORD_u"] {
        assert!(got.contains_key(name), "{name} is listed");
    }
}

/// `bytes` with the contiguous data address `address` of a dataset of
/// `len` bytes moved past the end of the file. The h5py fixture's object
/// headers are version 1, which carry no checksum.
fn data_moved_past_the_end(bytes: &[u8], address: u64, len: u64) -> Vec<u8> {
    let mut stated = address.to_le_bytes().to_vec();
    stated.extend(len.to_le_bytes());
    let at = bytes
        .windows(stated.len())
        .position(|w| w == stated)
        .expect("the layout states the address");
    assert!(
        bytes[at + 1..].windows(stated.len()).all(|w| w != stated),
        "the address is stated once"
    );
    let mut moved = bytes.to_vec();
    moved[at..at + 8].copy_from_slice(&(1u64 << 40).to_le_bytes());
    moved
}

/// A read refused for the file's damage names the variable by the name it
/// is listed under: `y`, stored as `_nc4_non_coord_y`, and
/// `_nc4_non_coord_x`, which keeps its name, each with data past the end
/// of the file. The addresses are the fixture's, as h5py placed the data.
#[test]
fn a_read_names_the_variable_by_its_listed_name() {
    for (listed, address, len) in [("y", 8224, 12), ("_nc4_non_coord_x", 2060, 12)] {
        let bytes = data_moved_past_the_end(PREFIX, address, len);
        let reader = NetcdfReader::from_bytes(bytes.clone()).unwrap();
        let meta = reader.hdf5_metadata().unwrap();
        let index = meta
            .variables
            .iter()
            .find(|v| v.name == listed)
            .unwrap_or_else(|| panic!("{listed} is listed"))
            .decode_index;
        let err = reader
            .decode_variable_raw(index)
            .expect_err("the data runs past the file");
        assert!(
            err.to_string().contains(&format!("variable \"{listed}\"")),
            "{listed}: {err}"
        );
        assert_eq!(
            err.location().and_then(|l| l.variable.as_deref()),
            Some(listed),
            "{err}"
        );
        let arrays = open(&bytes);
        let err = arrays
            .read_region(listed, &[0..3])
            .expect_err("the data runs past the file");
        assert!(
            err.to_string().contains(&format!("\"{listed}\"")),
            "{listed}: {err}"
        );
    }
}

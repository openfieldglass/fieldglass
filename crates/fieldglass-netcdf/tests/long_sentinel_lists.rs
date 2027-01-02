//! A `missing_value` of many entries costs a search per cell, not a scan
//! of every entry (#2789).
//!
//! The file is the issue's repro, built here as a CDF-5 dataset and read
//! through the real reader: on `x` (N), `int i` and `int64 w`, each holding
//! 0 to N - 1 with a `missing_value` of -1 to -N, so no cell matches and
//! every lookup runs to the end. Before, the CF rule of the physical read
//! (`CfUnpacking::is_fill`) and the 64-bit raw mask (`Masked::contains_bits`)
//! compared each cell with every entry: at N = 100,000 the physical `int`
//! read took 4.3 s and the `int64` reads 2.4 s in a release build, and far
//! longer in a debug one. A search takes milliseconds.
//!
//! A latitude `lat` (N) states the same kind of list, out of the
//! range of a degree, for the placement's own compare (`masked` in
//! `fieldglass_core::cf::placement`), which scanned it per value as well.
//!
//! The bound is loose, several times what the search costs in a debug
//! build under load, and far below what the scan costs there.
// A region of one axis is one range.
#![allow(clippy::single_range_in_vec_init)]

use std::time::{Duration, Instant};

use fieldglass_core::array::ArraySource;
use fieldglass_core::cf::slice_placement;
use fieldglass_netcdf::{NetcdfArrays, NetcdfReader};

const NC_CHAR: u32 = 2;
const NC_INT: u32 = 4;
const NC_DOUBLE: u32 = 6;
const NC_INT64: u32 = 10;
const NC_DIMENSION: u32 = 0x0A;
const NC_VARIABLE: u32 = 0x0B;
const NC_ATTRIBUTE: u32 = 0x0C;

/// How long the reads of one variable may take, together.
const BOUND: Duration = Duration::from_secs(5);

fn u32_be(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_be_bytes());
}

/// A CDF-5 `NON_NEG`, eight bytes.
fn count(out: &mut Vec<u8>, v: usize) {
    out.extend_from_slice(&u64::try_from(v).unwrap().to_be_bytes());
}

fn pad(out: &mut Vec<u8>) {
    while !out.len().is_multiple_of(4) {
        out.push(0);
    }
}

fn name(out: &mut Vec<u8>, s: &str) {
    count(out, s.len());
    out.extend_from_slice(s.as_bytes());
    pad(out);
}

/// A variable's values, of one type.
#[derive(Clone)]
enum Values {
    Int(Vec<i32>),
    Int64(Vec<i64>),
    Double(Vec<f64>),
}

impl Values {
    fn nc_type(&self) -> u32 {
        match self {
            Self::Int(_) => NC_INT,
            Self::Int64(_) => NC_INT64,
            Self::Double(_) => NC_DOUBLE,
        }
    }

    fn len(&self) -> usize {
        match self {
            Self::Int(v) => v.len(),
            Self::Int64(v) => v.len(),
            Self::Double(v) => v.len(),
        }
    }

    fn bytes(&self) -> Vec<u8> {
        match self {
            Self::Int(v) => v.iter().flat_map(|x| x.to_be_bytes()).collect(),
            Self::Int64(v) => v.iter().flat_map(|x| x.to_be_bytes()).collect(),
            Self::Double(v) => v.iter().flat_map(|x| x.to_be_bytes()).collect(),
        }
    }
}

/// One variable: its name, dimension ids, `units`, `missing_value` and
/// values, the attribute of the variable's own type.
struct Var {
    name: &'static str,
    dims: Vec<usize>,
    units: Option<&'static str>,
    missing: Values,
    values: Values,
}

/// A CDF-5 file with dimensions `dims` and the variables `vars`.
fn cdf5(dims: &[(&str, usize)], vars: &[Var]) -> Vec<u8> {
    let header = |begins: &[usize]| {
        let mut out = b"CDF\x05".to_vec();
        count(&mut out, 0); // numrecs
        u32_be(&mut out, NC_DIMENSION);
        count(&mut out, dims.len());
        for (n, length) in dims {
            name(&mut out, n);
            count(&mut out, *length);
        }
        // No global attributes: ABSENT.
        u32_be(&mut out, 0);
        count(&mut out, 0);
        u32_be(&mut out, NC_VARIABLE);
        count(&mut out, vars.len());
        for (var, begin) in vars.iter().zip(begins) {
            name(&mut out, var.name);
            count(&mut out, var.dims.len());
            for d in &var.dims {
                count(&mut out, *d);
            }
            u32_be(&mut out, NC_ATTRIBUTE);
            count(&mut out, 1 + usize::from(var.units.is_some()));
            if let Some(units) = var.units {
                name(&mut out, "units");
                u32_be(&mut out, NC_CHAR);
                count(&mut out, units.len());
                out.extend_from_slice(units.as_bytes());
                pad(&mut out);
            }
            name(&mut out, "missing_value");
            u32_be(&mut out, var.missing.nc_type());
            count(&mut out, var.missing.len());
            out.extend_from_slice(&var.missing.bytes());
            pad(&mut out);
            u32_be(&mut out, var.values.nc_type());
            count(&mut out, var.values.bytes().len());
            count(&mut out, *begin);
        }
        out
    };
    let mut begin = header(&vec![0; vars.len()]).len();
    let mut begins = Vec::new();
    for var in vars {
        begins.push(begin);
        begin += var.values.bytes().len();
    }
    let mut out = header(&begins);
    for var in vars {
        out.extend_from_slice(&var.values.bytes());
    }
    out
}

/// The issue's repro at `n` cells and entries, with `t(lat, lon)` placed
/// on `lat` and `lon` for the placement's compare.
fn repro(n: usize) -> NetcdfArrays {
    let n32 = i32::try_from(n).unwrap();
    let n64 = i64::try_from(n).unwrap();
    let lats: Vec<f64> = (0..n)
        .map(|k| -89.0 + 178.0 * k as f64 / n as f64)
        .collect();
    let vars = [
        Var {
            name: "i",
            dims: vec![0],
            units: None,
            missing: Values::Int((1..=n32).map(|k| -k).collect()),
            values: Values::Int((0..n32).collect()),
        },
        Var {
            name: "w",
            dims: vec![0],
            units: None,
            missing: Values::Int64((1..=n64).map(|k| -k).collect()),
            values: Values::Int64((0..n64).collect()),
        },
        Var {
            name: "lat",
            dims: vec![1],
            units: Some("degrees_north"),
            missing: Values::Double((1..=n).map(|k| -1000.0 - k as f64).collect()),
            values: Values::Double(lats),
        },
        Var {
            name: "lon",
            dims: vec![2],
            units: Some("degrees_east"),
            missing: Values::Double(vec![-9999.0]),
            values: Values::Double(vec![10.0, 11.0]),
        },
        Var {
            name: "t",
            dims: vec![1, 2],
            units: None,
            missing: Values::Double(vec![-9999.0]),
            values: Values::Double(vec![1.0; 2 * n]),
        },
    ];
    let bytes = cdf5(&[("x", n), ("lat", n), ("lon", 2)], &vars);
    NetcdfArrays::open(NetcdfReader::from_bytes(bytes).expect("the file opens")).expect("a view")
}

#[test]
fn a_hundred_thousand_entries_over_as_many_cells_read_in_a_search_per_cell() {
    let n = 100_000;
    let arrays = repro(n);
    let region = [0..n as u64];
    for name in ["i", "w"] {
        let start = Instant::now();
        let raw = arrays.read_region(name, &region).expect("reads");
        let physical = arrays.read_region_physical(name, &region).expect("reads");
        let took = start.elapsed();
        // No cell is an entry, and each reads as its index.
        for values in [&raw, &physical] {
            assert_eq!(values.len(), n, "{name}");
            assert!(
                values.iter().enumerate().all(|(k, v)| *v == Some(k as f64)),
                "{name}: a cell was masked or changed"
            );
        }
        assert!(took < BOUND, "{name}: the reads took {took:?}");
    }
}

#[test]
fn a_latitude_with_a_hundred_thousand_entries_is_placed_in_a_search_per_value() {
    let n = 100_000;
    let arrays = repro(n);
    let start = Instant::now();
    let placed = slice_placement(&arrays, "t", 0, 1);
    let took = start.elapsed();
    assert!(placed.is_ok(), "{:?}", placed.err());
    assert!(took < BOUND, "placement took {took:?}");
}

/// The entries a long list holds are masked, at either end and inside, in
/// the raw and the physical read alike, and the rest are not.
#[test]
fn every_entry_of_a_long_list_is_masked() {
    let n: usize = 1000;
    // The entries are -1 to -n, and the values run from -n - 5 to 4, so
    // both ends of the list, and values past each, are read.
    let n32 = i32::try_from(n).unwrap();
    let n64 = i64::try_from(n).unwrap();
    let straddle32: Vec<i32> = (-n32 - 5..5).collect();
    let straddle64: Vec<i64> = (-n64 - 5..5).collect();
    let cells = straddle32.len();
    let vars = [
        Var {
            name: "i",
            dims: vec![0],
            units: None,
            missing: Values::Int((1..=n32).map(|k| -k).collect()),
            values: Values::Int(straddle32.clone()),
        },
        Var {
            name: "w",
            dims: vec![0],
            units: None,
            missing: Values::Int64((1..=n64).map(|k| -k).collect()),
            values: Values::Int64(straddle64),
        },
    ];
    let bytes = cdf5(&[("x", cells)], &vars);
    let straddling = NetcdfArrays::open(NetcdfReader::from_bytes(bytes).expect("the file opens"))
        .expect("a view");
    let region = [0..cells as u64];
    for name in ["i", "w"] {
        for physical in [false, true] {
            let values = if physical {
                straddling.read_region_physical(name, &region)
            } else {
                straddling.read_region(name, &region)
            }
            .expect("reads");
            for (v, &stored) in values.iter().zip(&straddle32) {
                let entry = (-n32..=-1).contains(&stored);
                assert_eq!(
                    v.is_none(),
                    entry,
                    "{name} physical={physical}: {stored} read as {v:?}"
                );
            }
        }
    }
}

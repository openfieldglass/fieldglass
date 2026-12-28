//! One xarray dataset, written as a Zarr store and as a NetCDF-4 file, reads
//! the same through `Session` (#704).
//!
//! The CF rules that list a container's variables, find its horizontal axes
//! and place a slice on the Earth were NetCDF's alone until #704. They are
//! core's now, over the `ArraySource` each reader presents, and `Session` has
//! one arm for every container of named arrays. The proof that the rules really
//! are shared rather than duplicated is two containers holding the same data
//! answering identically: the same variables, dimensions, types and detected
//! axes, and for every slice the same values, mask, geometry and statistics.
//!
//! The two Zarr stores (one per edition) and the NetCDF twin are written by
//! `tools/build_zarr_fixtures.py` from one dataset; `--twin-only` writes the
//! NetCDF file. Paths are relative for the `wasm32-wasip1` run's sandbox.

// A build without one of these leaves out the tests that read it, and so
// leaves some helpers and fixtures here unused (#2394).
#![cfg_attr(
    not(all(feature = "grib2", feature = "netcdf")),
    allow(dead_code, unused_imports)
)]

use std::path::Path;

use fieldglass::Selection;
use fieldglass::{DecodeOptions, LeftOutCause, Session, SourceFormat, VariableInfo};
use fieldglass_core::bytes::MemoryObjects;

const FIXTURES: &str = "../fieldglass-zarr/tests/fixtures";

/// A fixture store directory as the objects a host would hand over.
fn load(dir: &str) -> MemoryObjects {
    fn walk(root: &Path, dir: &Path, out: &mut Vec<(String, Vec<u8>)>) {
        for entry in std::fs::read_dir(dir).unwrap_or_else(|e| panic!("{dir:?}: {e}")) {
            let path = entry.expect("entry").path();
            if path.is_dir() {
                walk(root, &path, out);
            } else {
                let key = path
                    .strip_prefix(root)
                    .expect("under the root")
                    .components()
                    .map(|c| c.as_os_str().to_string_lossy().into_owned())
                    .collect::<Vec<_>>()
                    .join("/");
                out.push((key, std::fs::read(&path).expect("read")));
            }
        }
    }
    let root = Path::new(dir);
    let mut entries = Vec::new();
    walk(root, root, &mut entries);
    MemoryObjects::from_iter(entries)
}

/// A variable's listing, less the index: the two containers list their
/// variables in their own orders, so they are matched by name.
fn listing(v: &VariableInfo) -> String {
    format!(
        "{:?} dtype={} units={:?} y={:?} x={:?}",
        v.dims, v.dtype, v.units, v.detected_y_dim, v.detected_x_dim
    )
}

/// Everything about a decoded slice except the name it carries.
fn slice(session: &Session, v: &VariableInfo) -> String {
    let (y, x) = (
        v.detected_y_dim
            .expect("a lat/lon dataset detects its axes"),
        v.detected_x_dim
            .expect("a lat/lon dataset detects its axes"),
    );
    let zeros = Selection::from_indices(&v.dims, &[y, x], &vec![0u32; v.dims.len()])
        .expect("one index per axis");
    let f = session
        .decode_slice(v.index, y, x, &zeros, &DecodeOptions::default())
        .unwrap_or_else(|e| panic!("{}: {e}", v.name));
    format!(
        "{:?}",
        (f.values, f.mask, f.ni, f.nj, f.georef, f.stats, f.units)
    )
}

#[cfg(feature = "netcdf")]
#[test]
fn a_cf_zarr_store_and_its_netcdf_twin_read_the_same() {
    let twin = Session::open(std::fs::read(format!("{FIXTURES}/cf_twin.nc")).expect("twin"))
        .expect("the twin opens");
    assert_eq!(twin.format(), SourceFormat::NetCdf);
    let twin_vars = twin.variables();

    for store in ["cf_v2", "cf_v3"] {
        let zarr = Session::open_store(load(&format!("{FIXTURES}/stores/{store}")))
            .unwrap_or_else(|e| panic!("{store}: {e}"));
        assert_eq!(zarr.format(), SourceFormat::Zarr, "{store}");
        assert_eq!(zarr.addressing(), twin.addressing(), "{store}");
        assert_eq!(zarr.dimensions(), twin.dimensions(), "{store}: dimensions");

        let zarr_vars = zarr.variables();
        let mut names: Vec<&str> = zarr_vars.iter().map(|v| v.name.as_str()).collect();
        let mut twin_names: Vec<&str> = twin_vars.iter().map(|v| v.name.as_str()).collect();
        names.sort_unstable();
        twin_names.sort_unstable();
        assert_eq!(names, twin_names, "{store}: renderable variables");
        assert_eq!(
            names,
            ["a", "t"],
            "{store}: the two data variables, not lat/lon"
        );

        for v in &zarr_vars {
            let w = twin_vars
                .iter()
                .find(|w| w.name == v.name)
                .expect("matched");
            assert_eq!(listing(v), listing(w), "{store}/{}: listing", v.name);
            assert_eq!(
                slice(&zarr, v),
                slice(&twin, w),
                "{store}/{}: the decoded slice",
                v.name
            );
        }
    }
}

/// Both containers report the arrays they left out in one shape (#709).
///
/// `ZarrStore` used to return `&[(String, String)]` and NetCDF's view a
/// `Vec<UnsupportedVariable>` — two spellings of the same fact, so a host reading
/// both had to know which string was which. `Session::left_out` is the one
/// answer, and what is checked is that it answers *in the same shape* for both
/// containers and that the names are spelled the way `variables()` spells a
/// readable one — otherwise a caller could not match the two lists, which is the
/// only reason to have the list at all.
///
/// The Zarr store used is `v2_problems`, whose whole purpose is to hold arrays
/// this build declines: one of text. (Its `x2`, whose dimension is given two
/// lengths, was left out too, and is listed on an anonymous axis since #2459.)
/// A container that leaves nothing out reports an empty list,
/// and both twins do — which is the other half of the claim.
#[cfg(all(feature = "grib2", feature = "netcdf"))]
#[test]
fn both_containers_report_what_they_left_out_in_one_shape() {
    // A store built to have problems: the names are what it declines, and the
    // reasons are its own words.
    let problems = Session::open_store(load(&format!("{FIXTURES}/stores/v2_problems")))
        .expect("the store opens even so");
    let left = problems.left_out();
    assert!(
        !left.is_empty(),
        "v2_problems exists to leave arrays out: {left:?}"
    );
    for entry in &left {
        assert!(!entry.name.is_empty(), "a left-out array must be named");
        assert!(!entry.reason.is_empty(), "{}: and say why", entry.name);
        // Not in the readable list, or it was not left out.
        assert!(
            !problems.variables().iter().any(|v| v.name == entry.name),
            "{} is reported both readable and left out",
            entry.name
        );
        // Spelled as a readable name would be: no leading slash, which is the
        // difference that used to make the two containers disagree.
        assert!(
            !entry.name.starts_with('/'),
            "{} is spelled unlike a readable array",
            entry.name
        );
    }

    // And a container with nothing to leave out says so, in both shapes, rather
    // than a host having to treat "empty" and "unsupported" differently.
    let zarr = Session::open_store(load(&format!("{FIXTURES}/stores/cf_v3"))).expect("opens");
    let netcdf = Session::open(std::fs::read(format!("{FIXTURES}/cf_twin.nc")).expect("the twin"))
        .expect("opens");
    assert!(zarr.left_out().is_empty(), "{:?}", zarr.left_out());
    assert!(netcdf.left_out().is_empty(), "{:?}", netcdf.left_out());

    // A message stream has no arrays to leave out, and answers the same way
    // rather than refusing the question.
    let grib = Session::open(
        std::fs::read("../fieldglass-grib2/tests/fixtures/regular_latlon_surface.grib2")
            .expect("a GRIB2 fixture"),
    )
    .expect("opens");
    assert!(grib.left_out().is_empty());
    assert!(grib.undrawable().is_empty());
}

/// Every array `v2_problems` holds is accounted for, with a code (#1129): none
/// is drawable, one is left out, and the four it reads are lines rather than
/// maps. Before #1129 `bz`, `ok` and `x1` were in none of the lists. `x2`,
/// which gives `x` a second length, was left out until #2459.
#[test]
fn every_array_a_store_does_not_offer_says_why_in_a_code() {
    let problems = Session::open_store(load(&format!("{FIXTURES}/stores/v2_problems")))
        .expect("the store opens even so");
    assert!(problems.variables().is_empty());
    let codes = |list: Vec<fieldglass::LeftOutArray>| -> Vec<(String, LeftOutCause)> {
        list.into_iter().map(|l| (l.name, l.cause)).collect()
    };
    assert_eq!(
        codes(problems.left_out()),
        [("names".to_string(), LeftOutCause::Text)]
    );
    let line = LeftOutCause::too_few_dimensions(1);
    assert_eq!(
        codes(problems.undrawable()),
        [
            ("bz".to_string(), line.clone()),
            ("ok".to_string(), line.clone()),
            ("x1".to_string(), line.clone()),
            ("x2".to_string(), line),
        ]
    );
}

/// The twins say the same about the arrays they do not offer: the
/// coordinates, by the same names and codes, whichever container holds them.
#[cfg(feature = "netcdf")]
#[test]
fn the_twins_name_the_same_undrawable_arrays() {
    let zarr = Session::open_store(load(&format!("{FIXTURES}/stores/cf_v3"))).expect("opens");
    let netcdf = Session::open(std::fs::read(format!("{FIXTURES}/cf_twin.nc")).expect("the twin"))
        .expect("opens");
    let mut zarr_list = zarr.undrawable();
    let mut netcdf_list = netcdf.undrawable();
    zarr_list.sort_by(|a, b| a.name.cmp(&b.name));
    netcdf_list.sort_by(|a, b| a.name.cmp(&b.name));
    assert!(!zarr_list.is_empty(), "the twins carry coordinates");
    assert!(
        zarr_list
            .iter()
            .all(|l| l.cause == LeftOutCause::Coordinate),
        "{zarr_list:?}"
    );
    assert_eq!(zarr_list, netcdf_list);
}

/// The slice itself is right, not only the same: the packed `t` decodes to the
/// physical values the dataset was written from, with its NaN masked, on the
/// lat/lon grid its coordinates state.
#[test]
fn the_twins_decode_to_the_dataset_they_were_written_from() {
    let zarr = Session::open_store(load(&format!("{FIXTURES}/stores/cf_v3"))).expect("opens");
    let vars = zarr.variables();
    let t = vars.iter().find(|v| v.name == "t").expect("t");
    let f = zarr
        .decode_slice(t.index, 0, 1, &Selection::new(), &DecodeOptions::default())
        .expect("decodes");
    assert_eq!((f.ni, f.nj), (4, 3));
    // Row-major, lat 10 first; the third cell of the first row was NaN.
    let expected = [
        250.0, 251.5, 0.0, 253.0, 260.25, 270.0, 280.0, 290.5, 240.0, 241.0, 242.0, 243.0,
    ];
    assert_eq!(f.mask, [1, 1, 0, 1, 1, 1, 1, 1, 1, 1, 1, 1]);
    let got = format!("{:?}", f.values);
    for value in expected.iter().filter(|v| **v != 0.0) {
        assert!(
            got.contains(&format!("{value:?}")),
            "{value} missing from {got}"
        );
    }
    assert_eq!(f.georef.kind, "latlon");
}

/// A held index at its axis's length is the caller's mistake on a Zarr store:
/// `invalid_option`, not the `decode` of a file that did not parse (#1301).
/// Every renderable variable with a held axis (the window stores have a time
/// axis), in both editions, with each held axis in turn.
#[test]
fn a_held_index_past_its_axis_is_invalid_option_on_a_zarr_store() {
    let mut checked = 0;
    for session in [
        Session::open_store(load(&format!("{FIXTURES}/windows/window_v2"))).expect("v2"),
        Session::open_store(load(&format!("{FIXTURES}/windows/window_v3"))).expect("v3"),
    ] {
        for v in session.variables() {
            let (Some(y), Some(x)) = (v.detected_y_dim, v.detected_x_dim) else {
                continue;
            };
            for d in 0..v.dims.len() {
                if d as u32 == y || d as u32 == x {
                    continue;
                }
                let mut indices = vec![0u32; v.dims.len()];
                indices[d] = u32::try_from(v.dims[d].length).expect("small axis");
                let at = |indices: &[u32]| {
                    Selection::from_indices(&v.dims, &[y, x], indices).expect("one per axis")
                };
                let err = session
                    .decode_slice(v.index, y, x, &at(&indices), &DecodeOptions::default())
                    .expect_err("an index at the axis length is refused");
                assert_eq!(err.code(), "invalid_option", "{}: {err}", v.name);
                // The last valid index still decodes.
                indices[d] -= 1;
                session
                    .decode_slice(v.index, y, x, &at(&indices), &DecodeOptions::default())
                    .unwrap_or_else(|e| panic!("{}: {e}", v.name));
                checked += 1;
            }
        }
    }
    assert!(checked > 0, "the fixtures hold a variable with a held axis");
}

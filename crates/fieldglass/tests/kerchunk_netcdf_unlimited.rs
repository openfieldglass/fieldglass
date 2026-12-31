//! A kerchunk reference to a NetCDF-4 variable written to fewer records than
//! its unlimited dimension reads as the file does (#2694).
//!
//! In a NetCDF-4 file, a variable on an unlimited dimension is an HDF5
//! dataset as long as the records written to it, and the dimension is as
//! long as the longest variable on it. netCDF-C gives every variable on the
//! dimension that length, and a record past a variable's own dataset reads
//! as the fill value, which netCDF4-python 1.7.6 and a direct read here
//! mask. kerchunk 0.2.10 copies each dataset's own length into its
//! `.zarray` `shape` and does not write the dimension, so the reference to
//! `netcdf4_unsigned_unwritten.nc` gives `ur` (two records written) a shape
//! of `[2]` beside `w` (four) at `[4]`, both on `t`. zarr-python reads `ur`
//! as two values, and xarray 2026.7.0 refuses the reference: "conflicting
//! sizes for dimension 't'". Here `t` has the length of its longest array,
//! and `ur` reads its records past the two written as missing, as the file
//! read gives them.
//!
//! The reference is kerchunk's own output
//! (`tools/build_kerchunk_netcdf_default_fill_fixtures.py`, provenance in
//! `tests/fixtures/NOTICE.md`), over the committed #2612 fixture of
//! `fieldglass-netcdf`. The inputs are embedded with `include_bytes!`, so
//! the `wasm32-wasip1` run reads no file.
#![cfg(all(feature = "zarr", feature = "netcdf", feature = "fetchplan"))]
// A region over a one-dimensional array is a slice of one range.
#![allow(clippy::single_range_in_vec_init)]

use std::ops::Range;

use fieldglass::Session;
use fieldglass::netcdf::{NetcdfArrays, NetcdfReader};
use fieldglass_core::array::{ArraySource, Group};
use fieldglass_fetchplan::{KerchunkObjects, KerchunkRefs};
use fieldglass_zarr::ZarrStore;

const NAME: &str = "netcdf4_unsigned_unwritten.nc";
const FILE: &[u8] =
    include_bytes!("../../fieldglass-netcdf/tests/fixtures/netcdf4_unsigned_unwritten.nc");
const REFS: &str =
    include_str!("fixtures/kerchunk_netcdf/netcdf4_unsigned_unwritten.nc.kerchunk.json");

/// The reference, with the file under the template's name.
fn objects() -> KerchunkObjects<Vec<u8>> {
    let refs = KerchunkRefs::parse(REFS).expect("the committed reference parses");
    let mut objects = KerchunkObjects::new(refs);
    objects.insert(NAME, FILE.to_vec());
    objects
}

fn direct() -> NetcdfArrays {
    NetcdfArrays::open(NetcdfReader::from_bytes(FILE.to_vec()).expect("opens")).expect("lists")
}

/// The root group's dimensions, by name, with their lengths.
fn dimensions(group: &Group) -> Vec<(String, u64)> {
    let mut dims: Vec<_> = group
        .dimensions
        .iter()
        .map(|d| (d.name.clone(), d.length))
        .collect();
    dims.sort();
    dims
}

/// Each array's axes, by name.
fn axes(group: &Group) -> Vec<(String, Vec<String>)> {
    let mut axes: Vec<_> = group
        .arrays
        .iter()
        .map(|a| (a.name.clone(), a.dimensions.clone()))
        .collect();
    axes.sort();
    axes
}

/// `array`'s whole extent, from its dimensions' lengths.
fn whole(group: &Group, array: &str) -> Vec<Range<u64>> {
    let description = group
        .arrays
        .iter()
        .find(|a| a.name == array)
        .unwrap_or_else(|| panic!("{array} is listed"));
    description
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
        .collect()
}

#[test]
fn a_reference_gives_a_short_variable_its_unlimited_dimensions_length() {
    let file = direct();
    let objects = objects();
    let store = ZarrStore::open(&objects).expect("the reference opens");

    // The file's own answer: `t` is 4 long, and `ur` and `w` are on it.
    assert!(dimensions(file.group()).contains(&("t".to_string(), 4)));
    assert_eq!(dimensions(store.group()), dimensions(file.group()));
    assert_eq!(axes(store.group()), axes(file.group()));
    assert!(
        dimensions(store.group())
            .iter()
            .all(|(name, _)| !name.starts_with("phony_dim_")),
        "{:?}",
        dimensions(store.group())
    );
    // `w`'s names are read: none of its group disagrees with them.
    assert_eq!(store.attributes_not_read("w"), None);
    assert_eq!(store.attributes_not_read("ur"), None);

    // Every array reads the same values both ways, raw and physical, but
    // for the default fill of a cell nobody wrote, which the reference reads
    // as data (the `fieldglass-zarr` crate docs, #2649): cell 3 of the
    // variables on `x`.
    for array in ["ub", "ui", "ul", "ur", "us", "w"] {
        let region = whole(file.group(), array);
        assert_eq!(whole(store.group(), array), region, "{array}");
        let (raw, physical) = if array == "ur" || array == "w" || array == "ub" {
            (
                file.read_region(array, &region).expect("reads"),
                file.read_region_physical(array, &region).expect("reads"),
            )
        } else {
            let first = [0..3];
            assert_eq!(
                store.read_region(array, &first).expect("reads"),
                file.read_region(array, &first).expect("reads"),
                "{array} raw"
            );
            continue;
        };
        assert_eq!(
            store.read_region(array, &region).expect("reads"),
            raw,
            "{array} raw"
        );
        assert_eq!(
            store.read_region_physical(array, &region).expect("reads"),
            physical,
            "{array} physical"
        );
    }

    // The two records `ur` was never written read as missing, alone and
    // beside the written ones, and no stored value is read past them.
    let past = [2..4];
    assert_eq!(store.read_region("ur", &past).expect("reads"), [None, None]);
    assert_eq!(
        store.read_region_physical("ur", &past).expect("reads"),
        [None, None]
    );
    assert_eq!(
        store.read_region_physical("ur", &[1..3]).expect("reads"),
        [Some(1.0), None]
    );
    assert_eq!(
        store.read_region_physical("ur", &[0..4]).expect("reads"),
        [Some(65535.0), Some(1.0), None, None]
    );
    // A record past the dimension is still past the array.
    assert!(store.read_region("ur", &[0..5]).is_err());
    // The objects a read of every record fetches are the one chunk the
    // reference holds, and those past it none.
    let keys = |region: &[Range<u64>]| -> Vec<String> {
        store
            .chunk_keys("ur", region)
            .expect("plans")
            .into_iter()
            .map(|(_, key)| key)
            .collect()
    };
    assert_eq!(keys(&[0..4]), ["ur/0"]);
    assert!(keys(&[2..4]).is_empty());
    assert!(store.chunk_keys("ur", &[0..5]).is_err());
}

/// A host's dimension list and each variable's axes agree too, so it offers
/// one slider for `t`.
#[test]
fn a_session_over_the_reference_lists_the_files_dimensions() {
    let file = Session::open(FILE.to_vec()).expect("opens");
    let reference = Session::open_store(objects()).expect("the reference opens");
    let dims = |session: &Session| {
        let mut dims: Vec<_> = session
            .dimensions()
            .into_iter()
            .map(|d| (d.name, d.length))
            .collect();
        dims.sort();
        dims
    };
    let variables = |session: &Session| {
        let mut vars: Vec<_> = session
            .variables()
            .into_iter()
            .map(|v| {
                (
                    v.name,
                    v.dims
                        .into_iter()
                        .map(|d| (d.name, d.length))
                        .collect::<Vec<_>>(),
                )
            })
            .collect();
        vars.sort();
        vars
    };
    assert_eq!(dims(&reference), dims(&file));
    assert_eq!(variables(&reference), variables(&file));
    assert!(dims(&reference).contains(&("t".to_string(), 4)));
}

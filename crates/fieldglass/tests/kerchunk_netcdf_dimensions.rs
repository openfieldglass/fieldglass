//! A kerchunk reference names the dimensions a direct read of its file
//! names, and gives them the same lengths (#2746).
//!
//! kerchunk 0.2.10 names an axis with no HDF5 dimension scale
//! `phony_dim_{axis index}` and drops every attribute that says whether an
//! axis has one. So in `no_dimension_scales.h5`, `a` (3 x 4), `b` (6) and
//! `c` (2 x 5) all name `phony_dim_0`, though no axis of one is an axis of
//! another. netCDF-C, and the direct read here, give each extent of the
//! group its own anonymous dimension, five of them. Over a reference, such
//! a name is read as no name, so the same five are invented the same way.
//!
//! In `short_time_coordinate.nc` the `time` coordinate is written for two
//! records of its unlimited dimension and `v` for four. kerchunk states
//! each at its own length. netCDF-C gives `time` four records, the last two
//! the fill, and keeps `v` on it. Over a reference a coordinate is as
//! free to be short as any other array on its dimension, so `time` reads
//! `[10, 20, missing, missing]`.
//!
//! Both references are kerchunk's own output
//! (`tools/build_kerchunk_phony_dims_fixtures.py`, provenance in
//! `tests/fixtures/NOTICE.md`), embedded with `include_bytes!` so the
//! `wasm32-wasip1` run reads no file.
#![cfg(all(feature = "zarr", feature = "netcdf", feature = "fetchplan"))]
// A region over a one-dimensional array is a slice of one range.
#![allow(clippy::single_range_in_vec_init)]

use std::ops::Range;

use fieldglass::Session;
use fieldglass::netcdf::{NetcdfArrays, NetcdfReader};
use fieldglass_core::array::{ArraySource, Group};
use fieldglass_fetchplan::{KerchunkObjects, KerchunkRefs};
use fieldglass_zarr::ZarrStore;

struct Case {
    name: &'static str,
    file: &'static [u8],
    refs: &'static str,
}

const NO_SCALES: Case = Case {
    name: "no_dimension_scales.h5",
    file: include_bytes!("fixtures/kerchunk_netcdf/no_dimension_scales.h5"),
    refs: include_str!("fixtures/kerchunk_netcdf/no_dimension_scales.h5.kerchunk.json"),
};

const SHORT_COORDINATE: Case = Case {
    name: "short_time_coordinate.nc",
    file: include_bytes!("fixtures/kerchunk_netcdf/short_time_coordinate.nc"),
    refs: include_str!("fixtures/kerchunk_netcdf/short_time_coordinate.nc.kerchunk.json"),
};

fn objects(case: &Case) -> KerchunkObjects<Vec<u8>> {
    let refs = KerchunkRefs::parse(case.refs).expect("the committed reference parses");
    let mut objects = KerchunkObjects::new(refs);
    objects.insert(case.name, case.file.to_vec());
    objects
}

fn direct(case: &Case) -> NetcdfArrays {
    NetcdfArrays::open(NetcdfReader::from_bytes(case.file.to_vec()).expect("opens")).expect("lists")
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

/// Every finding, as its rule and the variable it is about.
fn findings(source: &dyn ArraySource) -> Vec<(String, Option<String>)> {
    let mut found: Vec<_> = source
        .findings()
        .into_iter()
        .map(|f| (f.rule().id().to_string(), f.location().variable.clone()))
        .collect();
    found.sort();
    found
}

/// The arrays of a reference to a plain HDF5 file whose `fill_value` is
/// HDF5's default 0, each with a `zarr.reference.fill-value` finding
/// (#2777), a coordinate's included. No value of these fixtures is 0, so
/// none reads differently.
const DEFAULT_FILL: &str = "zarr.reference.fill-value";

/// A finding as [`findings`] lists it: its rule and its variable.
type Listed = (String, Option<String>);

/// [`findings`] but for those [`DEFAULT_FILL`] ones, and the arrays those
/// are about.
fn split_default_fill(source: &dyn ArraySource) -> (Vec<Listed>, Vec<Option<String>>) {
    let (fill, rest): (Vec<_>, Vec<_>) = findings(source)
        .into_iter()
        .partition(|(rule, _)| rule == DEFAULT_FILL);
    (rest, fill.into_iter().map(|(_, array)| array).collect())
}

/// `names`, as [`split_default_fill`] gives them.
fn named(names: &[&str]) -> Vec<Option<String>> {
    names.iter().map(|n| Some((*n).to_string())).collect()
}

/// The reference lists the file's dimensions, axes, shapes and values, raw
/// and physical, and no array's names are left unread.
fn reads_as_the_file(
    case: &Case,
    arrays: &[&str],
) -> (NetcdfArrays, ZarrStore<KerchunkObjects<Vec<u8>>>) {
    let file = direct(case);
    let store = ZarrStore::open(objects(case)).expect("the reference opens");
    let name = case.name;
    assert_eq!(
        dimensions(store.group()),
        dimensions(file.group()),
        "{name}"
    );
    assert_eq!(axes(store.group()), axes(file.group()), "{name}");
    let mut listed: Vec<_> = store.group().arrays.iter().map(|a| &a.name).collect();
    listed.sort();
    assert_eq!(listed, arrays, "{name}");
    for &array in arrays {
        let region = whole(file.group(), array);
        assert_eq!(whole(store.group(), array), region, "{name} {array}");
        assert_eq!(
            store.read_region(array, &region).expect("reads"),
            file.read_region(array, &region).expect("reads"),
            "{name} {array} raw"
        );
        assert_eq!(
            store.read_region_physical(array, &region).expect("reads"),
            file.read_region_physical(array, &region).expect("reads"),
            "{name} {array} physical"
        );
        assert_eq!(store.attributes_not_read(array), None, "{name} {array}");
    }
    (file, store)
}

#[test]
fn a_reference_without_dimension_scales_keeps_each_extent_its_own_axis() {
    let (file, store) = reads_as_the_file(&NO_SCALES, &["a", "b", "c"]);
    // The file's own answer, as netCDF-C names it: one anonymous dimension
    // per extent of the group.
    let phony = |n: u64, length: u64| (format!("phony_dim_{n}"), length);
    assert_eq!(
        dimensions(file.group()),
        [
            phony(0, 3),
            phony(1, 4),
            phony(2, 6),
            phony(3, 2),
            phony(4, 5)
        ]
    );
    // Nothing was repaired, so nothing is reported either way, but that
    // each array's fill is HDF5's default.
    let (rest, default_fill) = split_default_fill(&store);
    assert_eq!(rest, findings(&file));
    assert_eq!(default_fill, named(&["a", "b", "c"]));
    assert!(
        findings(&store)
            .iter()
            .all(|(rule, _)| rule != "zarr.dimension.length"),
        "{:?}",
        findings(&store)
    );
    // `a` is read at its own 3 x 4, not padded to `b`'s 6.
    assert_eq!(
        store.read_region("a", &[0..3, 0..4]).expect("reads"),
        (1..=12).map(|v| Some(f64::from(v))).collect::<Vec<_>>()
    );
    assert!(store.read_region("a", &[0..6, 0..5]).is_err());
}

#[test]
fn a_reference_reads_a_short_coordinate_at_its_unlimited_dimensions_length() {
    let (file, store) = reads_as_the_file(&SHORT_COORDINATE, &["time", "v"]);
    assert_eq!(dimensions(file.group()), [("time".to_string(), 4)]);
    assert_eq!(
        axes(store.group()),
        [
            ("time".to_string(), vec!["time".to_string()]),
            ("v".to_string(), vec!["time".to_string()])
        ]
    );
    // The two records `time` was never written read as missing.
    assert_eq!(
        store.read_region_physical("time", &[0..4]).expect("reads"),
        [Some(10.0), Some(20.0), None, None]
    );
    // The reference names the one repair the file read does not need: the
    // reference states `time` two long.
    let mut expected = findings(&file);
    expected.push((
        "zarr.dimension.length".to_string(),
        Some("time".to_string()),
    ));
    expected.sort();
    assert_eq!(findings(&store), expected);
    // Only the chunk the reference holds is fetched.
    let keys: Vec<String> = store
        .chunk_keys("time", &[0..4])
        .expect("plans")
        .into_iter()
        .map(|(_, key)| key)
        .collect();
    assert_eq!(keys, ["time/0"]);
}

/// A host's dimension list and each variable's axes agree too.
#[test]
fn a_session_over_either_reference_lists_the_files_dimensions() {
    for case in [
        &NO_SCALES,
        &SHORT_COORDINATE,
        &PHONY_NAMED,
        &SCALE_NAMED,
        &PHONY_UNLIMITED,
        &WHOLE_CHUNK,
        &LONG_PROOF,
        &NESTED,
        &NON_COORD,
    ] {
        let file = Session::open(case.file.to_vec()).expect("opens");
        let reference = Session::open_store(objects(case)).expect("the reference opens");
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
        assert_eq!(dims(&reference), dims(&file), "{}", case.name);
        assert_eq!(variables(&reference), variables(&file), "{}", case.name);
    }
}

const FIXED_SCALE: Case = Case {
    name: "fixed_scale_shorter.h5",
    file: include_bytes!("fixtures/kerchunk_netcdf/fixed_scale_shorter.h5"),
    refs: include_str!("fixtures/kerchunk_netcdf/fixed_scale_shorter.h5.kerchunk.json"),
};

/// The known difference: a dimension scale shorter than a variable on a
/// fixed dimension, which is not valid netCDF. The file read puts `d` on
/// an anonymous axis of its own length, with the #2412 note. kerchunk
/// records no maximum extent, so the reference reads `x` as an unlimited
/// dimension would be read: 5 long, the scale missing past its 3 values,
/// with a finding. Both read every value `d` holds.
#[test]
fn a_reference_reads_a_short_fixed_scale_as_an_unlimited_one() {
    let file = direct(&FIXED_SCALE);
    let store = ZarrStore::open(objects(&FIXED_SCALE)).expect("the reference opens");
    assert_eq!(
        dimensions(file.group()),
        [("phony_dim_1".to_string(), 5), ("x".to_string(), 3)]
    );
    assert!(file.attributes_not_read("d").is_some());
    assert_eq!(dimensions(store.group()), [("x".to_string(), 5)]);
    assert_eq!(store.attributes_not_read("d"), None);
    let values = |v: &[f64]| v.iter().map(|&v| Some(v)).collect::<Vec<_>>();
    let d = values(&[1.0, 2.0, 3.0, 4.0, 5.0]);
    assert_eq!(file.read_region("d", &[0..5]).expect("reads"), d);
    assert_eq!(store.read_region("d", &[0..5]).expect("reads"), d);
    assert_eq!(
        store.read_region("x", &[0..5]).expect("reads"),
        [Some(1.0), Some(2.0), Some(3.0), None, None]
    );
    let (rest, default_fill) = split_default_fill(&store);
    assert_eq!(
        rest,
        [("zarr.dimension.length".to_string(), Some("x".to_string()))]
    );
    // `x` is a coordinate, and listed too: its own read and its axis
    // values mask its zeros.
    assert_eq!(default_fill, named(&["d", "x"]));
}

const PHONY_NAMED: Case = Case {
    name: "phony_named_dims.nc",
    file: include_bytes!("fixtures/kerchunk_netcdf/phony_named_dims.nc"),
    refs: include_str!("fixtures/kerchunk_netcdf/phony_named_dims.nc.kerchunk.json"),
};

const SCALE_NAMED: Case = Case {
    name: "scale_named_phony.h5",
    file: include_bytes!("fixtures/kerchunk_netcdf/scale_named_phony.h5"),
    refs: include_str!("fixtures/kerchunk_netcdf/scale_named_phony.h5.kerchunk.json"),
};

/// A file can name a real dimension `phony_dim_N`, as netCDF-C, nccopy and
/// xarray do when they convert an HDF5 file with no dimension scales.
/// `s` names `phony_dim_1` on its axis 0, which kerchunk never writes, so
/// `a`'s `phony_dim_1` is that dimension and the two share it, as in the
/// file.
#[test]
fn a_reference_keeps_a_real_dimension_named_phony_dim() {
    let (file, store) = reads_as_the_file(&PHONY_NAMED, &["a", "b", "s"]);
    let phony = |n: u64, length: u64| (format!("phony_dim_{n}"), length);
    assert_eq!(
        dimensions(file.group()),
        [phony(0, 3), phony(1, 4), phony(2, 6)]
    );
    assert_eq!(findings(&store), findings(&file));
}

/// A dimension scale named `phony_dim_0` is a real dimension, and keeps its
/// name and its coordinate values on `v`. `a`, with no scale, is named
/// `phony_dim_0` by kerchunk too, but at a length the scale does not have,
/// so it is a placeholder, read on an anonymous axis of its own, as in the
/// file.
#[test]
fn a_reference_keeps_a_dimension_scale_named_phony_dim() {
    let (file, store) = reads_as_the_file(&SCALE_NAMED, &["a", "phony_dim_0", "v"]);
    assert_eq!(
        axes(file.group()),
        [
            ("a".to_string(), vec!["phony_dim_1".to_string()]),
            ("phony_dim_0".to_string(), vec!["phony_dim_0".to_string()]),
            ("v".to_string(), vec!["phony_dim_0".to_string()]),
        ]
    );
    let (rest, default_fill) = split_default_fill(&store);
    assert_eq!(rest, findings(&file));
    // The scale `phony_dim_0` is a coordinate, and listed too.
    assert_eq!(default_fill, named(&["a", "phony_dim_0", "v"]));
    // `v`'s axis is the coordinate's, whose values both read.
    let values = [Some(10.0), Some(20.0), Some(30.0), Some(40.0)];
    assert_eq!(
        file.read_region("phony_dim_0", &[0..4]).expect("reads"),
        values
    );
    assert_eq!(
        store.read_region("phony_dim_0", &[0..4]).expect("reads"),
        values
    );
}

const PHONY_UNLIMITED: Case = Case {
    name: "phony_named_unlimited.nc",
    file: include_bytes!("fixtures/kerchunk_netcdf/phony_named_unlimited.nc"),
    refs: include_str!("fixtures/kerchunk_netcdf/phony_named_unlimited.nc.kerchunk.json"),
};

/// A real `phony_dim_1` that is unlimited: `s` states the name on its
/// axis 0, which proves it real at any length, so `a`'s axis of 4 records
/// keeps it. The dimension is 4, as in the file, and `s` reads missing past
/// its 2.
#[test]
fn a_reference_keeps_an_unlimited_dimension_named_phony_dim() {
    let (file, store) = reads_as_the_file(&PHONY_UNLIMITED, &["a", "s"]);
    let phony = |n: u64, length: u64| (format!("phony_dim_{n}"), length);
    assert_eq!(dimensions(file.group()), [phony(0, 3), phony(1, 4)]);
    assert_eq!(
        store.read_region_physical("s", &[0..4]).expect("reads"),
        [Some(1.0), Some(2.0), None, None]
    );
    let mut expected = findings(&file);
    expected.push(("zarr.dimension.length".to_string(), Some("s".to_string())));
    expected.sort();
    assert_eq!(findings(&store), expected);
}

const WHOLE_CHUNK: Case = Case {
    name: "phony_unlimited_whole_chunk.nc",
    file: include_bytes!("fixtures/kerchunk_netcdf/phony_unlimited_whole_chunk.nc"),
    refs: include_str!("fixtures/kerchunk_netcdf/phony_unlimited_whole_chunk.nc.kerchunk.json"),
};

const LONG_PROOF: Case = Case {
    name: "phony_unlimited_long_proof.nc",
    file: include_bytes!("fixtures/kerchunk_netcdf/phony_unlimited_long_proof.nc"),
    refs: include_str!("fixtures/kerchunk_netcdf/phony_unlimited_long_proof.nc.kerchunk.json"),
};

/// `s` states `phony_dim_1` on its axis 0, which kerchunk never writes, so
/// the name is the file's at any length, though no chunk shows the
/// dimension is unlimited: `s` holds 2 records in a chunk of 2 beside `a`'s
/// 4, and in the other file 4 in a chunk of 4 beside `a`'s 2. Either way
/// the two share `phony_dim_1`, 4 long, as in the file, and the shorter
/// reads missing past its records, with a finding.
#[test]
fn a_name_off_its_axis_proves_an_unlimited_phony_dim_at_any_length() {
    for (case, short) in [(&WHOLE_CHUNK, "s"), (&LONG_PROOF, "a")] {
        let (file, store) = reads_as_the_file(case, &["a", "s"]);
        let phony = |n: u64, length: u64| (format!("phony_dim_{n}"), length);
        assert_eq!(
            dimensions(file.group()),
            [phony(0, 3), phony(1, 4)],
            "{}",
            case.name
        );
        let mut expected = findings(&file);
        expected.push(("zarr.dimension.length".to_string(), Some(short.to_string())));
        expected.sort();
        assert_eq!(findings(&store), expected, "{}", case.name);
    }
}

const NESTED: Case = Case {
    name: "nested_group_dimensions.nc",
    file: include_bytes!("fixtures/kerchunk_netcdf/nested_group_dimensions.nc"),
    refs: include_str!("fixtures/kerchunk_netcdf/nested_group_dimensions.nc.kerchunk.json"),
};

/// Every dimension of the tree, path-qualified, with its length.
fn dimensions_qualified(group: &Group) -> Vec<(String, u64)> {
    let mut dims: Vec<_> = group
        .dimensions_qualified()
        .into_iter()
        .map(|(name, d)| (name, d.length))
        .collect();
    dims.sort();
    dims
}

/// Each drawable array's axes as a host reads them: path-qualified by the
/// group that declares each, with its length.
fn drawable_axes(group: &Group) -> Vec<(String, Vec<(String, u64)>)> {
    let mut axes: Vec<_> = fieldglass_core::cf::renderable_arrays(group)
        .into_iter()
        .map(|a| {
            let dims = a.dims.into_iter().map(|d| (d.name, d.length)).collect();
            (a.name, dims)
        })
        .collect();
    axes.sort();
    axes
}

/// kerchunk names an axis after the HDF5 path of the dimension scale
/// attached to it, so a variable of the group `g` on the root's `t` states
/// `t`, and one on `g`'s own `y` states `g/y`, as does `g/h/r` (#2751).
/// netCDF-C finds each in the nearest group that has it. Over the
/// reference the tree's dimensions are the file's four, `t` one dimension
/// shared by the root's `v` and `g/q`, and as long as the longest of them:
/// `g/q` and `g/h/r` hold 3 records, the root's `t` and `v` 2.
#[test]
fn a_reference_shares_an_enclosing_groups_dimension_with_a_subgroup() {
    let file = direct(&NESTED);
    let store = ZarrStore::open(objects(&NESTED)).expect("the reference opens");
    let dim = |name: &str, length: u64| (name.to_string(), length);
    assert_eq!(
        dimensions_qualified(file.group()),
        [dim("g/y", 2), dim("g/z", 4), dim("t", 3), dim("x", 3)]
    );
    assert_eq!(
        dimensions_qualified(store.group()),
        dimensions_qualified(file.group())
    );
    let axes = |list: &[(&str, u64)]| list.iter().map(|&(n, l)| dim(n, l)).collect::<Vec<_>>();
    assert_eq!(
        drawable_axes(file.group()),
        [
            ("g/h/r".to_string(), axes(&[("g/y", 2), ("t", 3)])),
            ("g/u".to_string(), axes(&[("g/z", 4), ("x", 3)])),
            ("g/w".to_string(), axes(&[("g/y", 2), ("x", 3)])),
            ("v".to_string(), axes(&[("t", 3), ("x", 3)])),
        ]
    );
    assert_eq!(drawable_axes(store.group()), drawable_axes(file.group()));
    // `g/q` is on the root's `t`, and `g/y` on its own group's `y`.
    assert_eq!(
        store.array("g/q").expect("listed").dimensions,
        ["t".to_string()]
    );
    assert_eq!(
        store.array("g/y").expect("listed").dimensions,
        ["y".to_string()]
    );
    let mut listed: Vec<_> = store
        .group()
        .arrays_qualified()
        .into_iter()
        .map(|(name, _)| name)
        .collect();
    listed.sort();
    assert_eq!(listed, ["g/h/r", "g/q", "g/u", "g/w", "g/y", "t", "v", "x"]);
    for array in &listed {
        let region = whole(file.group(), array);
        assert_eq!(
            store.read_region(array, &region).expect("reads"),
            file.read_region(array, &region).expect("reads"),
            "{array} raw"
        );
        assert_eq!(
            store.read_region_physical(array, &region).expect("reads"),
            file.read_region_physical(array, &region).expect("reads"),
            "{array} physical"
        );
        assert_eq!(store.attributes_not_read(array), None, "{array}");
    }
    // The root's `t` and `v` read missing past their 2 records, each with
    // the finding for its repair, which the file read does not need.
    assert_eq!(
        store.read_region_physical("t", &[0..3]).expect("reads"),
        [Some(10.0), Some(20.0), None]
    );
    let mut expected = findings(&file);
    for short in ["t", "v"] {
        expected.push(("zarr.dimension.length".to_string(), Some(short.to_string())));
    }
    expected.sort();
    assert_eq!(findings(&store), expected);
}

const NESTED_CHUNKED: Case = Case {
    name: "unlimited_nested_chunked.nc",
    file: include_bytes!("fixtures/kerchunk_netcdf/unlimited_nested_chunked.nc"),
    refs: include_str!("fixtures/kerchunk_netcdf/unlimited_nested_chunked.nc.kerchunk.json"),
};

const SIBLING_CHUNKED: Case = Case {
    name: "unlimited_sibling_chunked.nc",
    file: include_bytes!("fixtures/kerchunk_netcdf/unlimited_sibling_chunked.nc"),
    refs: include_str!("fixtures/kerchunk_netcdf/unlimited_sibling_chunked.nc.kerchunk.json"),
};

/// On the root's unlimited `t`, the root's `v` holds 2 records and a
/// variable of each of two other groups 3, and only `q`, one-dimensional at
/// netCDF-C's default chunk of 1,024 records, has a chunk longer than it.
/// netCDF-C reads every variable on the one `t` of 3 records, and so does
/// the reference: an axis that can grow on `t` in any group says the name
/// is an unlimited dimension's for every group, so `r`, chunked by one
/// record, is on it too, in `g/h` below `q`'s group or in `g2` beside it
/// (#2776). `v` reads missing past its 2 records, with the finding for the
/// repair.
#[test]
fn a_reference_shares_an_unlimited_dimension_one_variable_can_grow_on() {
    let dim = |name: &str, length: u64| (name.to_string(), length);
    for (case, q, r) in [
        (&NESTED_CHUNKED, "g/q", "g/h/r"),
        (&SIBLING_CHUNKED, "g1/q", "g2/r"),
    ] {
        let name = case.name;
        let file = direct(case);
        let store = ZarrStore::open(objects(case)).expect("the reference opens");
        assert_eq!(
            dimensions_qualified(file.group()),
            [dim("t", 3), dim("x", 3)],
            "{name}"
        );
        assert_eq!(
            dimensions_qualified(store.group()),
            dimensions_qualified(file.group()),
            "{name}"
        );
        let both = vec![dim("t", 3), dim("x", 3)];
        assert_eq!(
            drawable_axes(file.group()),
            [(r.to_string(), both.clone()), ("v".to_string(), both)],
            "{name}"
        );
        assert_eq!(
            drawable_axes(store.group()),
            drawable_axes(file.group()),
            "{name}"
        );
        for array in [q, r, "v"] {
            let region = whole(file.group(), array);
            assert_eq!(
                store.read_region_physical(array, &region).expect("reads"),
                file.read_region_physical(array, &region).expect("reads"),
                "{name} {array}"
            );
            assert_eq!(store.attributes_not_read(array), None, "{name} {array}");
        }
        let mut expected = findings(&file);
        expected.push(("zarr.dimension.length".to_string(), Some("v".to_string())));
        expected.sort();
        assert_eq!(findings(&store), expected, "{name}");
    }
}

const NON_COORD: Case = Case {
    name: "netcdf4_non_coord_named_dims.nc",
    file: include_bytes!("../../fieldglass-netcdf/tests/fixtures/netcdf4_non_coord_named_dims.nc"),
    refs: include_str!("fixtures/kerchunk_netcdf/netcdf4_non_coord_named_dims.nc.kerchunk.json"),
};

const NON_COORD_PREFIX: Case = Case {
    name: "hdf5_non_coord_prefix.h5",
    file: include_bytes!("../../fieldglass-netcdf/tests/fixtures/hdf5_non_coord_prefix.h5"),
    refs: include_str!("fixtures/kerchunk_netcdf/hdf5_non_coord_prefix.h5.kerchunk.json"),
};

/// Whether the arrays of `group` and of every group in it are listed in
/// the order of their names, as a store lists a group's arrays, a renamed
/// one by its new name.
fn in_name_order(group: &Group) -> bool {
    group
        .arrays
        .windows(2)
        .all(|pair| pair[0].name < pair[1].name)
        && group.groups.iter().all(in_name_order)
}

/// Every array of the tree, path-qualified, in order.
fn array_names(group: &Group) -> Vec<String> {
    let mut names: Vec<String> = group
        .arrays_qualified()
        .into_iter()
        .map(|(name, _)| name)
        .collect();
    names.sort();
    names
}

/// kerchunk keeps each HDF5 name, so the reference names `x(y, x)` by the
/// name netCDF-C stored it under, `_nc4_non_coord_x`, and `g/z(time, z)` as
/// `g/_nc4_non_coord_z` (#2768). Over the reference each is listed as the
/// file read lists it, as netCDF-C does, on the same axes and with the same
/// values, its chunks read from under the name kerchunk gave it. `v`'s
/// `coordinates` finds `x`, and the finding on `x`'s `missing_value` names
/// it.
#[test]
fn a_reference_lists_a_variable_named_like_a_dimension_as_the_file_does() {
    let file = direct(&NON_COORD);
    let store = ZarrStore::open(objects(&NON_COORD)).expect("the reference opens");
    let refs: serde_json::Value = serde_json::from_str(NON_COORD.refs).unwrap();
    assert!(refs["refs"].get("_nc4_non_coord_x/.zarray").is_some());
    assert!(refs["refs"].get("g/_nc4_non_coord_z/.zarray").is_some());
    assert_eq!(
        dimensions_qualified(store.group()),
        dimensions_qualified(file.group())
    );
    assert_eq!(drawable_axes(store.group()), drawable_axes(file.group()));
    let names: Vec<String> = array_names(store.group());
    assert!(in_name_order(store.group()), "{:?}", store.group().arrays);
    assert_eq!(names, ["g/z", "lat", "v", "x"]);
    for (array, region) in [
        ("x", vec![0..3, 0..4]),
        ("g/z", vec![0..2, 0..2]),
        ("v", vec![0..2, 0..3, 0..4]),
    ] {
        assert_eq!(
            store.read_region(array, &region).expect("reads"),
            file.read_region(array, &region).expect("reads"),
            "{array}"
        );
    }
    let keys: Vec<String> = store
        .chunk_keys("x", &[0..3, 0..4])
        .expect("plans")
        .into_iter()
        .map(|(_, key)| key)
        .collect();
    assert_eq!(keys, ["_nc4_non_coord_x/0.0"]);
    assert_eq!(
        fieldglass_core::cf::curvilinear_pair(store.group(), "v").map(|p| (p.lat, p.lon)),
        Some(("lat".to_string(), "x".to_string()))
    );
    let x_findings: Vec<_> = findings(&store)
        .into_iter()
        .filter(|(_, at)| at.as_deref() == Some("x"))
        .collect();
    assert!(!x_findings.is_empty(), "{:?}", findings(&store));
    assert!(
        findings(&store)
            .iter()
            .all(|(_, at)| !at.as_deref().unwrap_or("").contains("_nc4_non_coord_")),
        "{:?}",
        findings(&store)
    );
    // Nor does the text of any, the reference's fill findings among them.
    for finding in store.findings() {
        assert!(
            !finding.message().contains("_nc4_non_coord_"),
            "{}",
            finding.message()
        );
    }
}

/// The h5py file's names: the prefix comes off where the file read takes
/// it off, and `_nc4_non_coord_x` keeps its name beside the array `x`. A
/// group `w` does not keep `_nc4_non_coord_w` from `w`. The axes differ,
/// as a reference keeps no dimension scales (#2752), so only the names are
/// compared, and the names of the arrays each leaves out. No values are
/// read of `q`, stored with HDF5's scale-offset filter, which kerchunk
/// 0.2.10 does not write into the reference.
#[test]
fn a_reference_takes_the_prefix_off_where_the_file_read_does() {
    let file = direct(&NON_COORD_PREFIX);
    let store = ZarrStore::open(objects(&NON_COORD_PREFIX)).expect("the reference opens");
    assert_eq!(array_names(store.group()), array_names(file.group()));
    assert!(in_name_order(store.group()), "{:?}", store.group().arrays);
    assert_eq!(
        array_names(store.group()),
        [
            "_NC4_NON_COORD_u",
            "_nc4_non_coord_",
            "_nc4_non_coord_x",
            "q",
            "s",
            "t",
            "w",
            "x",
            "y"
        ]
    );
    assert!(store.group().groups.iter().any(|g| g.name == "w"));
    for (array, values) in [
        ("_nc4_non_coord_x", [11.0, 12.0, 13.0]),
        ("x", [1.0, 2.0, 3.0]),
        ("y", [31.0, 32.0, 33.0]),
    ] {
        let read = store.read_region(array, &[0..3]).expect("reads");
        assert_eq!(read, values.map(Some), "{array}");
    }
    let left_out =
        |l: Vec<fieldglass_core::array::LeftOut>| l.into_iter().map(|l| l.name).collect::<Vec<_>>();
    assert_eq!(left_out(store.left_out()), left_out(file.left_out()));
    assert_eq!(left_out(store.left_out()), ["r"]);
    // The reference's fill findings (#2777) name the renamed arrays by
    // their listed names, and each finding at a variable names it as the
    // store lists it.
    let fills: Vec<String> = findings(&store)
        .into_iter()
        .filter(|(rule, _)| rule == DEFAULT_FILL)
        .filter_map(|(_, at)| at)
        .collect();
    for name in ["s", "w", "y", "_nc4_non_coord_x"] {
        assert!(fills.iter().any(|at| at == name), "{name}: {fills:?}");
    }
    let mut known = array_names(store.group());
    known.extend(left_out(store.left_out()));
    for (rule, at) in findings(&store) {
        if let Some(at) = at {
            assert!(known.contains(&at), "{rule} at {at}, listed {known:?}");
        }
    }
}

/// A host's variable ids are the names netCDF-C lists, over the file and
/// over its reference alike: `g/z`, and `v`, which is placed on the 2-D
/// latitude and longitude its `coordinates` names, `x` among them, on its
/// `y` and `x` axes. The two coordinates are not drawn as variables.
#[test]
fn a_session_lists_the_variable_by_its_netcdf_name_and_places_by_it() {
    let file = Session::open(NON_COORD.file.to_vec()).expect("opens");
    let reference = Session::open_store(objects(&NON_COORD)).expect("the reference opens");
    for session in [&file, &reference] {
        let variables = session.variables();
        let mut names: Vec<&str> = variables.iter().map(|v| v.name.as_str()).collect();
        names.sort_unstable();
        assert_eq!(names, ["g/z", "v"]);
        let v = variables.iter().find(|v| v.name == "v").unwrap();
        assert_eq!((v.detected_y_dim, v.detected_x_dim), (Some(1), Some(2)));
    }
}

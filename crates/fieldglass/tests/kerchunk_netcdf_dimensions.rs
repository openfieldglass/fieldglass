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
        &SCALE_2D,
        &SCALE_2D_SQUARE,
        &SCALE_2D_IN_GROUP,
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

const SCALE_2D: Case = Case {
    name: "scale_2d_coordinates.nc",
    file: include_bytes!("fixtures/kerchunk_netcdf/scale_2d_coordinates.nc"),
    refs: include_str!("fixtures/kerchunk_netcdf/scale_2d_coordinates.nc.kerchunk.json"),
};

const SCALE_2D_SQUARE: Case = Case {
    name: "scale_2d_square.nc",
    file: include_bytes!("fixtures/kerchunk_netcdf/scale_2d_square.nc"),
    refs: include_str!("fixtures/kerchunk_netcdf/scale_2d_square.nc.kerchunk.json"),
};

const SCALE_2D_IN_GROUP: Case = Case {
    name: "scale_2d_in_group.nc",
    file: include_bytes!("fixtures/kerchunk_netcdf/scale_2d_in_group.nc"),
    refs: include_str!("fixtures/kerchunk_netcdf/scale_2d_in_group.nc.kerchunk.json"),
};

const STATION: Case = Case {
    name: "station_coordinate.nc",
    file: include_bytes!("fixtures/kerchunk_netcdf/station_coordinate.nc"),
    refs: include_str!("fixtures/kerchunk_netcdf/station_coordinate.nc.kerchunk.json"),
};

/// Each drawable array with the positions of its latitude and longitude
/// axes, as a host places it.
fn placement(group: &Group) -> Vec<(String, Option<usize>, Option<usize>)> {
    let mut placed: Vec<_> = fieldglass_core::cf::renderable_arrays(group)
        .into_iter()
        .map(|a| (a.name, a.detected_y_dim, a.detected_x_dim))
        .collect();
    placed.sort();
    placed
}

/// Each axis of `array`, path-qualified, on the dimension of the nearest
/// group that declares its name, with its length. A NetCDF-4 read names a
/// subgroup's dimension by its path (`g/lat`) and a Zarr store by its name
/// (`lat`); either is found so.
fn resolved_axes(group: &Group, array: &str) -> Vec<(String, u64)> {
    let description = group
        .array_qualified(array)
        .unwrap_or_else(|| panic!("{array} is listed"));
    let dims = group.dimensions_qualified();
    description
        .dimensions
        .iter()
        .map(|name| {
            let mut home = array.rsplit_once('/').map_or("", |(home, _)| home);
            loop {
                let path = if home.is_empty() {
                    name.clone()
                } else {
                    format!("{home}/{name}")
                };
                if let Some((path, d)) = dims.iter().find(|(p, _)| *p == path) {
                    break (path.clone(), d.length);
                }
                assert!(!home.is_empty(), "{name} is a dimension of {array}");
                home = home.rsplit_once('/').map_or("", |(home, _)| home);
            }
        })
        .collect()
}

/// `array`'s whole extent, path-qualified.
fn whole_qualified(group: &Group, array: &str) -> Vec<Range<u64>> {
    resolved_axes(group, array)
        .into_iter()
        .map(|(_, length)| 0..length)
        .collect()
}

/// Every array of the tree, path-qualified, with its axes as
/// [`resolved_axes`] names them.
fn axes_qualified(group: &Group) -> Vec<(String, Vec<String>)> {
    let mut axes: Vec<_> = group
        .arrays_qualified()
        .into_iter()
        .map(|(name, _)| {
            let axes = resolved_axes(group, &name)
                .into_iter()
                .map(|(n, _)| n)
                .collect();
            (name, axes)
        })
        .collect();
    axes.sort();
    axes
}

/// The rule of a later axis of a dimension scale named by length alone
/// (#2802).
const SCALE_AXIS: &str = "zarr.reference.scale-axis";

/// Each [`SCALE_AXIS`] finding of `source`, as the array it is about and
/// the dimension it says the axis was read on, `None` when unnamed.
fn scale_axis(source: &dyn ArraySource) -> Vec<(String, Option<String>)> {
    let mut found: Vec<_> = source
        .findings()
        .into_iter()
        .filter(|f| f.rule().id() == SCALE_AXIS)
        .map(|f| {
            let array = f.location().variable.clone().unwrap_or_default();
            (array, f.used().map(str::to_string))
        })
        .collect();
    found.sort();
    found
}

/// [`findings`] but for the [`DEFAULT_FILL`] and [`SCALE_AXIS`] ones.
fn other_findings(source: &dyn ArraySource) -> Vec<Listed> {
    split_default_fill(source)
        .0
        .into_iter()
        .filter(|(rule, _)| rule != SCALE_AXIS)
        .collect()
}

/// The reference reads a file with a coordinate variable of two dimensions
/// as the file reads: the same dimensions, axes, drawn arrays and their
/// placement, values and findings, and no array's names left unread. The
/// reference's own [`SCALE_AXIS`] findings are the caller's to check.
fn reads_a_scale_as_the_file(case: &Case) -> (NetcdfArrays, ZarrStore<KerchunkObjects<Vec<u8>>>) {
    let name = case.name;
    let file = direct(case);
    let store = ZarrStore::open(objects(case)).expect("the reference opens");
    assert_eq!(
        dimensions_qualified(store.group()),
        dimensions_qualified(file.group()),
        "{name}"
    );
    assert_eq!(
        axes_qualified(store.group()),
        axes_qualified(file.group()),
        "{name}"
    );
    assert_eq!(
        drawable_axes(store.group()),
        drawable_axes(file.group()),
        "{name}"
    );
    assert_eq!(placement(store.group()), placement(file.group()), "{name}");
    for (array, _) in axes_qualified(file.group()) {
        let region = whole_qualified(file.group(), &array);
        assert_eq!(
            store.read_region_physical(&array, &region).expect("reads"),
            file.read_region_physical(&array, &region).expect("reads"),
            "{name} {array}"
        );
        assert_eq!(store.attributes_not_read(&array), None, "{name} {array}");
    }
    assert_eq!(other_findings(&store), findings(&file), "{name}");
    (file, store)
}

/// netCDF-C writes `lat(lat, lon)` as a dimension scale of two axes, and
/// kerchunk names both after the scale, `["lat", "lat"]` (#2802). Over the
/// reference the second axis is on the group's one other dimension of its
/// length, `lon`, as `_Netcdf4Coordinates` names it in the file, where it
/// was on anonymous axes with a note. netCDF-C stores the longitude
/// `lon(lat, lon)` as `_nc4_non_coord_lon`.
#[test]
fn a_reference_puts_a_two_dimensional_scale_on_the_files_dimensions() {
    let (file, store) = reads_a_scale_as_the_file(&SCALE_2D);
    let dim = |name: &str, length: u64| (name.to_string(), length);
    assert_eq!(
        dimensions_qualified(file.group()),
        [dim("lat", 3), dim("lon", 4)]
    );
    assert_eq!(
        store.array("lat").expect("listed").dimensions,
        ["lat", "lon"]
    );
    assert_eq!(
        scale_axis(&store),
        [("lat".to_string(), Some("lon".to_string()))]
    );
}

/// At 3 x 3 the scale's second axis has the length of its first, and is on
/// `lon`, the one dimension of that length its first axis is not on. `v`
/// is placed through `lat` and `longitude`.
#[test]
fn a_reference_puts_a_square_scale_on_the_files_dimensions() {
    let (file, store) = reads_a_scale_as_the_file(&SCALE_2D_SQUARE);
    assert_eq!(
        store.array("lat").expect("listed").dimensions,
        ["lat", "lon"]
    );
    assert!(
        placement(file.group()).contains(&("v".to_string(), Some(0), Some(1))),
        "{:?}",
        placement(file.group())
    );
    assert_eq!(
        scale_axis(&store),
        [("lat".to_string(), Some("lon".to_string()))]
    );
}

/// A scale in a group, `g/lat(lat, lon)` on the root's `lon`: kerchunk
/// names it `["g/lat", "g/lat"]`, and its second axis is on the root's
/// `lon`, which `g/v` is on too.
#[test]
fn a_reference_puts_a_scale_in_a_group_on_an_enclosing_dimension() {
    let (_, store) = reads_a_scale_as_the_file(&SCALE_2D_IN_GROUP);
    let dim = |name: &str, length: u64| (name.to_string(), length);
    assert_eq!(
        dimensions_qualified(store.group()),
        [dim("g/lat", 3), dim("lon", 4)]
    );
    let axes = |list: &[(&str, u64)]| list.iter().map(|&(n, l)| dim(n, l)).collect::<Vec<_>>();
    assert!(
        drawable_axes(store.group())
            .contains(&("g/lat".to_string(), axes(&[("g/lat", 3), ("lon", 4)]))),
        "{:?}",
        drawable_axes(store.group())
    );
    assert_eq!(
        scale_axis(&store),
        [("g/lat".to_string(), Some("lon".to_string()))]
    );
}

/// A CF station coordinate `station(station, nv)`, with `station_bnds` on
/// `nv` too, reads as the file does. In the group `p` no variable but the
/// scale is on `nv`, and kerchunk writes nothing for a dimension with no
/// coordinate variable, so the reference has no trace of `nv`: the axis is
/// anonymous there, of its own length, where the file names it `nv`. The
/// scale's first axis keeps `station`, where before both were anonymous.
#[test]
fn a_reference_reads_a_station_coordinate_as_the_file() {
    let file = direct(&STATION);
    let store = ZarrStore::open(objects(&STATION)).expect("the reference opens");
    let axes = |source: &Group, array: &str| {
        axes_qualified(source)
            .into_iter()
            .find(|(name, _)| name == array)
            .map(|(_, axes)| axes)
    };
    for array in ["station", "station_bnds", "t"] {
        assert_eq!(
            axes(store.group(), array),
            axes(file.group(), array),
            "{array}"
        );
    }
    assert_eq!(
        axes(store.group(), "station"),
        Some(vec!["station".to_string(), "nv".to_string()])
    );
    assert_eq!(
        axes(file.group(), "p/station"),
        Some(vec!["p/station".to_string(), "p/nv".to_string()])
    );
    assert_eq!(
        axes(store.group(), "p/station"),
        Some(vec!["p/station".to_string(), "p/phony_dim_0".to_string()])
    );
    for (array, _) in axes_qualified(file.group()) {
        assert_eq!(store.attributes_not_read(&array), None, "{array}");
        let region = whole_qualified(file.group(), &array);
        assert_eq!(
            store.read_region_physical(&array, &region).expect("reads"),
            file.read_region_physical(&array, &region).expect("reads"),
            "{array}"
        );
    }
    assert_eq!(other_findings(&store), findings(&file));
    // `station`'s `nv` is named by length, as `station_bnds` is on it, and
    // `p/station`'s is left unnamed; each is said.
    assert_eq!(
        scale_axis(&store),
        [
            ("p/station".to_string(), Some("p/phony_dim_0".to_string())),
            ("station".to_string(), Some("nv".to_string()))
        ]
    );
}

const GUESS_STATION: Case = Case {
    name: "scale_guess_station.nc",
    file: include_bytes!("fixtures/kerchunk_netcdf/scale_guess_station.nc"),
    refs: include_str!("fixtures/kerchunk_netcdf/scale_guess_station.nc.kerchunk.json"),
};

const GUESS_LEVEL: Case = Case {
    name: "scale_guess_level.nc",
    file: include_bytes!("fixtures/kerchunk_netcdf/scale_guess_level.nc"),
    refs: include_str!("fixtures/kerchunk_netcdf/scale_guess_level.nc.kerchunk.json"),
};

const SQUARE_REPEAT: Case = Case {
    name: "scale_square_repeat.nc",
    file: include_bytes!("fixtures/kerchunk_netcdf/scale_square_repeat.nc"),
    refs: include_str!("fixtures/kerchunk_netcdf/scale_square_repeat.nc.kerchunk.json"),
};

/// The axes `array` is on in `source`, path-qualified.
fn axes_of(source: &dyn ArraySource, array: &str) -> Vec<String> {
    resolved_axes(source.group(), array)
        .into_iter()
        .map(|(name, _)| name)
        .collect()
}

/// Where the reference cannot tell which dimension the file means, the
/// axis is read on the one of its length all the same, and a
/// [`SCALE_AXIS`] finding says it was chosen by length alone (#2802):
///
/// * `station(station, nv)`, nothing but the scale on `nv`, beside
///   `time_bnds(time, bnds)` with `bnds` 2 long too: read on `bnds`;
/// * `lat(lat, lon)`, nothing but the scale on `lon`, beside `level` of 4:
///   read on `level`;
/// * `t(t, t)`, a coordinate that names its own dimension twice, beside `x`
///   of 3: read on `x`. kerchunk writes it as it writes `lat(lat, lon)`.
///
/// Each value reads as in the file, and the file lists no such finding.
#[test]
fn a_scale_axis_chosen_by_length_alone_is_reported() {
    for (case, array, file_axes, read) in [
        (&GUESS_STATION, "station", ["station", "nv"], "bnds"),
        (&GUESS_LEVEL, "lat", ["lat", "lon"], "level"),
        (&SQUARE_REPEAT, "t", ["t", "t"], "x"),
    ] {
        let name = case.name;
        let file = direct(case);
        let store = ZarrStore::open(objects(case)).expect("the reference opens");
        assert_eq!(axes_of(&file, array), file_axes, "{name}");
        assert_eq!(axes_of(&store, array), [file_axes[0], read], "{name}");
        assert_eq!(
            scale_axis(&store),
            [(array.to_string(), Some(read.to_string()))],
            "{name}"
        );
        assert!(scale_axis(&file).is_empty(), "{name}");
        let finding = store
            .findings()
            .into_iter()
            .find(|f| f.rule().id() == SCALE_AXIS)
            .expect("listed");
        assert_eq!(finding.found(), Some(array), "{name}");
        assert_eq!(
            finding.object(),
            Some(format!("{array}/.zattrs").as_str()),
            "{name}"
        );
        assert!(
            finding.message().contains("axis 1 of")
                && finding.message().contains("chosen by length alone"),
            "{name}: {}",
            finding.message()
        );
        assert_eq!(other_findings(&store), findings(&file), "{name}");
        for (array, _) in axes_qualified(file.group()) {
            let region = whole_qualified(file.group(), &array);
            assert_eq!(
                store.read_region_physical(&array, &region).expect("reads"),
                file.read_region_physical(&array, &region).expect("reads"),
                "{name} {array}"
            );
        }
    }
}

const CUBE: Case = Case {
    name: "scale_cube.nc",
    file: include_bytes!("fixtures/kerchunk_netcdf/scale_cube.nc"),
    refs: include_str!("fixtures/kerchunk_netcdf/scale_cube.nc.kerchunk.json"),
};

const TWO_FIT: Case = Case {
    name: "scale_two_fit.nc",
    file: include_bytes!("fixtures/kerchunk_netcdf/scale_two_fit.nc"),
    refs: include_str!("fixtures/kerchunk_netcdf/scale_two_fit.nc.kerchunk.json"),
};

/// Where more than one dimension has a later axis's length, the reference
/// cannot say which the file means, and the axis keeps the scale's own
/// name, as stated, with a [`SCALE_AXIS`] finding whose `used` is that
/// name (#2802):
///
/// * `t(t, y, x)`, all 3 long: read on `(t, t, t)`, the file on `(t, y, x)`;
/// * `lat(lat, lon)` of 3 x 3 beside `z` of 3: read on `(lat, lat)`, the
///   file on `(lat, lon)`.
///
/// Each value reads as in the file, and the file lists no such finding.
#[test]
fn a_scale_axis_kept_out_of_several_dimensions_is_reported() {
    for (case, array, file_axes, later) in [
        (&CUBE, "t", &["t", "y", "x"][..], 2),
        (&TWO_FIT, "lat", &["lat", "lon"][..], 1),
    ] {
        let name = case.name;
        let file = direct(case);
        let store = ZarrStore::open(objects(case)).expect("the reference opens");
        assert_eq!(axes_of(&file, array), file_axes, "{name}");
        assert_eq!(axes_of(&store, array), vec![array; later + 1], "{name}");
        assert_eq!(
            scale_axis(&store),
            vec![(array.to_string(), Some(array.to_string())); later],
            "{name}"
        );
        assert!(scale_axis(&file).is_empty(), "{name}");
        for finding in store
            .findings()
            .into_iter()
            .filter(|f| f.rule().id() == SCALE_AXIS)
        {
            assert_eq!(finding.found(), Some(array), "{name}");
            assert_eq!(
                finding.object(),
                Some(format!("{array}/.zattrs").as_str()),
                "{name}"
            );
            assert!(
                finding
                    .message()
                    .contains("more than one dimension of that length")
                    && finding.message().contains("keeps the array's own name"),
                "{name}: {}",
                finding.message()
            );
        }
        assert_eq!(other_findings(&store), findings(&file), "{name}");
        for (array, _) in axes_qualified(file.group()) {
            let region = whole_qualified(file.group(), &array);
            assert_eq!(
                store.read_region_physical(&array, &region).expect("reads"),
                file.read_region_physical(&array, &region).expect("reads"),
                "{name} {array}"
            );
        }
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

/// No dimension scales, and `_nc4_non_coord_z` (5), `a` (4) and `m` (6):
/// netCDF-C numbers the anonymous axes in the order of the HDF5 names
/// (#2833).
const NON_COORD_PHONY_ORDER: Case = Case {
    name: "non_coord_phony_order.h5",
    file: include_bytes!("fixtures/kerchunk_netcdf/non_coord_phony_order.h5"),
    refs: include_str!("fixtures/kerchunk_netcdf/non_coord_phony_order.h5.kerchunk.json"),
};

/// The coordinate scale `x`, never written, which kerchunk drops,
/// `_nc4_non_coord_x` on it and `v(y, x)` (#2833).
const NON_COORD_DROPPED: Case = Case {
    name: "non_coord_dropped_coordinate.h5",
    file: include_bytes!("fixtures/kerchunk_netcdf/non_coord_dropped_coordinate.h5"),
    refs: include_str!("fixtures/kerchunk_netcdf/non_coord_dropped_coordinate.h5.kerchunk.json"),
};

/// netCDF4-python's variables of a file `oracle.json` beside it: each with
/// its dimensions and values, in its order.
type OracleVariable = (String, Vec<String>, Vec<Option<f64>>);

fn oracle_variables(oracle: &str) -> Vec<OracleVariable> {
    let oracle: serde_json::Value = serde_json::from_str(oracle).expect("the oracle parses");
    oracle["variables"]
        .as_array()
        .expect("variables")
        .iter()
        .map(|v| {
            let dims = v["dimensions"].as_array().expect("dimensions");
            let values = v["values"].as_array().expect("values");
            (
                v["name"].as_str().expect("a name").to_string(),
                dims.iter()
                    .map(|d| d.as_str().unwrap().to_string())
                    .collect(),
                values.iter().map(serde_json::Value::as_f64).collect(),
            )
        })
        .collect()
}

/// The variables of each [`DEFAULT_FILL`] finding, in the order `source`
/// gives them.
fn fill_findings_in_order(source: &dyn ArraySource) -> Vec<String> {
    source
        .findings()
        .into_iter()
        .filter(|f| f.rule().id() == DEFAULT_FILL)
        .map(|f| f.location().variable.clone().unwrap_or_default())
        .collect()
}

/// A variable as [`session_view`] gives it.
type SessionRow = (String, Vec<(String, u64)>, String);

/// Each variable a `Session` lists, with its dimensions and lengths, and
/// where `place_slice` puts its last two axes, as the first and last
/// longitude and latitude, or the error.
fn session_view(session: &Session) -> Vec<SessionRow> {
    session
        .variables()
        .into_iter()
        .map(|v| {
            let dims: Vec<(String, u64)> =
                v.dims.iter().map(|d| (d.name.clone(), d.length)).collect();
            let rank = u32::try_from(dims.len()).unwrap();
            let placed = if rank >= 2 {
                match session.place_slice(v.index, rank - 2, rank - 1) {
                    Ok(p) => format!("{:?}", p.geometry()),
                    Err(e) => format!("error: {e}"),
                }
            } else {
                String::new()
            };
            (v.name, dims, placed)
        })
        .collect()
}

/// A renamed array keeps the anonymous dimension netCDF-C numbers it on
/// (#2833). netCDF-C numbers the anonymous axes in the order it reads the
/// datasets, the order of their HDF5 names, so `_nc4_non_coord_z` is first.
/// Over the reference the renamed `z` is listed in the order of its new
/// name, last, but keeps `phony_dim_0`, as the file and netCDF4-python
/// give it. Before, the reference put it on `phony_dim_2` and moved `a` and
/// `m` down one. The reference's fill findings come in the order the
/// arrays are listed.
#[test]
fn a_renamed_array_keeps_the_anonymous_dimension_netcdf_c_numbers_it_on() {
    let case = &NON_COORD_PHONY_ORDER;
    let (file, store) = reads_as_the_file(case, &["a", "m", "z"]);
    let oracle = oracle_variables(include_str!(
        "fixtures/kerchunk_netcdf/non_coord_phony_order.h5.oracle.json"
    ));
    let mut expected: Vec<(String, Vec<String>)> = oracle
        .iter()
        .map(|(name, dims, _)| (name.clone(), dims.clone()))
        .collect();
    expected.sort();
    assert_eq!(
        expected,
        [
            ("a".to_string(), vec!["phony_dim_1".to_string()]),
            ("m".to_string(), vec!["phony_dim_2".to_string()]),
            ("z".to_string(), vec!["phony_dim_0".to_string()]),
        ]
    );
    assert_eq!(axes(store.group()), expected);
    assert_eq!(axes(file.group()), expected);
    for (name, _, values) in &oracle {
        let region = whole(store.group(), name);
        assert_eq!(&store.read_region(name, &region).unwrap(), values, "{name}");
    }
    // The dimensions in the order netCDF-C numbers them.
    let listed: Vec<_> = store
        .group()
        .dimensions
        .iter()
        .map(|d| (d.name.as_str(), d.length))
        .collect();
    assert_eq!(
        listed,
        [("phony_dim_0", 5), ("phony_dim_1", 4), ("phony_dim_2", 6)]
    );
    assert!(in_name_order(store.group()), "{:?}", store.group().arrays);
    let names: Vec<_> = store
        .group()
        .arrays
        .iter()
        .map(|a| a.name.as_str())
        .collect();
    assert_eq!(names, ["a", "m", "z"]);
    // The reference's fill findings, one for each array, follow the listing.
    assert_eq!(fill_findings_in_order(&store), ["a", "m", "z"]);
    let (rest, _) = split_default_fill(&store);
    assert_eq!(rest, findings(&file));
    // A host sees the same arrays over the file and over the reference.
    let over_file = Session::open(case.file.to_vec()).expect("opens");
    let over_reference = Session::open_store(objects(case)).expect("the reference opens");
    assert_eq!(session_view(&over_reference), session_view(&over_file));
}

/// kerchunk 0.2.10 drops a dimension scale with no allocated chunk
/// (`kerchunk/hdf.py`: `if h5py.h5ds.is_scale(h5obj.id) and not cinfo:
/// return`), a coordinate variable among them, so the reference has no
/// array `x` where the file has the coordinate `x`, never written. The
/// array `_nc4_non_coord_x` on `x` keeps its name over the reference, as in
/// the file, where netCDF4-python lists the coordinate `x`, all zeros, and
/// the direct read keeps `_nc4_non_coord_x` beside it (#2833). netCDF-C
/// never stores an array whose first axis is on its own group's dimension
/// of its name under the prefix, as it is that dimension's coordinate
/// variable, so the reference cannot say `x` is free. Before, the reference
/// listed it as `x`, and it stood in for the coordinate: `v` was placed on
/// longitudes 7 to 9.
#[test]
fn a_reference_keeps_the_prefix_on_an_array_on_its_own_names_dimension() {
    let case = &NON_COORD_DROPPED;
    let file = direct(case);
    let store = ZarrStore::open(objects(case)).expect("the reference opens");
    let refs: serde_json::Value = serde_json::from_str(case.refs).unwrap();
    assert!(
        refs["refs"].get("x/.zarray").is_none(),
        "kerchunk dropped x"
    );
    let oracle = oracle_variables(include_str!(
        "fixtures/kerchunk_netcdf/non_coord_dropped_coordinate.h5.oracle.json"
    ));
    let x = oracle.iter().find(|(name, ..)| name == "x").unwrap();
    assert_eq!(x.2, [Some(0.0); 3]);
    assert_eq!(
        array_names(file.group()),
        ["_nc4_non_coord_x", "v", "x", "y"]
    );
    assert_eq!(array_names(store.group()), ["_nc4_non_coord_x", "v", "y"]);
    assert!(in_name_order(store.group()), "{:?}", store.group().arrays);
    assert_eq!(dimensions(store.group()), dimensions(file.group()));
    for (array, values) in [
        ("_nc4_non_coord_x", vec![Some(7.0), Some(8.0), Some(9.0)]),
        (
            "v",
            oracle.iter().find(|(n, ..)| n == "v").unwrap().2.clone(),
        ),
        ("y", vec![Some(10.0), Some(20.0)]),
    ] {
        let region = whole(file.group(), array);
        assert_eq!(whole(store.group(), array), region, "{array}");
        assert_eq!(
            store.read_region(array, &region).unwrap(),
            values,
            "{array}"
        );
        assert_eq!(file.read_region(array, &region).unwrap(), values, "{array}");
        let axes_of = |group: &Group| {
            group
                .arrays
                .iter()
                .find(|a| a.name == array)
                .map(|a| a.dimensions.clone())
        };
        assert_eq!(axes_of(store.group()), axes_of(file.group()), "{array}");
    }
    // The fill findings name the arrays as listed, in the listing's order.
    assert_eq!(
        fill_findings_in_order(&store),
        ["_nc4_non_coord_x", "v", "y"]
    );
    assert_eq!(split_default_fill(&store).0, findings(&file));
    // A host lists `v` over both. Over the file it is placed on the
    // coordinate `x`; over the reference `x` has no values, and no array
    // stands in for them.
    let over_file = Session::open(case.file.to_vec()).expect("opens");
    let over_reference = Session::open_store(objects(case)).expect("the reference opens");
    let (file_view, reference_view) = (session_view(&over_file), session_view(&over_reference));
    // Placed on the file's coordinate, all zeros; over the reference on
    // nothing, where it was placed on `_nc4_non_coord_x`'s 7 to 9.
    let geometry = |view: &[SessionRow]| view[0].2.clone();
    assert_eq!(
        geometry(&file_view),
        "LatLon(LatLonParams { ni: 3, nj: 2, lat_first: 10.0, lon_first: 0.0, lat_last: 20.0, \
         lon_last: 0.0 })"
    );
    assert!(
        geometry(&reference_view).starts_with("Unsupported"),
        "{reference_view:?}"
    );
    let names = |view: &[SessionRow]| {
        view.iter()
            .map(|(name, dims, _)| (name.clone(), dims.clone()))
            .collect::<Vec<_>>()
    };
    assert_eq!(names(&reference_view), names(&file_view));
    let v = over_reference
        .variables()
        .into_iter()
        .find(|v| v.name == "v")
        .expect("v");
    let lon = over_reference.axis_values(v.index, 1).expect("x");
    assert_eq!(lon.coordinates, None, "{lon:?}");
    let v_file = over_file
        .variables()
        .into_iter()
        .find(|v| v.name == "v")
        .unwrap();
    let lon_file = over_file.axis_values(v_file.index, 1).expect("x");
    assert_eq!(lon_file.coordinates, Some(vec![0.0; 3]));
    let lat = over_reference.axis_values(v.index, 0).expect("y");
    assert_eq!(lat.coordinates, Some(vec![10.0, 20.0]));
}

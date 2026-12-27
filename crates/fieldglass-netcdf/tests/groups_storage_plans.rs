//! The public answers #2059 added for a caller of this crate alone: a file's
//! groups with their own attributes, each variable's storage (maximum shape,
//! layout, chunk shape, filters), the decode index of a dataset the reader
//! leaves out, and the byte ranges a read fetches.
//!
//! `netcdf4_group_layouts.nc` is built by
//! `tools/build_netcdf4_group_layouts_fixture.py`, and its oracle
//! `netcdf4_group_layouts.nc.oracle.json` is read back with two libraries:
//! the groups' paths and attributes with netCDF4-python (`Group.path`,
//! `ncattrs`), and each dataset's maximum shape, layout, chunk shape, filters
//! and stored chunks with h5py (`maxshape`, `H5Pget_layout`,
//! `H5Pget_filter`, `H5Dget_chunk_info`, `H5Dget_offset`). The classic files'
//! global attribute names and unlimited axes are netCDF4-python's too.
//!
//! A fetch plan is checked against the read it plans: a
//! [`Recording`](fieldglass_core::testing::Recording) source logs the batch
//! the read prefetches and every range it reads, and the plan must be that
//! batch.

mod hdf5_support;

use std::collections::BTreeMap;
use std::ops::Range;

use fieldglass_core::testing::Recording;
use fieldglass_netcdf::array::AttributeValue;
use fieldglass_netcdf::{ByteRange, ByteSource, FieldglassError, NetcdfReader, StorageLayout};
use serde_json::Value;

const LAYOUTS: &[u8] = include_bytes!("fixtures/netcdf4_group_layouts.nc");
const ORACLE: &str = include_str!("fixtures/netcdf4_group_layouts.nc.oracle.json");
const ERSST_CDF1: &[u8] = include_bytes!("fixtures/ersst_v5_187001_cdf1.nc");
const RECORD_MIXED: &[u8] = include_bytes!("fixtures/record_mixed_cdf1.nc");
const UNSUPPORTED_TYPE: &[u8] = include_bytes!("fixtures/netcdf4_unsupported_type.nc");
const SCALE_OFFSET: &[u8] = include_bytes!("fixtures/hdf5_scale_offset_listing.h5");
const USERBLOCK: &[u8] = include_bytes!("fixtures/hdf5_userblock_latest.h5");
const GROUPED: &[u8] = include_bytes!("fixtures/netcdf4_grouped.nc");
const DEEP_CHAIN: &[u8] = include_bytes!("fixtures/hdf5_deep_group_chain.h5");
const PAST_NAME_CAP: &[u8] = include_bytes!("fixtures/hdf5_deep_group_chain_past_name_cap.h5");

fn oracle() -> Value {
    serde_json::from_str(ORACLE).expect("the oracle parses")
}

fn reader(bytes: &[u8]) -> NetcdfReader {
    NetcdfReader::from_bytes(bytes.to_vec()).expect("a NetCDF file")
}

/// A reader over a source that logs what is asked of it.
fn recorded(bytes: &[u8]) -> NetcdfReader<Recording<Vec<u8>>> {
    NetcdfReader::from_source(Recording::new(bytes.to_vec())).expect("a NetCDF file")
}

/// The decode index of the variable the view names `name`.
fn index_of<S: ByteSource>(reader: &NetcdfReader<S>, name: &str) -> usize {
    reader
        .view()
        .expect("the view resolves")
        .vars
        .iter()
        .find(|v| v.name() == name)
        .unwrap_or_else(|| panic!("no variable {name}"))
        .decode_index
}

/// An attribute as the oracle writes it: text, or every element as a number.
fn oracle_attribute(value: &Value) -> AttributeValue {
    match value {
        Value::String(text) => AttributeValue::Text(text.clone()),
        Value::Array(items) => {
            AttributeValue::Numbers(items.iter().map(|v| v.as_f64().unwrap()).collect())
        }
        other => panic!("an oracle attribute is text or numbers, not {other}"),
    }
}

// ---------------------------------------------------------------- groups ---

#[test]
fn the_groups_and_their_attributes_are_netcdf4_pythons() {
    let reader = reader(LAYOUTS);
    let groups = reader.groups().expect("the groups list");
    let oracle = oracle();
    let want: BTreeMap<&str, (&str, BTreeMap<String, AttributeValue>)> = oracle["groups"]
        .as_array()
        .unwrap()
        .iter()
        .map(|g| {
            let attributes = g["attributes"]
                .as_object()
                .unwrap()
                .iter()
                .map(|(k, v)| (k.clone(), oracle_attribute(v)))
                .collect();
            (
                g["path"].as_str().unwrap(),
                (g["name"].as_str().unwrap(), attributes),
            )
        })
        .collect();
    let got: BTreeMap<&str, (&str, BTreeMap<String, AttributeValue>)> = groups
        .iter()
        .map(|g| {
            let attributes = g
                .attributes()
                .iter()
                .map(|a| (a.name.clone(), a.value.clone()))
                .collect();
            (g.path(), (g.name(), attributes))
        })
        .collect();
    assert_eq!(got, want);
    // Root first, then depth first with each group's children in name order:
    // `/empty` sorts before `/forecast`, where netCDF4-python lists them in
    // the order they were made.
    let paths: Vec<&str> = groups.iter().map(|g| g.path()).collect();
    assert_eq!(
        paths,
        ["/", "/empty", "/forecast", "/forecast/surface"],
        "the walk order"
    );
    assert!(groups[0].is_root() && groups.iter().skip(1).all(|g| !g.is_root()));
    assert!(groups.iter().all(|g| g.attributes_not_read().is_none()));
    assert!(groups.iter().all(|g| g.unread_attribute_names().is_none()));
}

/// The root group is the view's globals, so the two answers cannot disagree,
/// and a sub-group's attributes are not among them.
#[test]
fn the_root_group_holds_the_global_attributes() {
    for bytes in [LAYOUTS, GROUPED, ERSST_CDF1] {
        let reader = reader(bytes);
        let groups = reader.groups().expect("the groups list");
        assert_eq!(
            groups[0].attributes(),
            reader.view().expect("the view").global_attrs.as_slice()
        );
    }
    let groups = reader(LAYOUTS).groups().unwrap();
    assert!(
        !groups[0]
            .attributes()
            .iter()
            .any(|a| a.name == "institution"),
        "/forecast's attribute is its own"
    );
}

/// A classic file is one root group, holding its global attributes in
/// declared order, as netCDF4-python lists them.
#[test]
fn a_classic_file_has_one_root_group() {
    let oracle = oracle();
    let want: Vec<&str> = oracle["classic"]["ersst_v5_187001_cdf1.nc"]["global_attributes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    let groups = reader(ERSST_CDF1).groups().expect("a classic file lists");
    assert_eq!(groups.len(), 1);
    assert_eq!((groups[0].path(), groups[0].name()), ("/", "/"));
    let got: Vec<&str> = groups[0]
        .attributes()
        .iter()
        .map(|a| a.name.as_str())
        .collect();
    assert_eq!(got, want);
    assert_eq!(want.len(), 38);
}

/// The groups in a file with nested variables but no group attributes: the
/// path the view qualifies each nested variable by is a listed group's.
#[test]
fn every_nested_variable_lives_in_a_listed_group() {
    let reader = reader(GROUPED);
    let groups = reader.groups().unwrap();
    let paths: Vec<&str> = groups.iter().map(|g| g.path()).collect();
    assert_eq!(paths, ["/", "/PRODUCT", "/PRODUCT/SUPPORT_DATA"]);
    for var in &reader.view().unwrap().vars {
        let parent = var.name().rsplit_once('/').map_or("/", |(p, _)| p);
        let parent = if parent.is_empty() { "/" } else { parent };
        assert!(paths.contains(&parent), "{}", var.name());
    }
}

/// A chain of 600 nested groups lists all of them, and a chain whose paths
/// pass the listing's 64 MiB of names is refused as too large, as its dataset
/// listing is.
#[test]
fn a_deep_chain_of_groups_lists_within_the_name_cap() {
    let groups = reader(DEEP_CHAIN).groups().expect("600 groups list");
    assert_eq!(groups.len(), 601, "the root and 600 nested groups");
    assert!(
        groups
            .windows(2)
            .all(|w| w[1].path().starts_with(w[0].path()))
    );

    let past = reader(PAST_NAME_CAP);
    assert!(
        past.hdf5_metadata().is_err(),
        "the dataset listing refuses it"
    );
    let err = past.groups().expect_err("past the name cap");
    assert!(
        matches!(
            err,
            FieldglassError::Array(fieldglass_core::array::ArrayError::ListingTooLarge { .. })
        ),
        "{err:?}"
    );
}

// --------------------------------------------------------------- storage ---

#[test]
fn every_datasets_storage_is_h5pys() {
    let reader = reader(LAYOUTS);
    let oracle = oracle();
    let datasets = oracle["datasets"].as_object().unwrap();
    let names = hdf5_support::dataset_names(&reader);
    assert_eq!(names.len(), datasets.len());
    let mut layouts = Vec::new();
    for (index, name) in names.iter().enumerate() {
        let want = &datasets[name.trim_start_matches('/')];
        let storage = reader.variable_storage(index).expect("storage");
        let shape: Vec<u64> = want["shape"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_u64().unwrap())
            .collect();
        let max_shape: Vec<Option<u64>> = want["max_shape"]
            .as_array()
            .unwrap()
            .iter()
            .map(Value::as_u64)
            .collect();
        assert_eq!(storage.shape(), shape, "{name}");
        assert_eq!(storage.max_shape(), max_shape, "{name}");
        assert_eq!(storage.layout().name(), want["layout"], "{name}");
        let chunk_shape: Option<Vec<u64>> = want["chunk_shape"]
            .as_array()
            .map(|c| c.iter().map(|v| v.as_u64().unwrap()).collect());
        assert_eq!(storage.chunk_shape(), chunk_shape.as_deref(), "{name}");
        let filters: Vec<(u64, &str, Vec<u64>)> = storage
            .filters()
            .iter()
            .map(|f| {
                (
                    u64::from(f.id()),
                    f.name(),
                    f.client_data().iter().map(|&v| u64::from(v)).collect(),
                )
            })
            .collect();
        let want_filters: Vec<(u64, &str, Vec<u64>)> = want["filters"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| {
                (
                    f["id"].as_u64().unwrap(),
                    f["name"].as_str().unwrap(),
                    f["client_data"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|v| v.as_u64().unwrap())
                        .collect(),
                )
            })
            .collect();
        assert_eq!(filters, want_filters, "{name}");
        layouts.push(storage.layout());
    }
    // Every NetCDF-4 layout is in the fixture.
    for layout in [
        StorageLayout::Contiguous,
        StorageLayout::Chunked,
        StorageLayout::Compact,
    ] {
        assert!(layouts.contains(&layout), "{layout:?}");
    }
}

/// A classic variable is contiguous, or interleaved by record with its
/// record axis the one unlimited axis, as netCDF4-python reports it.
#[test]
fn a_classic_variables_storage_marks_the_record_axis() {
    let reader = reader(RECORD_MIXED);
    let oracle = oracle();
    let vars = oracle["classic"]["record_mixed_cdf1.nc"]["variables"]
        .as_object()
        .unwrap();
    let view = reader.view().unwrap();
    assert_eq!(view.vars.len(), vars.len());
    let mut interleaved = 0;
    for var in &view.vars {
        let want = &vars[var.name()];
        let storage = reader.variable_storage(var.decode_index).unwrap();
        let shape: Vec<u64> = want["shape"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_u64().unwrap())
            .collect();
        let unlimited: Vec<bool> = want["unlimited"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_bool().unwrap())
            .collect();
        assert_eq!(storage.shape(), shape, "{}", var.name());
        let max_shape: Vec<Option<u64>> = shape
            .iter()
            .zip(&unlimited)
            .map(|(&n, &u)| (!u).then_some(n))
            .collect();
        assert_eq!(storage.max_shape(), max_shape, "{}", var.name());
        let layout = if unlimited.first() == Some(&true) {
            interleaved += 1;
            StorageLayout::Interleaved
        } else {
            StorageLayout::Contiguous
        };
        assert_eq!(storage.layout(), layout, "{}", var.name());
        assert_eq!(storage.chunk_shape(), None);
        assert!(storage.filters().is_empty());
    }
    assert_eq!(interleaved, 3, "label, a and b are record variables");
    assert!(reader.variable_storage(view.vars.len()).is_err());
}

// ---------------------------------------------- left-out datasets' index ---

/// A dataset left out for its datatype carries the index the reader takes
/// for it: its storage is netCDF4-python's, and a decode of it gives the
/// refusal it is listed with.
#[test]
fn a_left_out_dataset_carries_its_decode_index() {
    let reader = reader(UNSUPPORTED_TYPE);
    let meta = reader.hdf5_metadata().unwrap();
    let names: Vec<&str> = meta.unsupported.iter().map(|u| u.name.as_str()).collect();
    assert_eq!(names, ["station_info", "visits"]);
    for left_out in &meta.unsupported {
        assert!(
            meta.variables
                .iter()
                .all(|v| v.decode_index != left_out.decode_index)
        );
        // A decode, and every call that decodes the datatype, gives the
        // refusal it is listed with.
        match reader.decode_variable_raw(left_out.decode_index) {
            Err(e @ FieldglassError::UnsupportedSection(_)) => {
                assert_eq!(e.to_string(), left_out.reason);
            }
            other => panic!("{}: {other:?}", left_out.name),
        }
        assert!(reader.variable_shape(left_out.decode_index).is_err());
        assert!(reader.fetch_plan(left_out.decode_index).is_err());
        // Its storage needs no datatype. netCDF4-python: `station_info`
        // (compound) and `visits` (vlen) are both (3,) and contiguous.
        let storage = reader.variable_storage(left_out.decode_index).unwrap();
        assert_eq!(storage.shape(), [3], "{}", left_out.name);
        assert_eq!(storage.layout(), StorageLayout::Contiguous);
    }
    // h5py lists the datasets `station`, `station_info`, `temperature`,
    // `time`, `visits` in name order, the committed datatypes aside.
    let indices: Vec<usize> = meta.unsupported.iter().map(|u| u.decode_index).collect();
    assert_eq!(indices, [1, 4]);
}

/// A variable a read cannot decode for its filter carries its index too,
/// through the metadata's report and the view's alike.
#[test]
fn an_undecodable_variable_carries_its_decode_index() {
    let reader = reader(SCALE_OFFSET);
    let (meta, unread) = reader.hdf5_metadata_with_unread().unwrap();
    assert!(!unread.undecodable().is_empty());
    for u in unread.undecodable() {
        let var = meta
            .variables
            .iter()
            .find(|v| v.name == u.name)
            .expect("still listed");
        assert_eq!(u.decode_index, var.decode_index, "{}", u.name);
        let err = reader.decode_variable_raw(u.decode_index).unwrap_err();
        assert_eq!(err.to_string(), u.reason, "{}", u.name);
        // The filter the read refuses is in the variable's storage.
        let storage = reader.variable_storage(u.decode_index).unwrap();
        assert!(storage.filters().iter().any(|f| f.name() == "scaleoffset"));
    }
    // The view's report gives the same indices.
    let (_, from_view) = reader.view_with_unread().unwrap();
    assert_eq!(from_view.undecodable(), unread.undecodable());
}

// ------------------------------------------------------------ fetch plan ---

/// `bytes` opened over a recording source, the plan `plan` asks for, then
/// the read `read` makes: the batches it prefetched (empty ones dropped) and
/// the ranges it read after its batch.
fn plan_and_read(
    bytes: &[u8],
    plan: impl Fn(&NetcdfReader<Recording<Vec<u8>>>) -> Vec<ByteRange>,
    read: impl Fn(&NetcdfReader<Recording<Vec<u8>>>) -> Vec<Option<f64>>,
) -> (Vec<ByteRange>, Vec<Vec<ByteRange>>, Vec<ByteRange>) {
    let reader = recorded(bytes);
    let plan = plan(&reader);
    reader.source().clear();
    read(&reader);
    let batches = reader
        .source()
        .prefetches()
        .into_iter()
        .filter(|b| !b.is_empty())
        .collect();
    (plan, batches, reader.source().reads_after_batch())
}

/// The plan is the read's one batch, and the read reads nothing else.
fn assert_plan_is_the_read(
    what: &str,
    (plan, batches, reads): (Vec<ByteRange>, Vec<Vec<ByteRange>>, Vec<ByteRange>),
) {
    if plan.is_empty() {
        assert!(batches.is_empty(), "{what}: {batches:?}");
    } else {
        assert_eq!(batches, std::slice::from_ref(&plan), "{what}");
    }
    assert!(
        reads.iter().all(|r| plan.contains(r)),
        "{what}: read {reads:?} outside the plan {plan:?}"
    );
}

/// The stored chunks h5py reports for `name`, each as (origin, range).
fn oracle_chunks(name: &str) -> Vec<(Vec<u64>, ByteRange)> {
    oracle()["datasets"][name]["chunks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| {
            (
                c["offset"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|v| v.as_u64().unwrap())
                    .collect(),
                ByteRange::new(c["address"].as_u64().unwrap(), c["size"].as_u64().unwrap()),
            )
        })
        .collect()
}

/// The stored chunks of `chunks` a `region` of a dataset chunked by
/// `chunk_shape` overlaps, in address order, the order the read fetches.
fn overlapping(
    chunks: &[(Vec<u64>, ByteRange)],
    chunk_shape: &[u64],
    region: &[Range<u64>],
) -> Vec<ByteRange> {
    let mut out: Vec<ByteRange> = chunks
        .iter()
        .filter(|(origin, _)| {
            origin
                .iter()
                .zip(chunk_shape)
                .zip(region)
                .all(|((&o, &c), r)| o < r.end && o + c > r.start)
        })
        .map(|(_, range)| *range)
        .collect();
    out.sort_by_key(|r| r.start);
    out
}

#[test]
fn a_chunked_plan_is_h5pys_stored_chunks() {
    let index = index_of(&reader(LAYOUTS), "field");
    let chunks = oracle_chunks("field");
    assert_eq!(
        chunks.len(),
        6,
        "four chunks of the first step, two of the second"
    );
    let regions: [&[Range<u64>]; 4] = [
        &[0..2, 0..6, 0..8],
        // The second step's lower half was never written: nothing to fetch.
        &[1..2, 3..6, 0..8],
        &[1..2, 0..6, 4..8],
        &[0..1, 2..4, 3..5],
    ];
    for region in regions {
        let want = overlapping(&chunks, &[1, 3, 4], region);
        let got = reader(LAYOUTS)
            .region_fetch_plan(index, region)
            .expect("a plan");
        assert_eq!(got.ranges(), want, "{region:?}");
        assert_eq!(got.total_bytes(), want.iter().map(|r| r.len).sum::<u64>());
        assert_plan_is_the_read(
            &format!("field {region:?}"),
            plan_and_read(
                LAYOUTS,
                |r| r.region_fetch_plan(index, region).unwrap().into_ranges(),
                |r| r.decode_region_raw(index, region).unwrap(),
            ),
        );
    }
    let whole = reader(LAYOUTS).fetch_plan(index).unwrap();
    let mut all: Vec<ByteRange> = chunks.iter().map(|(_, r)| *r).collect();
    all.sort_by_key(|r| r.start);
    assert_eq!(whole.ranges(), all);
    assert!(
        reader(LAYOUTS)
            .region_fetch_plan(index, &[1..2, 3..6, 0..8])
            .unwrap()
            .is_empty()
    );
    assert_plan_is_the_read(
        "field whole",
        plan_and_read(
            LAYOUTS,
            |r| r.fetch_plan(index).unwrap().into_ranges(),
            |r| r.decode_variable_raw(index).unwrap(),
        ),
    );
}

#[test]
fn a_contiguous_plan_is_the_regions_runs_from_h5pys_offset() {
    let index = index_of(&reader(LAYOUTS), "contig");
    let address = oracle()["datasets"]["contig"]["address"].as_u64().unwrap();
    // `contig` is 6 x 8 doubles: rows 2 and 3, columns 1 and 2, are two runs.
    let region = [2..4, 1..3];
    let plan = reader(LAYOUTS).region_fetch_plan(index, &region).unwrap();
    assert_eq!(
        plan.ranges(),
        [
            ByteRange::new(address + (2 * 8 + 1) * 8, 16),
            ByteRange::new(address + (3 * 8 + 1) * 8, 16),
        ]
    );
    assert_eq!(
        reader(LAYOUTS).fetch_plan(index).unwrap().ranges(),
        [ByteRange::new(address, 384)]
    );
    assert_plan_is_the_read(
        "contig",
        plan_and_read(
            LAYOUTS,
            |r| r.region_fetch_plan(index, &region).unwrap().into_ranges(),
            |r| r.decode_region_raw(index, &region).unwrap(),
        ),
    );
}

/// A compact dataset is in its header, and storage nothing was written to
/// reads as fill: neither fetches a data byte.
#[test]
fn compact_and_unwritten_storage_fetch_nothing() {
    let reader = reader(LAYOUTS);
    let names = hdf5_support::dataset_names(&reader);
    for name in ["compact_flags", "x", "y"] {
        let index = names.iter().position(|n| n == name).unwrap();
        let plan = reader.fetch_plan(index).unwrap();
        assert!(plan.is_empty(), "{name}: {plan:?}");
        assert_eq!(plan.total_bytes(), 0);
        assert_plan_is_the_read(
            name,
            plan_and_read(
                LAYOUTS,
                |r| r.fetch_plan(index).unwrap().into_ranges(),
                |r| r.decode_variable_raw(index).unwrap(),
            ),
        );
    }
    let compact = names.iter().position(|n| n == "compact_flags").unwrap();
    assert_eq!(
        reader.decode_variable_raw(compact).unwrap(),
        [Some(1.0), Some(0.0), Some(1.0), Some(1.0)]
    );
}

/// A file with a userblock addresses everything from its superblock, and the
/// plan is in the file's offsets, as the read fetches them.
#[test]
fn a_plan_past_a_userblock_is_in_file_offsets() {
    let reader = reader(USERBLOCK);
    let index = (0..)
        .find(|&i| reader.fetch_plan(i).is_ok_and(|p| !p.is_empty()))
        .expect("a dataset with data");
    match reader.backing() {
        fieldglass_netcdf::NetcdfBacking::Hdf5(probe) => assert!(probe.base_address() > 0),
        _ => panic!("an HDF5 file"),
    }
    assert_plan_is_the_read(
        "userblock",
        plan_and_read(
            USERBLOCK,
            |r| r.fetch_plan(index).unwrap().into_ranges(),
            |r| r.decode_variable_raw(index).unwrap(),
        ),
    );
}

/// A classic record variable is one range per record, `recsize` apart; the
/// plan is the read's batch, whole and for a region.
#[test]
fn a_classic_plan_is_a_slab_per_record() {
    let reader = reader(RECORD_MIXED);
    let index = index_of(&reader, "a");
    let plan = reader.fetch_plan(index).unwrap();
    // netCDF4-python: `a` is (3, 3) over the unlimited `rec` axis.
    assert_eq!(plan.ranges().len(), 3);
    let stride = plan.ranges()[1].start - plan.ranges()[0].start;
    assert!(
        plan.ranges()
            .windows(2)
            .all(|w| w[1].start - w[0].start == stride)
    );
    assert!(plan.ranges().iter().all(|r| r.len == plan.ranges()[0].len));
    assert_plan_is_the_read(
        "classic a",
        plan_and_read(
            RECORD_MIXED,
            |r| r.fetch_plan(index).unwrap().into_ranges(),
            |r| r.decode_variable_raw(index).unwrap(),
        ),
    );
    let region = [1..3, 1..2];
    let plan = reader.region_fetch_plan(index, &region).unwrap();
    assert_eq!(plan.ranges().len(), 2, "one element in each of two records");
    assert_plan_is_the_read(
        "classic a region",
        plan_and_read(
            RECORD_MIXED,
            |r| r.region_fetch_plan(index, &region).unwrap().into_ranges(),
            |r| r.decode_region_raw(index, &region).unwrap(),
        ),
    );
}

/// A plan is refused where the read refuses before fetching.
// `[0..1]` is a region of one axis, not a mistyped array of its values.
#[allow(clippy::single_range_in_vec_init)]
#[test]
fn a_plan_is_refused_where_the_read_is() {
    let nc4 = reader(LAYOUTS);
    let field = index_of(&nc4, "field");
    assert!(nc4.region_fetch_plan(field, &[0..1]).is_err(), "wrong rank");
    assert!(
        nc4.region_fetch_plan(field, &[0..3, 0..6, 0..8]).is_err(),
        "past the shape"
    );
    assert!(nc4.fetch_plan(1 << 20).is_err(), "no such variable");
    let classic = reader(RECORD_MIXED);
    assert!(classic.fetch_plan(1 << 20).is_err());
    let label = index_of(&classic, "label");
    assert!(
        classic.fetch_plan(label).is_err(),
        "a char variable holds text"
    );
    assert!(classic.decode_variable_raw(label).is_err());

    // An unfiltered chunk past the end of the file. h5py: in
    // `hdf5_implicit_index.h5` the 4 x 4 float32 chunks of `implicit_partial`
    // (5 x 7) are stored at 2304, 2368, 2432 and 2496, 64 bytes each, and the
    // last ends the 2,560-byte file. Cut 32 bytes short, the plan of a read
    // that needs that chunk is refused, as the read is, before it fetches.
    let mut cut = include_bytes!("fixtures/hdf5_implicit_index.h5").to_vec();
    assert_eq!(cut.len(), 2560);
    cut.truncate(2528);
    let cut = recorded(&cut);
    let partial = index_of(&cut, "implicit_partial");
    let e = cut.fetch_plan(partial).expect_err("the last chunk is cut");
    assert_eq!(
        e.to_string(),
        "parse error: variable \"implicit_partial\": the 64 bytes of its chunk at offset 2496 \
         (from its data layout's address) run past the end of the 2528-byte file \
         (at variable \"implicit_partial\")"
    );
    cut.source().clear();
    let read = cut
        .decode_variable_raw(partial)
        .expect_err("so is its read");
    assert_eq!(read.to_string(), e.to_string());
    assert!(
        cut.source().prefetches().is_empty(),
        "refused before fetching"
    );
    // A region that leaves the last chunk out plans and reads.
    let first = cut.region_fetch_plan(partial, &[0..4, 0..4]).unwrap();
    assert_eq!(first.ranges(), [ByteRange::new(2304, 64)]);
    assert!(cut.decode_region_raw(partial, &[0..4, 0..4]).is_ok());
}

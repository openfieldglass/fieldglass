//! A caller's index, region or name that does not fit the file is refused as
//! the kind its sibling calls use, not as `Parse`, which says the file is
//! damaged (#2697): a variable index past the last is `OutOfRange`, as
//! `decode_variable_raw` refuses it; a region of the wrong rank `WrongRank`
//! and one past an axis `PointOutOfRange`, as a GeoTIFF or Zarr region read
//! refuses them; and a range that runs backward, on any axis, before the
//! rank or bounds are checked (#2748), the physical form of a dimension
//! with no variable `InvalidRequest`; a name the file does not hold
//! `NoSuchArray`.
//! Both backings are read, through the reader and through `ArraySource`.

// A region over a one-dimensional array is a slice of one range.
#![allow(clippy::single_range_in_vec_init)]

use std::ops::Range;

use fieldglass_core::FieldglassError;
use fieldglass_core::array::{ArrayError, ArraySource};
use fieldglass_netcdf::{NetcdfArrays, NetcdfReader};

const CLASSIC: &[u8] = include_bytes!("fixtures/ersst_v5_187001_cdf1.nc");
const NC4: &[u8] = include_bytes!("fixtures/netcdf4_dimscale.nc");
const PHONY: &[u8] = include_bytes!("fixtures/netcdf4_hdf5_dummy.nc");
const LEFT_OUT: &[u8] = include_bytes!("fixtures/netcdf4_unsupported_type.nc");
/// Index 0's shape reads, and its attribute storage is damaged (#2403).
const DAMAGED_ATTRIBUTES: &[u8] = include_bytes!("fixtures/hdf5_btree_in_two_roles.h5");

/// `err` is `InvalidRequest` saying `said`, and not a failure of the source.
fn refused(err: &FieldglassError, said: &str) {
    match err.kind() {
        FieldglassError::InvalidRequest { detail, .. } => {
            assert!(detail.contains(said), "{detail}");
        }
        other => panic!("not InvalidRequest: {other:?}"),
    }
    assert!(!err.is_source_failure(), "{err}");
}

/// `err` is `NoSuchArray` for `name`, and not a failure of the source.
fn no_such(err: &FieldglassError, name: &str) {
    match err.kind() {
        FieldglassError::NoSuchArray { name: asked, .. } => assert_eq!(asked, name),
        other => panic!("not NoSuchArray: {other:?}"),
    }
    assert!(!err.is_source_failure(), "{err}");
}

/// How many variables `reader` numbers, by the call that has always
/// refused the next one as `OutOfRange`.
fn variable_count(reader: &NetcdfReader<Vec<u8>>) -> usize {
    let count = (0..)
        .take_while(|&i| reader.variable_shape(i).is_ok())
        .count();
    assert!(matches!(
        reader.variable_shape(count),
        Err(FieldglassError::OutOfRange { .. })
    ));
    count
}

#[test]
fn a_physical_decode_past_the_last_variable_is_out_of_range() {
    for bytes in [CLASSIC, NC4, PHONY] {
        let reader = NetcdfReader::from_bytes(bytes.to_vec()).expect("parses");
        let count = variable_count(&reader);
        for index in [count, count + 5] {
            match reader.decode_variable_physical(index) {
                Err(FieldglassError::OutOfRange { index: i, bound }) => {
                    assert_eq!((i, bound), (index, count));
                }
                other => panic!("{index}: {other:?}"),
            }
        }
    }
}

/// A NetCDF-4 pure-dimension placeholder has a decode index and no variable,
/// so it has no physical form; its raw values are still read.
#[test]
fn the_physical_form_of_a_dimension_with_no_variable_is_the_callers() {
    let reader = NetcdfReader::from_bytes(PHONY.to_vec()).expect("parses");
    let view = reader.view().expect("view");
    let orphan = (0..variable_count(&reader))
        .find(|&i| view.var(i).is_none())
        .expect("the fixture has a dataset that is no variable");
    assert!(reader.decode_variable_raw(orphan).is_ok());
    refused(
        &reader.decode_variable_physical(orphan).unwrap_err(),
        &format!("decode index {orphan}"),
    );
}

/// A dataset the view left out, for its type or for damage, is no request of
/// the caller's: its physical decode and its read by name are refused as its
/// listing says, `Parse` for damage and `UnsupportedSection` for a type this
/// build does not read, as its raw decode is.
#[test]
fn a_dataset_left_out_is_refused_for_its_own_reason() {
    for (bytes, damaged) in [(LEFT_OUT, false), (DAMAGED_ATTRIBUTES, true)] {
        let reader = NetcdfReader::from_bytes(bytes.to_vec()).expect("parses");
        let view = reader.view().expect("view");
        assert!(!view.unsupported.is_empty());
        let arrays = NetcdfArrays::open(NetcdfReader::from_bytes(bytes.to_vec()).unwrap())
            .expect("the view resolves");
        let listed = arrays.left_out();
        for left_out in &view.unsupported {
            let index = left_out.decode_index;
            let raw = reader.decode_variable_raw(index).unwrap_err();
            let physical = reader.decode_variable_physical(index).unwrap_err();
            let entry = listed
                .iter()
                .find(|l| l.reason == left_out.reason)
                .expect("listed");
            let read = arrays.read_region(&entry.name, &[0..1]).unwrap_err();
            let plane = reader.coordinate_plane(&view, index).unwrap_err();
            for err in [&physical, &read, &plane] {
                if damaged {
                    assert!(matches!(err.kind(), FieldglassError::Parse(_)), "{err}");
                } else {
                    assert!(
                        matches!(err.kind(), FieldglassError::UnsupportedSection(_)),
                        "{err}"
                    );
                }
                assert_eq!(
                    std::mem::discriminant(err.kind()),
                    std::mem::discriminant(raw.kind()),
                    "{err} / {raw}"
                );
                assert!(err.to_string().contains("was left out"), "{err}");
            }
        }
        if damaged {
            // The repro: the shape reads, so only the listing tells.
            assert!(reader.variable_shape(0).is_ok());
        }
    }
}

/// The first variable of rank 2 or more, and its shape.
fn a_variable(reader: &NetcdfReader<Vec<u8>>) -> (usize, Vec<u64>) {
    (0..variable_count(reader))
        .map(|i| (i, reader.variable_shape(i).expect("shape")))
        .find(|(_, shape)| shape.len() >= 2 && shape.iter().all(|&n| n > 0))
        .expect("a variable of rank 2 or more")
}

/// Every region refusal, through both reader calls that take a region.
fn each_region_refusal(
    read: impl Fn(&[Range<u64>]) -> Result<(), FieldglassError>,
    shape: &[u64],
    what: &str,
) {
    let whole: Vec<Range<u64>> = shape.iter().map(|&n| 0..n).collect();
    read(&whole).unwrap_or_else(|e| panic!("{what}: the whole variable: {e}"));
    let rank = shape.len();
    // One range too many, and one too few.
    for region in [
        whole.iter().cloned().chain([0..1]).collect::<Vec<_>>(),
        whole[1..].to_vec(),
    ] {
        match read(&region).map_err(|e| e.into_parts().1) {
            Err(FieldglassError::Array(ArrayError::WrongRank { expected, found })) => {
                assert_eq!((expected, found), (rank, region.len()), "{what}");
            }
            other => panic!("{what}: {} ranges: {other:?}", region.len()),
        }
    }
    // Past the end of the last axis.
    let last = rank - 1;
    let mut past = whole.clone();
    past[last] = 0..shape[last] + 1;
    match read(&past).map_err(|e| e.into_parts().1) {
        Err(FieldglassError::Array(ArrayError::PointOutOfRange {
            axis,
            index,
            extent,
        })) => assert_eq!((axis, index, extent), (last, shape[last] + 1, shape[last])),
        other => panic!("{what}: past the end: {other:?}"),
    }
    // Backward, inside the axis, on the first axis and on the last (#2748),
    // and on the last after an empty first one.
    let mut first = whole.clone();
    first[0] = Range { start: 1, end: 0 };
    refused(
        &read(&first).unwrap_err(),
        "the range 1..0 on axis 0 runs backward",
    );
    let mut later = whole.clone();
    later[last] = Range { start: 1, end: 0 };
    refused(
        &read(&later).unwrap_err(),
        &format!("the range 1..0 on axis {last} runs backward"),
    );
    let mut after_empty = later.clone();
    after_empty[0] = 0..0;
    refused(
        &read(&after_empty).unwrap_err(),
        &format!("the range 1..0 on axis {last} runs backward"),
    );
    // Backward and past the end, refused as backward: the same answer the
    // Zarr and GeoTIFF readers give, whatever the shape.
    let mut both = whole.clone();
    both[last] = Range {
        start: shape[last] + 2,
        end: shape[last] + 1,
    };
    refused(
        &read(&both).unwrap_err(),
        &format!(
            "the range {}..{} on axis {last} runs backward",
            shape[last] + 2,
            shape[last] + 1
        ),
    );
    // A range that starts where it ends is empty, on any axis.
    for axis in [0, last] {
        let mut empty = whole.clone();
        empty[axis] = 1..1;
        read(&empty).unwrap_or_else(|e| panic!("{what}: empty on axis {axis}: {e}"));
    }
}

#[test]
fn a_region_that_does_not_fit_the_variable_is_refused_as_its_kind() {
    for bytes in [CLASSIC, NC4] {
        let reader = NetcdfReader::from_bytes(bytes.to_vec()).expect("parses");
        let (index, shape) = a_variable(&reader);
        each_region_refusal(
            |region| reader.decode_region_raw(index, region).map(drop),
            &shape,
            "decode_region_raw",
        );
        each_region_refusal(
            |region| reader.region_fetch_plan(index, region).map(drop),
            &shape,
            "region_fetch_plan",
        );
        let arrays = NetcdfArrays::open(NetcdfReader::from_bytes(bytes.to_vec()).unwrap())
            .expect("the view resolves");
        let name = arrays
            .view()
            .var(index)
            .expect("a variable")
            .array
            .name
            .clone();
        each_region_refusal(
            |region| arrays.read_region(&name, region).map(drop),
            &shape,
            "read_region",
        );
        each_region_refusal(
            |region| arrays.read_region_physical(&name, region).map(drop),
            &shape,
            "read_region_physical",
        );
    }
}

#[test]
fn a_name_the_file_does_not_hold_is_the_callers() {
    for bytes in [CLASSIC, NC4] {
        let arrays = NetcdfArrays::open(NetcdfReader::from_bytes(bytes.to_vec()).unwrap())
            .expect("the view resolves");
        no_such(
            &arrays.read_region("nothing", &[0..1]).unwrap_err(),
            "nothing",
        );
        no_such(
            &arrays.read_region_physical("nothing", &[0..1]).unwrap_err(),
            "nothing",
        );
    }
}

/// `decode_plane` checks its axes as `extract_plane` does.
#[test]
fn a_plane_of_axes_that_do_not_fit_is_refused_as_its_kind() {
    let reader = NetcdfReader::from_bytes(CLASSIC.to_vec()).expect("parses");
    let view = reader.view().expect("view");
    let (index, shape) = a_variable(&reader);
    let var = view.var(index).expect("a variable");
    let rank = shape.len();
    let fixed = vec![0; rank];
    assert!(reader.decode_plane(var, rank - 2, rank - 1, &fixed).is_ok());
    assert!(matches!(
        reader.decode_plane(var, rank - 2, rank, &fixed),
        Err(FieldglassError::OutOfRange { index, bound }) if (index, bound) == (rank, rank)
    ));
    refused(
        &reader
            .decode_plane(var, rank - 1, rank - 1, &fixed)
            .unwrap_err(),
        "both dimension",
    );
    assert!(matches!(
        reader.decode_plane(var, rank - 2, rank - 1, &fixed[1..]),
        Err(FieldglassError::Array(ArrayError::WrongRank { .. }))
    ));
}

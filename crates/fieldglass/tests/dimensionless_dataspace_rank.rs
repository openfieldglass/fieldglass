//! A scalar or null HDF5 dataspace that states a rank above 0 is damage
//! (#2323), wherever the dataspace is: a dataset's, a dimension scale's, or
//! an attribute's.
//!
//! HDF5 file format specification 4.0, IV.A.3.b "The Dataspace Message",
//! version 2: a scalar dataspace is "a single, dimensionless element", a null
//! one has "no elements", and only a simple one has "a rank > 0". Version 1
//! has no class byte and takes the class from the rank, so only version 2
//! can state both. Which of the two bytes is wrong cannot be told, and they
//! read as different shapes, so nothing is repaired.
//!
//! Each file here is `hdf5_no_userblock_earliest.h5` with one version-1
//! dataspace rewritten as version 2 of a chosen class, its rank, flags,
//! dimensions and maximum dimensions kept (`rewritten`). The oracle is
//! libhdf5 2.0.0 through h5py 3.16.0, and netCDF4-python 1.7.4 (netCDF-C
//! 4.9.3 over libhdf5 1.14.6), on the same bytes:
//!
//! * rewritten as simple, every dataspace reads as before in both, which
//!   shows the rewrite keeps the shape;
//! * rewritten as scalar or null, h5py refuses to open the object with
//!   "invalid rank for scalar or NULL dataspace" (the dataset, or the
//!   attribute, or `v.dims` for a scale or a `DIMENSION_LIST`), and
//!   netCDF4-python refuses the whole file with "NetCDF: HDF error".
//!
//! On a dataset's dataspace the file fails to open, with the reason, as any
//! other damage to a dataset's dataspace or datatype does. Before #2323 the
//! reader read `v`'s scalar dataspace stating rank 2 onto two axes, and left
//! `v` out as an unsupported null dataspace when it stated a null one. On an
//! attribute, only the attribute is left out, and the variable's note says
//! its record is damaged; before #2323 it was left out without a word. On a
//! `DIMENSION_LIST`, the variable is kept on anonymous axes with the note a
//! damaged list carries (#1695); before #2323 `v` was left out for a null
//! one.

use fieldglass::Session;

const EARLIEST: &[u8] =
    include_bytes!("../../fieldglass-netcdf/tests/fixtures/hdf5_no_userblock_earliest.h5");

/// Version-1 dataspaces in `EARLIEST`, each `(offset, size of its message)`:
/// `v`'s, rank 2, 4 x 5 with maximum dimensions.
const V_DATASPACE: (usize, usize) = (824, 40);
/// `y`'s, rank 1, 4 with maximum dimensions. `y` is a dimension scale.
const Y_DATASPACE: (usize, usize) = (1424, 24);
/// That of `v`'s `DIMENSION_LIST` attribute, rank 1, 2 with maximum
/// dimensions.
const DIMENSION_LIST_DATASPACE: (usize, usize) = (1752, 24);
/// That of `v`'s `units` attribute, scalar (rank 0), in the attribute's 8
/// bytes.
const UNITS_DATASPACE: usize = 1040;

const SCALAR: u8 = 0;
const SIMPLE: u8 = 1;
const NULL: u8 = 2;

/// `file` with the version-1 dataspace at `at` rewritten as version 2 of
/// `class`, its rank, flags and dimensions kept, zero-padded to its message's
/// `size`.
fn rewritten(mut file: Vec<u8>, (at, size): (usize, usize), class: u8) -> Vec<u8> {
    assert_eq!(file[at], 1, "a version-1 dataspace at {at}");
    assert_eq!(&file[at + 3..at + 8], &[0; 5], "its reserved bytes");
    let (rank, flags) = (file[at + 1], file[at + 2]);
    let fields = usize::from(rank) * if flags & 1 != 0 { 2 } else { 1 };
    let mut body = vec![2, rank, flags, class];
    body.extend_from_slice(&file[at + 8..at + 8 + 8 * fields]);
    body.resize(size, 0);
    file[at..at + size].copy_from_slice(&body);
    file
}

/// The dimensions of `name`, by name and length.
fn dims_of(session: &Session, name: &str) -> Vec<(String, u64)> {
    let v = session
        .variables()
        .into_iter()
        .find(|v| v.name == name)
        .unwrap_or_else(|| panic!("{name} is listed"));
    v.dims.into_iter().map(|d| (d.name, d.length)).collect()
}

fn owned(dims: &[(&str, u64)]) -> Vec<(String, u64)> {
    dims.iter().map(|(n, l)| (n.to_string(), *l)).collect()
}

/// Rewritten as simple, each dataspace reads as the fixture's does: the
/// rewrite the other tests make keeps the shape.
#[test]
fn a_dataspace_rewritten_as_simple_reads_as_before() {
    let whole = Session::open(EARLIEST.to_vec()).expect("the fixture opens");
    let mut file = EARLIEST.to_vec();
    for at in [V_DATASPACE, Y_DATASPACE, DIMENSION_LIST_DATASPACE] {
        file = rewritten(file, at, SIMPLE);
    }
    let session = Session::open(file).expect("the rewritten file opens");
    assert_eq!(
        format!("{:?}", session.variables()),
        format!("{:?}", whole.variables())
    );
    assert_eq!(dims_of(&session, "v"), owned(&[("y", 4), ("x", 5)]));
    assert_eq!(
        format!("{:?}", session.dimensions()),
        format!("{:?}", whole.dimensions())
    );
}

/// A dataset's scalar or null dataspace that states a rank fails the file,
/// with the reason, as other damage to a dataset's dataspace does. So it does
/// on the variable `v`, on the dimension scale `y`, and on `y` when it is a
/// scale declined as a variable for its type (#2273), whose dataspace is
/// read before its type.
#[test]
fn a_dataset_whose_dataspace_states_a_rank_it_cannot_have_fails_the_file() {
    // `y`'s datatype, class 1 and version 1, at 1456; as class 2 (time) the
    // build declines `y` for its type.
    let declined_y = || {
        let mut file = EARLIEST.to_vec();
        assert_eq!(file[1456], 0x11, "y's datatype");
        file[1456] = 0x12;
        file
    };
    let rows = [
        ("v", V_DATASPACE, 2, EARLIEST.to_vec()),
        ("y", Y_DATASPACE, 1, EARLIEST.to_vec()),
        ("y declined", Y_DATASPACE, 1, declined_y()),
    ];
    for (what, at, rank, file) in rows {
        for (class, name) in [(SCALAR, "scalar"), (NULL, "null")] {
            let err = Session::open(rewritten(file.clone(), at, class))
                .err()
                .unwrap_or_else(|| panic!("{what} {name}: the file opened"));
            // Damage, not something valid this build does not read.
            assert_eq!(err.code(), "decode", "{what} {name}: {err:?}");
            let text = err.message();
            assert!(
                text.contains(&format!(
                    "HDF5 {name} dataspace states rank {rank}; a scalar or null dataspace \
                     has no dimensions"
                )),
                "{what} {name}: {text}"
            );
        }
    }
}

/// The note on `v` when its `DIMENSION_LIST` is damaged (#1695).
const DAMAGED_LIST_NOTE: &str = "attribute \"DIMENSION_LIST\" not read: the file's record of \
    the variable's dimensions is damaged, so its axes are unnamed.";

/// A `DIMENSION_LIST` whose dataspace is scalar or null and states a rank is
/// a damaged list: `v` is kept on anonymous axes with the note that says so,
/// as a list damaged anywhere else is (#1695).
#[test]
fn a_dimension_list_whose_dataspace_states_a_rank_it_cannot_have_is_damaged() {
    for class in [SCALAR, NULL] {
        let session = Session::open(rewritten(
            EARLIEST.to_vec(),
            DIMENSION_LIST_DATASPACE,
            class,
        ))
        .unwrap_or_else(|e| panic!("{class}: {e}"));
        let v = session
            .variables()
            .into_iter()
            .find(|v| v.name == "v")
            .unwrap_or_else(|| panic!("{class}: v is listed"));
        assert_eq!(
            v.attributes_not_read.as_deref(),
            Some(DAMAGED_LIST_NOTE),
            "{class}"
        );
        let dims: Vec<(String, u64)> = v.dims.into_iter().map(|d| (d.name, d.length)).collect();
        assert_eq!(
            dims,
            owned(&[("phony_dim_2", 4), ("phony_dim_3", 5)]),
            "{class}"
        );
        assert_eq!(v.units.as_deref(), Some("K"), "{class}");
        assert!(session.left_out().is_empty(), "{class}");
    }
}

/// An attribute whose dataspace is null and states a rank is left out, and
/// the variable's note names it as damaged. Before #2323 it was left out
/// without a word. The 8 bytes `units` gives its dataspace hold a version-2
/// header stating rank 1 and no dimension, which is damage before any
/// dimension is read.
#[test]
fn an_attribute_whose_dataspace_states_a_rank_it_cannot_have_is_named_as_damaged() {
    let mut file = EARLIEST.to_vec();
    let at = UNITS_DATASPACE;
    assert_eq!(
        &file[at..at + 8],
        &[1, 0, 0, 0, 0, 0, 0, 0],
        "units' dataspace"
    );
    file[at..at + 8].copy_from_slice(&[2, 1, 0, NULL, 0, 0, 0, 0]);
    let session = Session::open(file).expect("the file opens");
    let v = session
        .variables()
        .into_iter()
        .find(|v| v.name == "v")
        .expect("v is listed");
    assert_eq!(v.units, None);
    assert_eq!(
        v.attributes_not_read.as_deref(),
        Some(DAMAGED_SHAPE_NOTE),
        "{:?}",
        v.attributes_not_read
    );
    assert_eq!(dims_of(&session, "v"), owned(&[("y", 4), ("x", 5)]));
}

/// The note on `v` when `units`' dataspace is damaged.
const DAMAGED_SHAPE_NOTE: &str = "attribute \"units\" not read: the file's record of the \
    attribute's shape is damaged.";

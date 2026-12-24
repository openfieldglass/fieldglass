//! A NetCDF-4 dataset whose dataspace disagrees with the dimensions it is
//! paired with is never dropped from the listing or misread (#2412).
//!
//! Each file here is `hdf5_no_userblock_earliest.h5` with one byte or one
//! extent patched. `v` (4 x 5, on `y` and `x`) is the only variable with a
//! `DIMENSION_LIST`; `c` (6 x 8) has none and sits on anonymous axes; `x`
//! (5) and `y` (4) are its dimension scales. The oracle is h5py 3.16.0
//! (libhdf5 2.0.0) on the same bytes, recorded in the fixtures' NOTICE.md:
//!
//! * `v`'s rank set to 0 or 1, or `c`'s to 1: h5py opens the dataset, `v`
//!   as a scalar or as 4 values. Fieldglass lists it with the arrays no map
//!   is drawn from, for its rank, and `v` keeps the note that its
//!   `DIMENSION_LIST` was not read (#1695). This was already so: the issue's
//!   sweep did not look in [`Session::undrawable`].
//! * `x` or `y` made scalar: h5py reads it as one value and still names it
//!   a scale of `v`. A netCDF-4 dimension is one axis, and netCDF-C 4.9.3
//!   aborts reading this file. Fieldglass now lists the scalar as a variable
//!   and keeps `v` on anonymous axes with the note. Before, the scalar was a
//!   dimension of length 0, and `v` was listed as 4 x 0 or 0 x 5.
//! * `x` given length 3: h5py reads `v` as 4 x 5 and `x` as 3 values.
//!   Fieldglass now keeps `v` on anonymous axes with the note. Before, `v`
//!   was listed as 4 x 3 and a read of it returned 12 of its 20 values.
//!   netCDF-C reports `v` as 4 x 3 too, which its dataspace contradicts.

use fieldglass::{DecodeOptions, LeftOutCause, Selection, Session};

const EARLIEST: &[u8] =
    include_bytes!("../../fieldglass-netcdf/tests/fixtures/hdf5_no_userblock_earliest.h5");

/// The rank byte of each dataset's version-1 dataspace: `v`, `y`, `x`, `c`.
const V_RANK: usize = 825;
const Y_RANK: usize = 1425;
const X_RANK: usize = 6281;
const C_RANK: usize = 6705;
/// `x`'s current and maximum extent, 8 bytes each, after its dataspace's
/// 8-byte prefix at 6280.
const X_EXTENT: usize = 6288;
const X_MAX_EXTENT: usize = 6296;

/// The rank byte of each attribute's version-1 dataspace: `v`'s `scale`,
/// `units` and `DIMENSION_LIST`, `y`'s `CLASS`, `NAME` and
/// `REFERENCE_LIST`, and `x`'s `CLASS`, `NAME` and `REFERENCE_LIST`.
const ATTRIBUTE_RANKS: [usize; 9] = [993, 1041, 1753, 1561, 1617, 1961, 6417, 6473, 6641];

/// What `v`'s row says when its `DIMENSION_LIST` is not read for damage.
const DAMAGED_NOTE: &str = "attribute \"DIMENSION_LIST\" not read: the file's record of \
    the variable's dimensions is damaged, so its axes are unnamed.";

/// `EARLIEST` with the byte at `at` set to `value`, after checking what was
/// there, so a rebuilt fixture fails here rather than patching elsewhere.
fn with_byte(at: usize, was: u8, value: u8) -> Vec<u8> {
    let mut file = EARLIEST.to_vec();
    assert_eq!(file[at], was, "the fixture's byte at {at}");
    file[at] = value;
    file
}

/// `EARLIEST` with `x`'s current extent set to `length`, and its maximum to
/// `max` (`u64::MAX` is unlimited).
fn x_extent(length: u64, max: u64) -> Vec<u8> {
    let mut file = EARLIEST.to_vec();
    for at in [X_EXTENT, X_MAX_EXTENT] {
        assert_eq!(&file[at..at + 8], &5u64.to_le_bytes(), "x's extent at {at}");
    }
    file[X_EXTENT..X_EXTENT + 8].copy_from_slice(&length.to_le_bytes());
    file[X_MAX_EXTENT..X_MAX_EXTENT + 8].copy_from_slice(&max.to_le_bytes());
    file
}

/// The note the reader puts beside `name`, read through the umbrella's
/// array model, which keeps it for an array no map is drawn from too.
fn note_of(file: Vec<u8>, name: &str) -> Option<String> {
    use fieldglass_core::array::ArraySource;
    let reader = fieldglass::netcdf::NetcdfReader::from_bytes(file).expect("opens");
    let arrays = fieldglass::netcdf::NetcdfArrays::open(reader).expect("the view resolves");
    arrays.attributes_not_read(name)
}

/// `name`'s dimensions, by name and length, if it is a listed variable.
fn dims_of(session: &Session, name: &str) -> Option<Vec<(String, u64)>> {
    let v = session.variables().into_iter().find(|v| v.name == name)?;
    Some(v.dims.into_iter().map(|d| (d.name, d.length)).collect())
}

/// Why `name` is among the arrays no map is drawn from, if it is.
fn undrawable_cause(session: &Session, name: &str) -> Option<LeftOutCause> {
    session
        .undrawable()
        .into_iter()
        .find(|a| a.name == name)
        .map(|a| a.cause)
}

/// `v`'s values, as a whole-field decode gives them.
fn v_values(session: &Session) -> String {
    let v = session
        .variables()
        .into_iter()
        .find(|v| v.name == "v")
        .expect("v is listed");
    let field = session
        .decode_slice(v.index, 0, 1, &Selection::new(), &DecodeOptions::default())
        .expect("v decodes");
    format!("{:?}", field.values)
}

/// The three patches the issue names: `v`'s rank set to 0 or 1, and `c`'s
/// to 1. Each dataset is listed with the arrays no map is drawn from, for
/// its rank, and `v` keeps its note.
#[test]
fn a_dataset_whose_rank_disagrees_with_its_dimensions_is_listed_for_its_rank() {
    for rank in [0, 1] {
        let file = with_byte(V_RANK, 2, rank);
        let session = Session::open(file.clone()).expect("the file opens");
        assert_eq!(dims_of(&session, "v"), None, "rank {rank}");
        assert_eq!(
            undrawable_cause(&session, "v"),
            Some(LeftOutCause::TooFewDimensions {
                rank: u32::from(rank)
            }),
            "rank {rank}"
        );
        assert_eq!(
            note_of(file, "v").as_deref(),
            Some(DAMAGED_NOTE),
            "rank {rank}"
        );
        assert!(session.left_out().is_empty(), "rank {rank}");
    }

    // `c` has no `DIMENSION_LIST`, so there is no list to disagree with and
    // no note. Its rank-2 chunks refuse a read, as they refuse h5py's.
    let file = with_byte(C_RANK, 2, 1);
    let session = Session::open(file.clone()).expect("the file opens");
    assert_eq!(
        undrawable_cause(&session, "c"),
        Some(LeftOutCause::TooFewDimensions { rank: 1 })
    );
    assert_eq!(note_of(file, "c"), None);
    let whole = Session::open(EARLIEST.to_vec()).expect("the whole file opens");
    assert_eq!(dims_of(&session, "v"), dims_of(&whole, "v"));
}

/// A dataset marked a dimension scale that is not one axis is no dimension.
/// The variable naming it is kept on anonymous axes of its own extents, with
/// the note, and the scalar is listed as the variable it is.
#[test]
fn a_dimension_scale_of_another_rank_is_no_dimension() {
    let whole = Session::open(EARLIEST.to_vec()).expect("the whole file opens");
    for (at, scale) in [(X_RANK, "x"), (Y_RANK, "y")] {
        let file = with_byte(at, 1, 0);
        let session = Session::open(file.clone()).expect("the file opens");
        let dims = dims_of(&session, "v").expect("v is listed");
        let lengths: Vec<u64> = dims.iter().map(|(_, length)| *length).collect();
        assert_eq!(lengths, [4, 5], "{scale} scalar: {dims:?}");
        assert!(
            dims.iter().all(|(name, _)| name.starts_with("phony_dim_")),
            "{scale} scalar: {dims:?}"
        );
        assert_eq!(note_of(file, "v").as_deref(), Some(DAMAGED_NOTE));
        assert_eq!(v_values(&session), v_values(&whole), "{scale} scalar");
        assert_eq!(
            undrawable_cause(&session, scale),
            Some(LeftOutCause::TooFewDimensions { rank: 0 })
        );
        assert!(
            session.dimensions().iter().all(|d| d.name != scale),
            "{scale} scalar is no dimension"
        );
    }

    // `x` made 5 x 5: its dataspace keeps its 24 bytes with no maximum
    // extents. h5py opens it as a 5 x 5 scale of `v`; netCDF-C refuses the
    // file. It is listed as a variable of its own extents.
    let mut file = with_byte(X_RANK, 1, 2);
    assert_eq!(file[X_RANK + 1], 1, "x's dataspace flags");
    file[X_RANK + 1] = 0;
    let session = Session::open(file.clone()).expect("the file opens");
    let dims = dims_of(&session, "v").expect("v is listed");
    assert!(
        dims.iter().all(|(name, _)| name.starts_with("phony_dim_")),
        "x 5 x 5: {dims:?}"
    );
    assert_eq!(note_of(file, "v").as_deref(), Some(DAMAGED_NOTE));
    assert_eq!(v_values(&session), v_values(&whole), "x 5 x 5");
    assert!(session.dimensions().iter().all(|d| d.name != "x"));
    let x = dims_of(&session, "x").expect("x is listed");
    assert_eq!(x.iter().map(|(_, l)| *l).collect::<Vec<_>>(), [5, 5]);
}

/// A `DIMENSION_LIST` that names a dimension of fixed length on an axis of
/// another length is damaged: the variable is kept on anonymous axes of its
/// own extents, with the note, and every value is read. An unlimited
/// dimension may be longer than a variable written with fewer records, so
/// one that is keeps the variable on it.
#[test]
fn a_dimension_of_another_fixed_length_leaves_the_variable_on_its_own_extents() {
    let whole = Session::open(EARLIEST.to_vec()).expect("the whole file opens");
    for length in [3, 7] {
        let file = x_extent(length, length);
        let session = Session::open(file.clone()).expect("the file opens");
        let dims = dims_of(&session, "v").expect("v is listed");
        assert_eq!(
            dims,
            [
                ("phony_dim_2".to_string(), 4),
                ("phony_dim_3".to_string(), 5)
            ],
            "x of length {length}"
        );
        assert_eq!(note_of(file, "v").as_deref(), Some(DAMAGED_NOTE));
        assert_eq!(v_values(&session), v_values(&whole), "x of length {length}");
    }

    let session = Session::open(x_extent(7, u64::MAX)).expect("the file opens");
    assert_eq!(
        dims_of(&session, "v").expect("v is listed"),
        [("y".to_string(), 4), ("x".to_string(), 7)]
    );
}

/// Every rank, 0 to 255, in every dataspace of the file, datasets' and
/// attributes'. Each of `c`, `v`, `x` and `y` is named exactly once among
/// the variables, the arrays left out and the arrays no map is drawn from,
/// so none disappears. And `v`, when listed on `y` and `x`, has their 4 x 5,
/// its own extents.
#[test]
fn no_dataset_disappears_for_any_rank() {
    let mut cases = 0;
    for at in [V_RANK, Y_RANK, X_RANK, C_RANK]
        .into_iter()
        .chain(ATTRIBUTE_RANKS)
    {
        for rank in 0..=u8::MAX {
            if rank == EARLIEST[at] {
                continue;
            }
            let mut file = EARLIEST.to_vec();
            file[at] = rank;
            let Ok(session) = Session::open(file) else {
                continue;
            };
            cases += 1;
            let named: Vec<String> = session
                .variables()
                .into_iter()
                .map(|v| v.name)
                .chain(session.left_out().into_iter().map(|a| a.name))
                .chain(session.undrawable().into_iter().map(|a| a.name))
                .collect();
            for name in ["c", "v", "x", "y"] {
                let times = named.iter().filter(|n| *n == name).count();
                assert_eq!(times, 1, "{name} named {times} times, rank {rank} at {at}");
            }
            if let Some(dims) = dims_of(&session, "v")
                && dims.iter().any(|(name, _)| name == "x" || name == "y")
            {
                assert_eq!(
                    dims,
                    [("y".to_string(), 4), ("x".to_string(), 5)],
                    "rank {rank} at {at}"
                );
            }
        }
    }
    // Every patch opens: damage to one dataspace is kept to its object.
    assert_eq!(cases, 13 * 255);
}

//! A NetCDF-4 dataset whose dataspace disagrees with the dimensions it is
//! paired with is never dropped from the listing or misread (#2412).
//!
//! Each file here is `hdf5_no_userblock_earliest.h5` with one byte or one
//! extent patched. `v` (4 x 5, on `y` and `x`) is the only variable with a
//! `DIMENSION_LIST`; `c` (6 x 8) has none and sits on anonymous axes; `x`
//! (5) and `y` (4) are its dimension scales. The oracle is h5py 3.16.0
//! (libhdf5 2.0.0) on the same bytes, recorded in the fixtures' NOTICE.md:
//!
//! * `v`'s rank set to 0 or 1: h5py opens the dataset, as a scalar or as 4
//!   values. Fieldglass lists it with the arrays no map is drawn from, for
//!   its rank, and `v` keeps the note that its `DIMENSION_LIST` was not read
//!   (#1695). This was already so: the issue's sweep did not look in
//!   [`Session::undrawable`].
//! * `c`'s rank set to 1, against its rank-2 chunks: h5py opens `c`, and
//!   grows without bound reading it (killed at a 4 GB cap). Fieldglass leaves
//!   `c` out as damaged when the file is listed (#2403).
//! * `x` or `y` made scalar: h5py reads it as one value and still names it
//!   a scale of `v`. A scalar has no axis to be a dimension, and netCDF-C
//!   4.9.3 aborts reading this file. Fieldglass now lists the scalar as a
//!   variable and keeps `v` on anonymous axes with the damaged-list note.
//!   Before, the scalar was a dimension of length 0, and `v` was listed as
//!   4 x 0 or 0 x 5. A scale of rank 2 or more is still a dimension, the
//!   length of its first axis, as netCDF-C writes a coordinate variable of
//!   more than one dimension.
//! * `x` given length 3: h5py reads `v` as 4 x 5 and `x` as 3 values.
//!   Fieldglass now keeps `v` on anonymous axes with a note giving both
//!   lengths. Before, `v` was listed as 4 x 3 and a read of it returned 12
//!   of its 20 values. netCDF-C reports `v` as 4 x 3 too, which its
//!   dataspace contradicts.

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

/// The size of `x`'s contiguous storage, 8 bytes, in its version-3 data
/// layout message: 40, its five float64 values.
const X_STORAGE_SIZE: usize = 6370;

/// `EARLIEST` with `x`'s current extent set to `length`, and its maximum to
/// `max` (`u64::MAX` is unlimited). A length past 5 has its storage size
/// raised to hold it, so the layout holds `x` (#2403); the bytes past the
/// five values are whatever follows them in the file.
fn x_extent(length: u64, max: u64) -> Vec<u8> {
    let mut file = EARLIEST.to_vec();
    for at in [X_EXTENT, X_MAX_EXTENT] {
        assert_eq!(&file[at..at + 8], &5u64.to_le_bytes(), "x's extent at {at}");
    }
    file[X_EXTENT..X_EXTENT + 8].copy_from_slice(&length.to_le_bytes());
    file[X_MAX_EXTENT..X_MAX_EXTENT + 8].copy_from_slice(&max.to_le_bytes());
    assert_eq!(
        &file[X_STORAGE_SIZE..X_STORAGE_SIZE + 8],
        &40u64.to_le_bytes(),
        "x's storage size"
    );
    let size = (8 * length).max(40);
    file[X_STORAGE_SIZE..X_STORAGE_SIZE + 8].copy_from_slice(&size.to_le_bytes());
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

    // `c` of rank 1 disagrees with its rank-2 chunks, which is damage to the
    // one dataset: it is left out when the file is listed (#2403). Before, it
    // was listed for its rank and refused on read.
    let file = with_byte(C_RANK, 2, 1);
    let session = Session::open(file).expect("the file opens");
    assert_eq!(undrawable_cause(&session, "c"), None);
    let left_out = session.left_out();
    assert_eq!(left_out.len(), 1, "{left_out:?}");
    assert_eq!(left_out[0].name, "c");
    assert_eq!(left_out[0].cause, LeftOutCause::UnreadableMetadata);
    assert_eq!(
        left_out[0].reason,
        "parse error: chunk rank 2 disagrees with dataset rank 1"
    );
    let whole = Session::open(EARLIEST.to_vec()).expect("the whole file opens");
    assert_eq!(dims_of(&session, "v"), dims_of(&whole, "v"));
}

/// A scalar dataset marked a dimension scale is no dimension. The variable
/// naming it is kept on anonymous axes of its own extents, with the note,
/// and the scalar is listed as the variable it is. One of rank 2 is a
/// dimension, the length of its first axis.
#[test]
fn a_scalar_dimension_scale_is_no_dimension_and_a_2d_one_is() {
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

    // `x` made 5 x 1: its dataspace keeps its 24 bytes with no maximum
    // extents, the second dimension where the maximum was, and its 40 bytes
    // of storage hold it. h5py opens it as a 5 x 1 scale of `v`. The
    // dimension is its first axis, so `v` stays on `y` and `x`, as master
    // read it and as a netCDF-C coordinate such as `lat(lat, nv)` is read
    // (`netcdf4_multidim_coordinate.nc`). Made 5 x 5 instead, it needs 200
    // bytes of its 40 and is left out (`contiguous_storage_size.rs`).
    let mut file = with_byte(X_RANK, 1, 2);
    assert_eq!(file[X_RANK + 1], 1, "x's dataspace flags");
    file[X_RANK + 1] = 0;
    file[X_MAX_EXTENT..X_MAX_EXTENT + 8].copy_from_slice(&1u64.to_le_bytes());
    let session = Session::open(file.clone()).expect("the file opens");
    assert_eq!(
        dims_of(&session, "v").expect("v is listed"),
        [("y".to_string(), 4), ("x".to_string(), 5)]
    );
    assert_eq!(note_of(file, "v"), None);
    assert!(
        session
            .dimensions()
            .iter()
            .any(|d| d.name == "x" && d.length == 5)
    );
    // `x` itself is read on both its axes, the second anonymous: it has no
    // `_Netcdf4Coordinates` to name it.
    let x = dims_of(&session, "x").expect("x is listed");
    assert_eq!(x[0], ("x".to_string(), 5));
    assert!(x[1].0.starts_with("phony_dim_") && x[1].1 == 1, "{x:?}");
}

/// A `DIMENSION_LIST` that names a dimension of fixed length on an axis of
/// another length, valid HDF5 though not netCDF-4, keeps the variable on
/// anonymous axes of its own extents, with a note giving both lengths, and
/// every value is read. An unlimited
/// dimension may be longer than a variable written with fewer records, so
/// one that is keeps the variable on it.
#[test]
fn a_dimension_of_another_fixed_length_leaves_the_variable_on_its_own_extents() {
    let whole = Session::open(EARLIEST.to_vec()).expect("the whole file opens");
    for length in [1, 3, 7] {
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
        assert_eq!(
            note_of(file, "v"),
            Some(format!(
                "attribute \"DIMENSION_LIST\" not read: its dimension \"x\" has {length} \
                 {} but this axis has 5, so its axes are unnamed.",
                if length == 1 { "value" } else { "values" }
            ))
        );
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

/// A dimension of another length is held as the other refusals that are not
/// damage are, so a list damaged on another axis is still called damaged,
/// and it wins over a scale in a newer version, whichever axis comes first
/// (#2291).
#[test]
fn a_dimension_of_another_length_ranks_below_damage_and_above_a_newer_scale() {
    let v_note = |file: Vec<u8>| {
        let session = Session::open(file.clone()).expect("the file opens");
        let dims = dims_of(&session, "v").expect("v is listed");
        assert!(
            dims.iter().all(|(name, _)| name.starts_with("phony_dim_")),
            "{dims:?}"
        );
        note_of(file, "v")
    };
    // `x` (axis 1) of length 3, and `y` (axis 0) left out whole for its
    // datatype (at 1456) in version 6, a newer one.
    let mut file = x_extent(3, 3);
    assert_eq!(file[1456], 0x11, "y's datatype");
    file[1456] = 0x61;
    assert_eq!(
        v_note(file).as_deref(),
        Some(
            "attribute \"DIMENSION_LIST\" not read: its dimension \"x\" has 3 values but \
             this axis has 5, so its axes are unnamed."
        )
    );
    // `y` (axis 0) of length 3, its extent and maximum at 1432 and 1440, and
    // the list damaged on axis 1: its heap ID there, at 1792 in the list's
    // data, claims no references.
    let mut file = EARLIEST.to_vec();
    for (at, was, value) in [
        (1432, &4u64.to_le_bytes()[..], &3u64.to_le_bytes()[..]),
        (1440, &4u64.to_le_bytes()[..], &3u64.to_le_bytes()[..]),
        (1792, &1u32.to_le_bytes()[..], &0u32.to_le_bytes()[..]),
    ] {
        assert_eq!(
            &file[at..at + was.len()],
            was,
            "the fixture's bytes at {at}"
        );
        file[at..at + value.len()].copy_from_slice(value);
    }
    assert_eq!(v_note(file).as_deref(), Some(DAMAGED_NOTE));
}

/// netCDF-C writes a coordinate variable of two dimensions as a dimension
/// scale of rank 2: `char time(time, strlen)` and `lat(lat, nv)` in
/// `netcdf4_multidim_coordinate.nc` (netCDF4-python 1.7.4, netCDF-C 4.9.3).
/// Each is a dimension, the length of its first axis, and the variables on
/// it are read on it, as netCDF-C reads them: `v(time, lat, x)` is 3 x 3 x 5
/// and `w(lat, x)` 3 x 5.
#[test]
fn a_netcdf_c_coordinate_of_two_dimensions_is_its_first_axis() {
    const FILE: &[u8] =
        include_bytes!("../../fieldglass-netcdf/tests/fixtures/netcdf4_multidim_coordinate.nc");
    let session = Session::open(FILE.to_vec()).expect("the file opens");
    let owned = |dims: &[(&str, u64)]| -> Vec<(String, u64)> {
        dims.iter().map(|(n, l)| (n.to_string(), *l)).collect()
    };
    assert_eq!(
        dims_of(&session, "v"),
        Some(owned(&[("time", 3), ("lat", 3), ("x", 5)]))
    );
    assert_eq!(dims_of(&session, "w"), Some(owned(&[("lat", 3), ("x", 5)])));
    for name in ["v", "w"] {
        assert_eq!(note_of(FILE.to_vec(), name), None, "{name}");
    }
    let dimensions: Vec<(String, u64)> = session
        .dimensions()
        .into_iter()
        .map(|d| (d.name, d.length))
        .collect();
    for want in [("time", 3), ("lat", 3), ("x", 5)] {
        assert!(
            dimensions.contains(&(want.0.to_string(), want.1)),
            "{want:?} in {dimensions:?}"
        );
    }
    assert!(session.left_out().is_empty(), "{:?}", session.left_out());
    // The coordinates are read on every axis they have, as a read of them
    // refuses fewer: `lat` is a 3 x 2 field, `time` text.
    assert_eq!(
        dims_of(&session, "lat"),
        Some(owned(&[("lat", 3), ("nv", 2)]))
    );
    assert_eq!(view_dims(FILE, "time"), ["time", "strlen"]);
    for name in ["v", "w", "lat"] {
        let v = session
            .variables()
            .into_iter()
            .find(|v| v.name == name)
            .expect("listed");
        let selection = Selection::new();
        let selection = if name == "v" {
            selection.with_index("time", 1)
        } else {
            selection
        };
        let field = session
            .decode_slice(
                v.index,
                v.default_y_dim,
                v.default_x_dim,
                &selection,
                &DecodeOptions::default(),
            )
            .unwrap_or_else(|e| panic!("{name} decodes: {e}"));
        let first = match &field.values {
            fieldglass::Values::F32(values) => values[0],
            other => panic!("{other:?}"),
        };
        let want = match name {
            "v" => 15.0,
            "w" => 0.0,
            _ => -15.0,
        };
        assert_eq!(first, want, "{name}");
    }
}

/// `name`'s axes in the reader's own view, for a variable no map is drawn
/// from.
fn view_dims(file: &[u8], name: &str) -> Vec<String> {
    let reader = fieldglass::netcdf::NetcdfReader::from_bytes(file.to_vec()).expect("opens");
    let view = reader.view().expect("the view resolves");
    view.vars
        .into_iter()
        .find(|v| v.array.name == name)
        .unwrap_or_else(|| panic!("{name} in the view"))
        .array
        .dimensions
}

/// A coordinate of two dimensions whose `_Netcdf4Coordinates` does not name
/// its second axis keeps that axis, anonymous: `lat`'s second dimid is 9,
/// which no dimension carries, and `time`'s is 3, `nv`, of length 2 against
/// an axis of 4 (`netcdf4_multidim_coordinate_unnamed.nc`, rewritten by
/// h5py). netCDF4-python fails to open it. The variables on them are read
/// as before.
#[test]
fn a_coordinate_axis_its_dimids_do_not_name_is_anonymous() {
    const FILE: &[u8] = include_bytes!(
        "../../fieldglass-netcdf/tests/fixtures/netcdf4_multidim_coordinate_unnamed.nc"
    );
    let session = Session::open(FILE.to_vec()).expect("the file opens");
    let lat = dims_of(&session, "lat").expect("lat is listed");
    assert_eq!(lat[0], ("lat".to_string(), 3));
    assert!(
        lat[1].0.starts_with("phony_dim_") && lat[1].1 == 2,
        "{lat:?}"
    );
    let time = view_dims(FILE, "time");
    assert_eq!(time[0], "time");
    assert!(time[1].starts_with("phony_dim_"), "{time:?}");
    assert_eq!(
        dims_of(&session, "w"),
        Some(vec![("lat".to_string(), 3), ("x".to_string(), 5)])
    );
}

/// A dimid two dimensions carry names neither: `lat(lat, nv)`'s second
/// dimid is `nv`'s, which `nb`, of the same length, carries too
/// (`netcdf4_multidim_coordinate_dupdimid.nc`, rewritten by h5py).
/// netCDF4-python fails to open it. Either would fit the axis, so naming
/// one would hang on the order a map is walked in; the axis is anonymous.
#[test]
fn a_dimid_two_dimensions_carry_names_neither() {
    const FILE: &[u8] = include_bytes!(
        "../../fieldglass-netcdf/tests/fixtures/netcdf4_multidim_coordinate_dupdimid.nc"
    );
    let session = Session::open(FILE.to_vec()).expect("the file opens");
    let lat = dims_of(&session, "lat").expect("lat is listed");
    assert_eq!(lat[0], ("lat".to_string(), 3));
    assert!(
        lat[1].0.starts_with("phony_dim_") && lat[1].1 == 2,
        "{lat:?}"
    );
    // `u` names its dimensions by `DIMENSION_LIST`, not by dimid.
    assert_eq!(
        dims_of(&session, "u"),
        Some(vec![("lat".to_string(), 3), ("nb".to_string(), 2)])
    );
}

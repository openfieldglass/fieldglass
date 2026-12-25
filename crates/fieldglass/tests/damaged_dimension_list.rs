//! A NetCDF-4 variable whose `DIMENSION_LIST` is damaged opens through
//! `Session` on anonymous axes, and its row says so (#1695). From #1557 the
//! damage failed the whole file, which 0.6.0 had opened. The reader-level
//! cases are `fieldglass-netcdf`'s `tests/hdf5_dimension_scales.rs`, which
//! describes the patch made here.

use fieldglass::Selection;
use fieldglass::{DecodeOptions, Session};

const EARLIEST: &[u8] =
    include_bytes!("../../fieldglass-netcdf/tests/fixtures/hdf5_no_userblock_earliest.h5");

/// `EARLIEST` with `v`'s second heap ID naming object 1, and `x`'s object
/// renumbered 1, so two objects carry the index it names.
fn repeated_index() -> Vec<u8> {
    let mut file = EARLIEST.to_vec();
    for (at, was, bytes) in [
        (2200, &2u16.to_le_bytes()[..], &1u16.to_le_bytes()[..]),
        (1792 + 12, &2u32.to_le_bytes()[..], &1u32.to_le_bytes()[..]),
    ] {
        assert_eq!(
            &file[at..at + was.len()],
            was,
            "the fixture's bytes at {at}"
        );
        file[at..at + bytes.len()].copy_from_slice(bytes);
    }
    file
}

/// What the row of a variable whose `DIMENSION_LIST` is damaged says,
/// whatever the damage: the parse error is left to the library (#1604).
const DAMAGED_NOTE: &str = "attribute \"DIMENSION_LIST\" not read: the file's record of \
    the variable's dimensions is damaged, so its axes are unnamed.";

#[test]
fn a_variable_whose_dimension_list_is_damaged_opens_on_anonymous_axes_with_a_note() {
    let session = Session::open(repeated_index()).expect("the file opens");
    let whole = Session::open(EARLIEST.to_vec()).expect("the whole file opens");
    let variables = session.variables();
    let row = |name: &str| {
        variables
            .iter()
            .find(|v| v.name == name)
            .unwrap_or_else(|| panic!("{name} is listed"))
    };

    let v = row("v");
    let dims: Vec<(&str, u64)> = v.dims.iter().map(|d| (d.name.as_str(), d.length)).collect();
    assert_eq!(dims, [("phony_dim_2", 4), ("phony_dim_3", 5)]);
    assert_eq!(v.attributes_not_read, Some(DAMAGED_NOTE.to_string()));
    // `c` was always on anonymous axes, and keeps them, with no note.
    let c = row("c");
    let whole_c = whole
        .variables()
        .into_iter()
        .find(|v| v.name == "c")
        .unwrap();
    assert_eq!(format!("{c:?}"), format!("{whole_c:?}"));
    assert_eq!(c.attributes_not_read, None);
    assert_eq!(session.global_attributes_not_read(), None);

    // Its values are untouched. With its axes unnamed it has no coordinates,
    // so it is drawn unplaced rather than on `y` and `x`.
    let field = |s: &Session, index: u32| {
        s.decode_slice(index, 0, 1, &Selection::new(), &DecodeOptions::default())
            .expect("v decodes")
    };
    let whole_v = whole
        .variables()
        .into_iter()
        .find(|v| v.name == "v")
        .unwrap();
    let (got, want) = (field(&session, v.index), field(&whole, whole_v.index));
    assert_eq!(format!("{:?}", got.values), format!("{:?}", want.values));
    assert_eq!(got.mask, want.mask);
    assert_eq!(got.georef.kind, "unsupported");
}

/// The structured names a host reads instead of the note (#1687) name the
/// damaged `DIMENSION_LIST` too, beside `variables`' note.
#[test]
fn a_damaged_dimension_list_is_among_the_names_the_variable_lost() {
    use fieldglass_core::array::ArraySource;
    let reader = fieldglass::netcdf::NetcdfReader::from_bytes(repeated_index()).expect("opens");
    let arrays = fieldglass::netcdf::NetcdfArrays::open(reader).expect("the view resolves");
    let lost = arrays.unread_attribute_names("v").expect("v lost one");
    assert_eq!(lost.names().collect::<Vec<_>>(), ["DIMENSION_LIST"]);
    assert_eq!(lost.read_in_part().count(), 0);
    assert_eq!(arrays.unread_attribute_names("c"), None);
}

/// What the row says for a `DIMENSION_LIST` whose record is valid and in a
/// version this build does not read: not called damaged.
const NEWER_NOTE: &str = "attribute \"DIMENSION_LIST\" not read: the file's record of \
    the variable's dimensions is written in a version Fieldglass doesn't read, so its \
    axes are unnamed.";

/// `EARLIEST` with the byte at `at` set to `value`, after checking what was
/// there.
fn with_byte(at: usize, was: u8, value: u8) -> Vec<u8> {
    let mut file = EARLIEST.to_vec();
    assert_eq!(file[at], was, "the fixture's byte at {at}");
    file[at] = value;
    file
}

/// A global-heap collection of version 2 (III.E defines only 1) is a newer
/// edition's, so the variable whose axes it holds is on anonymous axes with a
/// note that does not call the file damaged (#1061).
#[test]
fn a_dimension_list_in_a_newer_collection_is_not_called_damaged() {
    // The only `GCOL` collection is at 2160; its version byte follows the tag.
    let session = Session::open(with_byte(2160 + 4, 1, 2)).expect("the file opens");
    let v = session
        .variables()
        .into_iter()
        .find(|v| v.name == "v")
        .expect("v is listed");
    assert_eq!(v.attributes_not_read, Some(NEWER_NOTE.to_string()));
    assert!(v.dims.iter().all(|d| d.name.starts_with("phony_dim_")));
}

/// What the row says for a `DIMENSION_LIST` that names a dimension scale
/// this build did not read for a reason that is not damage (#2273).
const NOT_READ_NOTE: &str = "attribute \"DIMENSION_LIST\" not read: a dimension it names \
    was not read, so its axes are unnamed.";

/// A dimension scale whose `CLASS` attribute has a datatype version above
/// the newest may still be a scale, so the variable that names it is on
/// anonymous axes with a note that does not call the file damaged (#2260).
/// So may a scale left out whole for a version above the newest. A `CLASS` of
/// datatype version 0, which no edition defines, is damage. A scale left out
/// for its type is still a scale, and its axis keeps its name (#2273).
#[test]
fn a_scale_whose_class_is_in_a_newer_version_is_not_called_damaged() {
    // `y`'s `CLASS`: an attribute message of version 1 at 1536, its string
    // datatype, class 3 and version 1, at 1552. A message of version 4 is
    // not split, so its name is not read, and it may be the `CLASS`. `y`'s
    // own datatype, class 1 and version 1, is at 1456: in version 6 `y` is
    // left out whole, and may be a scale too. In the time class, which this
    // build declines, it is left out for its type, and its `CLASS` is still
    // read. Left out for its type, with its `CLASS` of
    // datatype version 0 it is damage, and of version 6 it may be a scale,
    // as the `CLASS` alone is and may.
    // Each row: the bytes to patch (offset, the fixture's byte, the new
    // byte), and the note `v` then carries, if any.
    type Patch = (usize, u8, u8);
    let rows: [(&[Patch], Option<&str>); 7] = [
        (&[(1552, 0x13, 0x63)], Some(NEWER_NOTE)),
        (&[(1536, 0x01, 0x04)], Some(NEWER_NOTE)),
        (&[(1456, 0x11, 0x61)], Some(NEWER_NOTE)),
        (&[(1552, 0x13, 0x03)], Some(DAMAGED_NOTE)),
        (&[(1456, 0x11, 0x12)], None),
        (
            &[(1456, 0x11, 0x12), (1552, 0x13, 0x03)],
            Some(DAMAGED_NOTE),
        ),
        (&[(1456, 0x11, 0x12), (1552, 0x13, 0x63)], Some(NEWER_NOTE)),
    ];
    for (patches, note) in rows {
        let mut file = EARLIEST.to_vec();
        for &(at, was, byte) in patches {
            assert_eq!(file[at], was, "the fixture's byte at {at}");
            file[at] = byte;
        }
        let session = Session::open(file).expect("the file opens");
        let v = session
            .variables()
            .into_iter()
            .find(|v| v.name == "v")
            .expect("v is listed");
        assert_eq!(v.attributes_not_read.as_deref(), note, "{patches:?}");
        let dims: Vec<(&str, u64)> = v.dims.iter().map(|d| (d.name.as_str(), d.length)).collect();
        if note.is_some() {
            assert!(
                dims.iter().all(|(name, _)| name.starts_with("phony_dim_")),
                "{patches:?}: {dims:?}"
            );
        } else {
            // `y` is left out as a variable, and is still `v`'s axis.
            assert_eq!(dims, [("y", 4), ("x", 5)], "{patches:?}");
            let left_out: Vec<String> = session.left_out().into_iter().map(|l| l.name).collect();
            assert_eq!(left_out, ["y"], "{patches:?}");
        }
    }
}

/// A list that names a scale in a newer version on one axis, or is held in a
/// collection of a newer version there, and is damaged on another is damage,
/// whichever axis comes first (#2291). So is a
/// reference to a dataset whose `CLASS` was read and is not a scale, though
/// another of its attributes is in a newer version and its name unread: an
/// object holds one `CLASS`, so the one read decides.
#[test]
fn a_damaged_list_is_not_called_newer_for_what_it_also_names() {
    // `v` is on `y` then `x`. Each scale's datatype (class 1, version 1) is
    // at 1456 (`y`) and 6312 (`x`): version 6 leaves it out whole, as one
    // that may be a scale. Its `CLASS` value, `DIMENSION_SCALE`, is at 1568
    // (`y`) and 6424 (`x`): `XIMENSION_SCALE` is no scale. `x`'s `NAME`
    // attribute message (version 1) is at 6448: version 4 is not split, so
    // its name is not read.
    type Patch = (usize, u8, u8);
    let rows: [(&[Patch], &str); 5] = [
        // The one global-heap collection, at 2160, in version 2 (newer), and
        // `v`'s second heap ID, at 1776 + 16, counting no reference.
        (&[(2160 + 4, 1, 2), (1792, 1, 0)], DAMAGED_NOTE),
        // `y` newer, `x` not a scale.
        (&[(1456, 0x11, 0x61), (6424, b'D', b'X')], DAMAGED_NOTE),
        // The other order: `y` not a scale, `x` newer.
        (&[(1568, b'D', b'X'), (6312, 0x11, 0x61)], DAMAGED_NOTE),
        // `x`'s `CLASS` read and not a scale, its `NAME` unnamed and newer.
        (&[(6424, b'D', b'X'), (6448, 0x01, 0x04)], DAMAGED_NOTE),
        // With its `CLASS` intact, `x` is a scale and `v` keeps its axes;
        // the newer `NAME` is named on `x` alone.
        (&[(6448, 0x01, 0x04)], ""),
    ];
    for (patches, note) in rows {
        let mut file = EARLIEST.to_vec();
        for &(at, was, byte) in patches {
            assert_eq!(file[at], was, "the fixture's byte at {at}");
            file[at] = byte;
        }
        let session = Session::open(file).expect("the file opens");
        let v = session
            .variables()
            .into_iter()
            .find(|v| v.name == "v")
            .expect("v is listed");
        let dims: Vec<(&str, u64)> = v.dims.iter().map(|d| (d.name.as_str(), d.length)).collect();
        if note.is_empty() {
            assert_eq!(v.attributes_not_read, None, "{patches:?}");
            assert_eq!(dims, [("y", 4), ("x", 5)], "{patches:?}");
        } else {
            assert_eq!(v.attributes_not_read.as_deref(), Some(note), "{patches:?}");
            assert!(
                dims.iter().all(|(name, _)| name.starts_with("phony_dim_")),
                "{patches:?}: {dims:?}"
            );
        }
    }
}

/// A `DIMENSION_LIST` whose datatype message is version 6 is named once, by
/// the attribute listing, with its own reason; the dimension scales add
/// neither a second name nor a "damaged" note.
#[test]
fn a_dimension_list_with_a_newer_datatype_version_is_named_once() {
    // Its variable-length datatype: class 9, version 1, at 1736.
    let session = Session::open(with_byte(1736, 0x19, 0x69)).expect("the file opens");
    let v = session
        .variables()
        .into_iter()
        .find(|v| v.name == "v")
        .expect("v is listed");
    let note = v.attributes_not_read.expect("v lost its list");
    assert_eq!(
        note,
        "attribute \"DIMENSION_LIST\" not read: HDF5 datatype message version 6 is above \
         the highest this build knows (5), so it may come from a newer edition of the format."
    );
    assert!(!note.contains("damaged"), "{note}");
}

/// A string coordinate variable, as netCDF4-python writes one (#2273).
const STRING_COORDINATE: &[u8] =
    include_bytes!("../../fieldglass-netcdf/tests/fixtures/netcdf4_string_coordinate.nc");

/// A variable attached to a string coordinate variable keeps that axis's
/// name, as netCDF4-python reads it, with no note calling its dimensions
/// damaged (#2273). The string variable itself is still left out for its
/// type, and its dimension is listed.
#[test]
fn a_string_coordinate_variable_keeps_its_axis_name() {
    let session = Session::open(STRING_COORDINATE.to_vec()).expect("the file opens");
    let v = session
        .variables()
        .into_iter()
        .find(|v| v.name == "v")
        .expect("v is listed");
    let dims: Vec<(&str, u64)> = v.dims.iter().map(|d| (d.name.as_str(), d.length)).collect();
    assert_eq!(dims, [("station", 3), ("x", 4)]);
    assert_eq!(v.attributes_not_read, None);
    let dimensions: Vec<(String, u64)> = session
        .dimensions()
        .into_iter()
        .map(|d| (d.name, d.length))
        .collect();
    assert_eq!(
        dimensions,
        [("station".to_string(), 3), ("x".to_string(), 4)]
    );
    let left_out: Vec<String> = session.left_out().into_iter().map(|l| l.name).collect();
    assert_eq!(left_out, ["station"]);
    assert_eq!(session.global_attributes_not_read(), None);
}

/// `y` a dimension scale on the null dataspace, as h5py writes one, and `v`
/// on `y` and `x` (`tools/build_hdf5_declined_scale_fixtures.py`).
const NULL_DATASPACE_SCALE: &[u8] =
    include_bytes!("../../fieldglass-netcdf/tests/fixtures/hdf5_null_dataspace_scale.h5");

/// A dimension scale on the null dataspace is valid HDF5 that this build
/// declines, so the variable attached to it is on anonymous axes with a note
/// that says a dimension was not read, not that the file is damaged
/// (#2273).
#[test]
fn a_scale_on_the_null_dataspace_is_not_called_damaged() {
    let session = Session::open(NULL_DATASPACE_SCALE.to_vec()).expect("the file opens");
    let v = session
        .variables()
        .into_iter()
        .find(|v| v.name == "v")
        .expect("v is listed");
    assert_eq!(v.attributes_not_read.as_deref(), Some(NOT_READ_NOTE));
    let dims: Vec<(&str, u64)> = v.dims.iter().map(|d| (d.name.as_str(), d.length)).collect();
    assert!(
        dims.iter().all(|(name, _)| name.starts_with("phony_dim_")),
        "{dims:?}"
    );
    assert_eq!(dims.iter().map(|d| d.1).collect::<Vec<_>>(), [4, 5]);
    let left_out: Vec<String> = session.left_out().into_iter().map(|l| l.name).collect();
    assert_eq!(left_out, ["y"]);
}

/// A list naming one scale not read (`y`, on the null dataspace) and one in
/// a newer version is called newer, whichever axis each is on: the newer
/// edition is the more telling reason (#2291). `x`'s datatype (class 1,
/// version 1) is at 1456; version 6 leaves `x` out whole for a newer version.
/// `v` is on `y` then `x`, so the reason not read comes first.
#[test]
fn a_newer_scale_wins_over_one_not_read() {
    let mut file = NULL_DATASPACE_SCALE.to_vec();
    assert_eq!(file[1456], 0x11, "x's datatype");
    file[1456] = 0x61;
    let session = Session::open(file).expect("the file opens");
    let v = session
        .variables()
        .into_iter()
        .find(|v| v.name == "v")
        .expect("v is listed");
    assert_eq!(v.attributes_not_read.as_deref(), Some(NEWER_NOTE));
    assert!(v.dims.iter().all(|d| d.name.starts_with("phony_dim_")));
}

/// A dimension left out for damage (#2412) ranks between a scale not read
/// and a newer one, whichever axis each is on: the list names a dimension
/// that is left out, which says more than one not read and less than a
/// newer edition. `v` is on `y` then `x` in both files.
#[test]
fn a_dimension_left_out_ranks_between_one_not_read_and_a_newer_one() {
    let v_note = |file: Vec<u8>| {
        let session = Session::open(file).expect("the file opens");
        let v = session
            .variables()
            .into_iter()
            .find(|v| v.name == "v")
            .expect("v is listed");
        assert!(v.dims.iter().all(|d| d.name.starts_with("phony_dim_")));
        v.attributes_not_read
    };
    // `y` left out for its datatype's reserved class 12 (at 1456), and `x`'s
    // datatype (at 6312) in version 6, a newer one: called newer.
    let mut file = EARLIEST.to_vec();
    for (at, was, byte) in [(1456, 0x11, 0x1c), (6312, 0x11, 0x61)] {
        assert_eq!(file[at], was, "the fixture's byte at {at}");
        file[at] = byte;
    }
    assert_eq!(v_note(file).as_deref(), Some(NEWER_NOTE));
    // `y` on the null dataspace, not read, and `x` (its datatype at 1456 in
    // this file) left out for the reserved class 12: `x` is named.
    let mut file = NULL_DATASPACE_SCALE.to_vec();
    assert_eq!(file[1456], 0x11, "x's datatype");
    file[1456] = 0x1c;
    assert_eq!(
        v_note(file).as_deref(),
        Some(
            "attribute \"DIMENSION_LIST\" not read: its dimension \"x\" is left out, so its \
             axes are unnamed."
        )
    );
}

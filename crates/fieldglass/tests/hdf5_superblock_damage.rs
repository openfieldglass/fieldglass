//! A damaged HDF5 superblock fails the file at the superblock (#2462), as the
//! rule #2403 relies on says it does. Before, a damaged version-2 or -3
//! superblock was read as valid, so every object below it looked damaged and
//! was left out: in `netcdf4_grouped.nc` with its size of lengths set to 1,
//! all seven datasets.
//!
//! Each file is a committed fixture with one byte changed here, the old byte
//! checked first. The oracle is libhdf5 2.0.0 through h5py 3.16.0 on the same
//! bytes, run under a 4 GB memory cap. It refuses to open every one: "bad
//! byte number in an address" or "bad byte number for object size" for a
//! size, "incorrect metadata checksum after all read attempts" for any other
//! byte of a version-2 or -3 superblock. The fixtures' provenance is in the
//! NetCDF fixtures' `NOTICE.md`.

use fieldglass::Session;

const EARLIEST: &[u8] =
    include_bytes!("../../fieldglass-netcdf/tests/fixtures/hdf5_no_userblock_earliest.h5");
const SB1: &[u8] = include_bytes!("../../fieldglass-netcdf/tests/fixtures/hdf5_btree_k_sb1.h5");
const GROUPED: &[u8] = include_bytes!("../../fieldglass-netcdf/tests/fixtures/netcdf4_grouped.nc");
const LATEST: &[u8] =
    include_bytes!("../../fieldglass-netcdf/tests/fixtures/hdf5_no_userblock_latest.h5");
const USERBLOCK_LATEST: &[u8] =
    include_bytes!("../../fieldglass-netcdf/tests/fixtures/hdf5_userblock_latest.h5");
const SB2: &[u8] = include_bytes!("../../fieldglass-netcdf/tests/fixtures/hdf5_btree_k_sb2.h5");
const SOHM: &[u8] = include_bytes!("../../fieldglass-netcdf/tests/fixtures/hdf5_sohm.h5");
const O4: &[u8] = include_bytes!("../../fieldglass-netcdf/tests/fixtures/hdf5_sizes_v3_o4_l4.h5");
const O2: &[u8] = include_bytes!("../../fieldglass-netcdf/tests/fixtures/hdf5_sizes_v3_o2_l2.h5");
const EMPTY: &[u8] =
    include_bytes!("../../fieldglass-netcdf/tests/fixtures/hdf5_empty_earliest.h5");

/// `base` with the byte at `at` changed from `old` to `new`.
fn with_byte(base: &[u8], at: usize, old: u8, new: u8) -> Vec<u8> {
    assert_eq!(base[at], old, "the byte at {at}");
    let mut file = base.to_vec();
    file[at] = new;
    file
}

/// `base` with the byte at `at` flipped in its lowest bit.
fn flipped(base: &[u8], at: usize) -> Vec<u8> {
    let mut file = base.to_vec();
    file[at] ^= 1;
    file
}

/// Open `file`, which must fail with code `decode` and a message holding
/// `reason`.
fn refused(what: &str, file: Vec<u8>, reason: &str) {
    let err = Session::open(file).expect_err(what);
    assert_eq!(err.code(), "decode", "{what}: {err:?}");
    let message = err.message();
    assert!(message.contains(reason), "{what}: {message}");
}

/// Every fixture used here opens whole before its byte is changed.
#[test]
fn the_fixtures_open_before_a_byte_is_changed() {
    for (name, file) in [
        ("earliest", EARLIEST),
        ("sb1", SB1),
        ("grouped", GROUPED),
        ("latest", LATEST),
        ("userblock latest", USERBLOCK_LATEST),
        ("sb2", SB2),
        ("sohm", SOHM),
        ("empty", EMPTY),
    ] {
        let session = Session::open(file.to_vec()).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert!(session.left_out().is_empty(), "{name}");
    }
}

/// A version-0 or -1 superblock has no checksum, so a size of offsets or
/// lengths HDF5 does not use is refused by its value. libhdf5 takes 2, 4, 8,
/// 16 and 32 (`H5F__superblock_prefix_decode`); the specification lists none.
#[test]
fn a_version_0_or_1_superblock_with_a_size_hdf5_does_not_use_fails_the_file() {
    for (what, file, reason) in [
        (
            "version 0, size of offsets 3",
            with_byte(EARLIEST, 13, 8, 3),
            "HDF5 offset size 3 is not one the format uses (2, 4, 8, 16 or 32)",
        ),
        (
            "version 0, size of offsets 1",
            with_byte(EARLIEST, 13, 8, 1),
            "HDF5 offset size 1 is not one the format uses",
        ),
        (
            "version 0, size of lengths 5",
            with_byte(EARLIEST, 14, 8, 5),
            "HDF5 length size 5 is not one the format uses",
        ),
        (
            "version 1, size of lengths 6",
            with_byte(SB1, 14, 8, 6),
            "HDF5 length size 6 is not one the format uses",
        ),
        (
            "version 1, size of offsets 7",
            with_byte(SB1, 13, 8, 7),
            "HDF5 offset size 7 is not one the format uses",
        ),
    ] {
        refused(what, file, reason);
    }
}

/// A version-2 or -3 superblock is checked against its lookup3 checksum, so
/// a byte changed anywhere in it fails the file, naming where the
/// superblock is.
#[test]
fn a_version_2_or_3_superblock_that_fails_its_checksum_fails_the_file() {
    const DAMAGED: &str = "HDF5 superblock at byte 0 is damaged: its checksum does not match";
    for (what, file, reason) in [
        // The case #2462 was found with: every dataset was left out.
        (
            "version 2, size of lengths 1",
            with_byte(GROUPED, 10, 8, 1),
            DAMAGED,
        ),
        // After twelve fixed bytes, the base, extension and end-of-file
        // addresses start at 12, 20 and 28, and the root group's at 36.
        (
            "version 2, end-of-file address",
            flipped(GROUPED, 28),
            DAMAGED,
        ),
        (
            "version 2, root group address",
            flipped(GROUPED, 36),
            DAMAGED,
        ),
        (
            "version 3, consistency flags",
            with_byte(LATEST, 11, 0, 4),
            DAMAGED,
        ),
        (
            "version 3, end-of-file address",
            flipped(LATEST, 28),
            DAMAGED,
        ),
        ("version 3, extension address", flipped(LATEST, 20), DAMAGED),
        ("version 3, the checksum", flipped(LATEST, 44), DAMAGED),
        (
            "version 3 after a 512-byte userblock",
            flipped(USERBLOCK_LATEST, 512 + 28),
            "HDF5 superblock at byte 512 is damaged: its checksum does not match",
        ),
    ] {
        refused(what, file, reason);
    }
}

/// A version-2 or -3 superblock's size of offsets is what finds its
/// checksum. One HDF5 does not use is refused by its value.
#[test]
fn a_version_2_or_3_superblock_whose_size_of_offsets_hdf5_does_not_use_fails_the_file() {
    refused(
        "version 2, size of offsets 3",
        with_byte(GROUPED, 9, 8, 3),
        "HDF5 offset size 3 is not one the format uses",
    );
    refused(
        "version 3, size of offsets 6",
        with_byte(LATEST, 9, 8, 6),
        "HDF5 offset size 6 is not one the format uses",
    );
}

/// The superblock extension is an object header. Its version-2 header carries
/// the checksum the specification gives every version-2 object header, which
/// the header walk verifies, and a damaged extension fails the file.
#[test]
fn a_superblock_extension_that_fails_its_checksum_fails_the_file() {
    // The extension's header is at byte 48 in both; byte 80 is inside its
    // first chunk's messages.
    for (what, base) in [("B-tree K values", SB2), ("shared message table", SOHM)] {
        assert_eq!(&base[48..52], b"OHDR", "{what}");
        refused(
            what,
            flipped(base, 80),
            "object-header chunk checksum mismatch",
        );
    }
}

/// Version-3 superblocks at 4- and 2-byte sizes put the checksum at byte 28
/// and byte 20, not 44, so the reader must find it by the size of offsets.
/// Each file opens whole, with h5py's values, and a byte changed in its
/// superblock fails it at the checksum. h5py refuses each changed file with
/// "incorrect metadata checksum after all read attempts".
#[test]
fn a_version_3_superblock_at_small_sizes_is_checked_where_its_checksum_is() {
    for (what, file, checksum_at) in [("(4, 4)", O4, 28), ("(2, 2)", O2, 20)] {
        assert_eq!(
            (file[8], file[9], file[10]),
            (3, file[9], file[9]),
            "{what}"
        );
        let session = Session::open(file.to_vec()).unwrap_or_else(|e| panic!("{what}: {e}"));
        assert!(session.left_out().is_empty(), "{what}");
        let mut names: Vec<String> = session.variables().into_iter().map(|v| v.name).collect();
        names.sort();
        assert_eq!(names, ["g/inner", "v"], "{what}");
        for (name, want) in [
            ("v", vec![0.0, 0.5, 1.0, 1.5, 2.0, 2.5]),
            ("g/inner", vec![-1.0, 0.0, 1.0, 2.0]),
        ] {
            let index = session
                .variables()
                .into_iter()
                .find(|v| v.name == name)
                .unwrap()
                .index;
            let field = session
                .decode_slice(
                    index,
                    0,
                    1,
                    &fieldglass::Selection::new(),
                    &fieldglass::DecodeOptions::default(),
                )
                .unwrap_or_else(|e| panic!("{what} {name}: {e}"));
            let got: Vec<f64> = (0..field.values.len())
                .map(|k| {
                    assert_eq!(field.mask[k], 1, "{what} {name}: point {k} is masked");
                    field.values.get(k).unwrap()
                })
                .collect();
            assert_eq!(got, want, "{what} {name}");
        }
        // The last address byte, and the first checksum byte.
        for at in [checksum_at - 1, checksum_at] {
            refused(
                what,
                flipped(file, at),
                "HDF5 superblock at byte 0 is damaged: its checksum does not match",
            );
        }
    }
}

/// A version-0 or -1 superblock's Group Leaf Node K and Group Internal Node K
/// "must be greater than zero" (HDF5 file format specification, II.A), and
/// libhdf5 refuses a zero ("bad symbol table leaf node 1/2 rank", "bad 1/2
/// rank for btree internal nodes"). An empty file has no symbol-table node a
/// zero K could refuse, so before #2462 it opened.
#[test]
fn a_zero_group_k_in_a_version_0_or_1_superblock_fails_the_file() {
    for (what, base, at) in [
        ("empty, Group Leaf Node K", EMPTY, 16),
        ("empty, Group Internal Node K", EMPTY, 18),
        ("version 1, Group Leaf Node K", SB1, 16),
        ("version 1, Group Internal Node K", SB1, 18),
    ] {
        let mut file = base.to_vec();
        assert_ne!(&file[at..at + 2], &[0, 0], "{what}");
        file[at..at + 2].fill(0);
        let named = what.split(", ").nth(1).unwrap();
        refused(
            what,
            file,
            &format!("HDF5 superblock at byte 0 is damaged: its {named} is 0"),
        );
    }
}

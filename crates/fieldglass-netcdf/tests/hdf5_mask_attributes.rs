//! A decode finds the attributes its mask reads wherever the file keeps them
//! (#2615): in the object header, in dense storage, and in the shared message
//! heap from either place, and with a datatype that is a shared message.
//!
//! A decode looks these attributes up by name, and passes over a dense one
//! by the name hash in its index record before reading its message. Each
//! dataset's mask is set by its attributes alone, so a lookup that misses
//! one in any storage changes the mask, and every storage must give the mask
//! the compact dataset gives.
//!
//! Fixtures from `tools/build_hdf5_mask_attribute_fixtures.py`; provenance
//! in `tests/fixtures/NOTICE.md`. netCDF-C 4.9.3 does not open either file,
//! so the expected masks are the rule's (`Masked::of_variable`), which the
//! compact fixtures elsewhere check against netCDF4-python.

use fieldglass_netcdf::NetcdfReader;

/// `libver="latest"`: compact and dense attributes.
const PLAIN: &[u8] = include_bytes!("fixtures/hdf5_mask_attributes.h5");
/// The same datasets, with every attribute message in the shared message
/// heap.
const SHARED: &[u8] = include_bytes!("fixtures/hdf5_mask_attributes_shared.h5");

/// Each set of attributes and the positions its mask covers.
///
/// - `fill`: `_FillValue = -999` and `missing_value = 5` on
///   [-999, 1, 5, -32767, -1, 7]. The declared fill replaces the default.
/// - `unsigned`: `_Unsigned = "true"` and `missing_value = 65535` (`<u2`) on
///   the same values: the stored type's default fill, -32767, and 65535 as
///   the stored -1. Missed `_Unsigned`, 65535 masks nothing.
/// - `range`: `valid_range = [0, 255]` and `_FillValue = 255` on the bytes
///   [-1, 1, 2, -127, 3]: the range reads the byte as unsigned, so 255 is the
///   stored -1. Missed either, nothing is masked: 255 is no signed byte, and
///   a byte has no default fill.
/// - `minmax`: the same with `valid_min = 0` and `valid_max = 255`.
/// - `none`: no mask attribute, so the default fill of a short, -32767.
/// - `committed`: `fill`'s attributes, of a committed datatype.
const SETS: [(&str, &[usize]); 6] = [
    ("fill", &[0, 2]),
    ("unsigned", &[3, 4]),
    ("range", &[0]),
    ("minmax", &[0]),
    ("none", &[3]),
    ("committed", &[0, 2]),
];

/// The positions the decode of `name` in `file` masks.
fn masked(file: &[u8], name: &str) -> Vec<usize> {
    let reader = NetcdfReader::from_bytes(file.to_vec()).expect("opens");
    let view = reader.view().expect("lists");
    let var = view
        .vars
        .iter()
        .find(|v| v.name() == name)
        .unwrap_or_else(|| panic!("{name} is listed"));
    let values = reader.decode_variable_raw(var.decode_index).expect(name);
    values
        .iter()
        .enumerate()
        .filter_map(|(i, v)| v.is_none().then_some(i))
        .collect()
}

#[test]
fn every_storage_gives_the_mask_of_its_attributes() {
    for (file, which) in [(PLAIN, "plain"), (SHARED, "shared")] {
        for (set, expected) in SETS {
            for storage in ["compact", "dense"] {
                let name = format!("{set}_{storage}");
                assert_eq!(masked(file, &name), expected, "{which} {name}");
            }
        }
    }
}

/// `hdf5_damaged_heap_blocks.h5`'s `direct`: ten dense attributes `a00` to
/// `a09` in one heap block that fails its checksum, on [0, 1, 2, 3].
const DAMAGED: &[u8] = include_bytes!("fixtures/hdf5_damaged_heap_blocks.h5");

/// A damaged heap block that holds none of the mask's attributes is not read
/// for a decode, so it no longer refuses one (#2615). The listing still
/// leaves `direct` out, as it reads every attribute (#2518). h5py 3.16.0
/// (libhdf5 2.0.0) does the same: it reads the values, finds no
/// `_FillValue` by name ("can't locate attribute in name index"), and
/// refuses to list the attributes ("incorrect metadata checksum").
#[test]
fn a_damaged_block_holding_no_mask_attribute_does_not_refuse_a_decode() {
    let reader = NetcdfReader::from_bytes(DAMAGED.to_vec()).expect("opens");
    let meta = reader.hdf5_metadata().expect("lists");
    let direct = meta
        .unsupported
        .iter()
        .find(|u| u.name == "direct")
        .expect("direct is left out");
    assert!(
        direct.reason.contains("checksum mismatch"),
        "{}",
        direct.reason
    );
    let values = reader
        .decode_variable_raw(direct.decode_index)
        .expect("decodes");
    assert_eq!(values, [Some(0.0), Some(1.0), Some(2.0), Some(3.0)]);
}

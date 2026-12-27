//! A NetCDF-4 variable whose data runs past the end of the file is refused in
//! the words a classic variable's is (#2458, after #2443): the variable, the
//! bytes, the offset and the field that states it. The place is the variable
//! alone, with no byte.
//!
//! The files are h5py-written fixtures (provenance in the NetCDF fixtures'
//! `NOTICE.md`), cut short or with one address overwritten. The addresses
//! patched are in structures with no checksum: version-1 object headers and
//! version-1 B-tree nodes.

#![cfg(feature = "netcdf")]

use std::borrow::Cow;

use fieldglass::netcdf::NetcdfReader;
use fieldglass::{DecodeOptions, Selection, Session};
use fieldglass_core::FieldglassError;
use fieldglass_core::bytes::{ByteRange, ByteSource};

const EARLIEST: &[u8] =
    include_bytes!("../../fieldglass-netcdf/tests/fixtures/hdf5_no_userblock_earliest.h5");
const USERBLOCK: &[u8] =
    include_bytes!("../../fieldglass-netcdf/tests/fixtures/hdf5_userblock_earliest.h5");
const CHUNK_INDEX: &[u8] =
    include_bytes!("../../fieldglass-netcdf/tests/fixtures/hdf5_v4_chunk_index.h5");
const EXTENSIBLE: &[u8] =
    include_bytes!("../../fieldglass-netcdf/tests/fixtures/hdf5_ea_chunk_index.h5");
const IMPLICIT: &[u8] =
    include_bytes!("../../fieldglass-netcdf/tests/fixtures/hdf5_implicit_index.h5");

/// `file` with the one run of bytes `was` replaced by `now`.
fn patched(file: &[u8], was: &[u8], now: &[u8]) -> Vec<u8> {
    let at: Vec<usize> = file
        .windows(was.len())
        .enumerate()
        .filter(|(_, w)| *w == was)
        .map(|(i, _)| i)
        .collect();
    assert_eq!(at.len(), 1, "one run of {was:?}");
    let mut out = file.to_vec();
    out[at[0]..at[0] + now.len()].copy_from_slice(now);
    out
}

/// The earliest-format `file` with `v`, 4 × 5 int32 in one contiguous run at
/// address 2048, moved to `address`.
fn contiguous_at(file: &[u8], address: u64) -> Vec<u8> {
    // A version-3 contiguous layout: version, class, address, size.
    let layout = |address: u64| {
        let mut bytes = vec![3, 1];
        bytes.extend(address.to_le_bytes());
        bytes.extend(80u64.to_le_bytes());
        bytes
    };
    patched(file, &layout(2048), &layout(address))
}

/// What a plane of `name` is refused with, through `Session::open` and a
/// decode, and through `NetcdfReader`'s whole decode, region decode and fetch
/// plan, which must say the same.
fn refusal(file: &[u8], name: &str) -> String {
    let session = Session::open(file.to_vec()).expect("the file opens");
    let index = session
        .variables()
        .into_iter()
        .find(|v| v.name == name)
        .unwrap_or_else(|| panic!("{name} is listed"))
        .index;
    let err = session
        .decode_slice(index, 0, 1, &Selection::new(), &DecodeOptions::default())
        .expect_err("the data is not in the file");
    assert_eq!(err.code(), "decode", "{err:?}");
    let location = err.location().expect("the variable");
    assert_eq!(location.variable.as_deref(), Some(name));
    assert_eq!(location.byte_offset, None, "HDF5 knows no byte");
    let message = err.message().to_string();

    let reader = NetcdfReader::from_bytes(file.to_vec()).expect("the file opens");
    let at = (0..)
        .take_while(|&i| reader.variable_shape(i).is_ok())
        .find(|&i| {
            reader
                .decode_variable_raw(i)
                .is_err_and(|e| e.to_string() == message)
        })
        .expect("the reader's whole decode says the same");
    let whole: Vec<std::ops::Range<u64>> = reader
        .variable_shape(at)
        .expect("a shape")
        .into_iter()
        .map(|n| 0..n)
        .collect();
    for err in [
        reader.decode_region_raw(at, &whole).map(drop),
        reader.fetch_plan(at).map(drop),
        reader.region_fetch_plan(at, &whole).map(drop),
    ] {
        let err = err.expect_err("refused alike");
        assert_eq!(err.to_string(), message);
    }
    message
}

/// The session's message for a variable-located parse error.
fn worded(name: &str, detail: &str) -> String {
    format!("parse error: variable \"{name}\": {detail} (at variable \"{name}\")")
}

fn contiguous_words(offset: u128, size: u128) -> String {
    worded(
        "v",
        &format!(
            "its 80 bytes of data at offset {offset} (its data layout's address) run past the \
             end of the {size}-byte file"
        ),
    )
}

#[test]
fn contiguous_data_past_the_file_names_the_layouts_address() {
    let size = EARLIEST.len() as u128;
    assert_eq!(
        refusal(&contiguous_at(EARLIEST, 1_000_000), "v"),
        contiguous_words(1_000_000, size)
    );
    // The last byte alone is out.
    let last = EARLIEST.len() as u64 - 79;
    assert_eq!(
        refusal(&contiguous_at(EARLIEST, last), "v"),
        contiguous_words(u128::from(last), size)
    );
}

/// The end of the data is past `u64`, so the address is what is at fault.
#[test]
fn a_contiguous_end_past_u64_is_the_address() {
    let address = u64::MAX - 8;
    assert_eq!(
        refusal(&contiguous_at(EARLIEST, address), "v"),
        contiguous_words(u128::from(address), EARLIEST.len() as u128)
    );
}

/// Past a userblock the numbers are the file's, not ones counted from the
/// superblock: the data layout's 1,000,000 is byte 1,000,512.
#[test]
fn a_userblock_is_counted_in_the_offset_and_the_size() {
    assert_eq!(
        refusal(&contiguous_at(USERBLOCK, 1_000_000), "v"),
        contiguous_words(1_000_512, USERBLOCK.len() as u128)
    );
}

/// `c`'s last filtered chunk, moved past the end in its version-1 B-tree.
#[test]
fn a_filtered_chunk_past_the_file_is_its_b_tree_child_pointer() {
    let file = patched(
        EARLIEST,
        &8443u64.to_le_bytes(),
        &1_000_000u64.to_le_bytes(),
    );
    assert_eq!(
        refusal(&file, "c"),
        worded(
            "c",
            &format!(
                "the 32 bytes of its chunk at offset 1000000 (its v1 B-tree child pointer) run \
                 past the end of the {}-byte file",
                file.len()
            )
        )
    );
}

/// The last chunk a fixed array names ends the file.
#[test]
fn an_unfiltered_chunk_past_the_file_is_its_fixed_array_element() {
    assert_eq!(CHUNK_INDEX.len(), 2402);
    assert_eq!(
        refusal(&CHUNK_INDEX[..2401], "fixed_array"),
        worded(
            "fixed_array",
            "the 64 bytes of its chunk at offset 2338 (its Fixed Array element) run past the \
             end of the 2401-byte file"
        )
    );
}

/// A single-chunk dataset's chunk is at its data layout's address, filtered
/// or not.
#[test]
fn a_single_chunk_past_the_file_is_the_layouts_address() {
    for (name, cut, data) in [
        ("single_chunk", 2100, "its 64 bytes of data at offset 2048"),
        (
            "single_chunk_filtered",
            2130,
            "its 34 bytes of data at offset 2112",
        ),
    ] {
        assert_eq!(
            refusal(&CHUNK_INDEX[..cut], name),
            worded(
                name,
                &format!(
                    "{data} (its data layout's address) run past the end of the {cut}-byte file"
                )
            )
        );
    }
}

/// An implicit index's chunks follow from the data layout's address.
#[test]
fn an_implicit_chunk_past_the_file_is_from_the_layouts_address() {
    assert_eq!(
        refusal(&IMPLICIT[..2528], "implicit_partial"),
        worded(
            "implicit_partial",
            "the 64 bytes of its chunk at offset 2496 (from its data layout's address) run past \
             the end of the 2528-byte file"
        )
    );
}

/// A source that refuses `v`'s data as outside it, though its size says the
/// range is in the file, is worded the same way.
#[test]
fn a_source_that_refuses_the_run_is_worded_the_same() {
    struct Refuses;
    impl ByteSource for Refuses {
        fn size(&self) -> u64 {
            EARLIEST.len() as u64
        }

        fn read(&self, range: ByteRange) -> Result<Cow<'_, [u8]>, FieldglassError> {
            // The run itself; the header reads before it start elsewhere.
            if (range.start, range.len) == (2048, 80) {
                return Err(FieldglassError::Parse("outside".into()));
            }
            EARLIEST.read(range)
        }
    }

    let session = Session::open_source(Refuses).expect("the file opens");
    let v = session
        .variables()
        .into_iter()
        .find(|v| v.name == "v")
        .expect("v is listed")
        .index;
    let err = session
        .decode_slice(v, 0, 1, &Selection::new(), &DecodeOptions::default())
        .expect_err("the source refused the run");
    assert_eq!(
        err.message(),
        contiguous_words(2048, EARLIEST.len() as u128)
    );
}

/// An extensible array's chunk, of a 1-D variable, so through `NetcdfReader`.
#[test]
fn an_extensible_array_chunk_names_its_element() {
    assert_eq!(EXTENSIBLE.len(), 13024);
    let reader = NetcdfReader::from_bytes(EXTENSIBLE[..13023].to_vec()).expect("the file opens");
    let refused: Vec<String> = (0..)
        .take_while(|&i| reader.variable_shape(i).is_ok())
        .filter_map(|i| reader.decode_variable_raw(i).err())
        .map(|e| e.to_string())
        .collect();
    assert_eq!(
        refused,
        [worded(
            "ea_secondary",
            "the 16 bytes of its chunk at offset 13008 (its Extensible Array element) run past \
             the end of the 13023-byte file"
        )]
    );
}

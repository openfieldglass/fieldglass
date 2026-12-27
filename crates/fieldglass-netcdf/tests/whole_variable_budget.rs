//! A whole-variable read is bounded in bytes, not elements (#847).
//!
//! `fuzz/corpus/parse/oom_large_fill_dataset.h5` is 13 KB, read here from its
//! copy in `tests/fuzz_seeds/`, which the published crate carries (#926).
//! Its second dataset declares a chunked 9,175,044 × 16 shape of four-byte
//! elements and stores no chunks, so it reads whole as the fill value:
//! 146,800,704 elements, inside the old 200 M element cap, and about
//! 2.9 GB held at once (16 bytes of output and 4 stored per element). Every
//! host reads NetCDF through `NetcdfReader::decode_variable_raw`, so the
//! refusal here is the one the Node host, the umbrella `Session` and the
//! browser all get.

use fieldglass_core::array::ArrayError;
use fieldglass_core::{FieldglassError, MAX_VARIABLE_BYTES};
use fieldglass_netcdf::NetcdfReader;

const SEED: &[u8] = include_bytes!("fuzz_seeds/oom_large_fill_dataset.h5");

/// The seed with its large dataset's first maximum extent raised to its
/// current extent, 9,175,044 (#2399). As the fuzzer wrote it, the seed
/// states a maximum of 4 under a current extent of 9,175,044, which the
/// format rules out (HDF5 file format specification 4.0, IV.A.3.b), so the
/// dataset is left out as damaged and there is nothing to read. libhdf5
/// 2.0.0 refuses it too; through h5py 3.16.0 it opens this one, a valid
/// 9,175,044 x 16 dataset that stores no chunks.
fn seed() -> Vec<u8> {
    /// The maximum extent's offset: the dataspace message's version-1
    /// header at 6192, its two current extents, then the first maximum.
    const FIRST_MAXIMUM: usize = 6216;
    let mut file = SEED.to_vec();
    let at = FIRST_MAXIMUM..FIRST_MAXIMUM + 8;
    assert_eq!(file[at.clone()], 4u64.to_le_bytes(), "the seed changed");
    file[at].copy_from_slice(&9_175_044u64.to_le_bytes());
    file
}

/// The seed's one large dataset, by decode index, and its declared shape.
fn large_dataset(reader: &NetcdfReader) -> (usize, Vec<u64>) {
    (0..)
        .map_while(|index| {
            reader
                .variable_shape(index)
                .ok()
                .map(|shape| (index, shape))
        })
        .find(|(_, shape)| shape.iter().product::<u64>() > 1 << 22)
        .expect("the seed declares one large dataset")
}

#[test]
fn the_13_kb_fill_only_dataset_is_refused_before_it_is_allocated() {
    let reader = NetcdfReader::from_bytes(seed()).expect("the seed opens");
    let (index, shape) = large_dataset(&reader);
    assert_eq!(
        shape,
        vec![9_175_044, 16],
        "the seed's large dataset changed"
    );

    let refused = reader
        .decode_variable_raw(index)
        .expect_err("a 2.9 GB read is refused");
    assert!(
        matches!(
            &refused,
            FieldglassError::Array(ArrayError::VariableTooLarge {
                elements: 146_800_704,
                element_bytes: 4,
                bytes: 2_936_014_080,
                limit,
            }) if *limit == MAX_VARIABLE_BYTES
        ),
        "{refused}"
    );
    // What a host shows: what the read would have taken, the budget, and
    // that the file may be fine or damaged, as a damaged dimension length
    // reads the same as a large valid one (#2508).
    let message = refused.to_string();
    assert!(
        message.contains("would take 2.7 GiB")
            && message.contains("more than the 2.0 GiB")
            && message.ends_with("The file may be fine, or it may be damaged."),
        "{message}"
    );

    // The physical-units entry point reads through the same call.
    let physical = reader
        .decode_variable_physical(index)
        .expect_err("the physical read is the same read");
    assert!(
        matches!(
            physical,
            FieldglassError::Array(ArrayError::VariableTooLarge { .. })
        ),
        "{physical}"
    );
}

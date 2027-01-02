//! A chunk no filter decompresses is held to the 256 MiB one chunk may
//! decode to, out of its HDF5 file and through a kerchunk reference to it
//! alike (#2829).
//!
//! `chunk_no_decompressor.h5` holds four `(1, 4, 4)` datasets, each in one
//! chunk far larger than itself: `shuffle_f8` (`float64`, 256.2 MiB) and
//! `shuffle_i2` (`int16`, 600 MiB) under the shuffle filter alone, `gzip_f8`,
//! `shuffle_f8`'s chunk under gzip, and `plain_f8`, the same under no filter.
//! kerchunk writes the shuffle ones as `filters: [shuffle]` with no
//! compressor, which the Zarr store used to read while the file refused them,
//! and the plain one with neither, which neither reader held to the ceiling. Each chunk is stored short, since
//! neither reader reads it: each refuses it for the size its dimensions
//! state. Built by `tools/build_kerchunk_no_decompressor_fixture.py`,
//! provenance in `tests/fixtures/NOTICE.md`.
#![cfg(all(feature = "zarr", feature = "netcdf", feature = "fetchplan"))]

use fieldglass::netcdf::{NetcdfArrays, NetcdfReader};
use fieldglass_core::FieldglassError;
use fieldglass_core::array::{ArrayError, ArraySource, MAX_CHUNK_BYTES};
use fieldglass_fetchplan::{KerchunkObjects, KerchunkRefs};
use fieldglass_zarr::ZarrStore;

const FILE: &[u8] = include_bytes!("fixtures/kerchunk_netcdf/chunk_no_decompressor.h5");
const REFS: &str = include_str!("fixtures/kerchunk_netcdf/chunk_no_decompressor.h5.kerchunk.json");

/// The `float64` chunk of `(32, 1024, 1025)`: 256.2 MiB.
const F8_CHUNK_BYTES: u64 = 32 * 1024 * 1025 * 8;
/// The `int16` chunk of `(1200, 512, 512)`: 600 MiB.
const I2_CHUNK_BYTES: u64 = 1200 * 512 * 512 * 2;

/// The array error a read refused with, and its words.
fn refusal(result: Result<Vec<Option<f64>>, FieldglassError>, what: &str) -> (ArrayError, String) {
    match result {
        Err(e) => match &e {
            FieldglassError::Array(a) => (a.clone(), e.to_string()),
            _ => panic!("{what}: not an array refusal: {e:?}"),
        },
        Ok(_) => panic!("{what}: read"),
    }
}

#[test]
fn a_chunk_no_filter_decompresses_is_refused_alike_out_of_its_file_and_through_its_reference() {
    let file =
        NetcdfArrays::open(NetcdfReader::from_bytes(FILE.to_vec()).expect("opens")).expect("lists");
    let objects = KerchunkObjects::<Vec<u8>>::new(KerchunkRefs::parse(REFS).expect("parses"));
    let store = ZarrStore::open(&objects).expect("the reference opens");
    let region = [0..1, 0..4, 0..4];
    for (name, bytes) in [
        ("shuffle_f8", F8_CHUNK_BYTES),
        ("shuffle_i2", I2_CHUNK_BYTES),
        ("gzip_f8", F8_CHUNK_BYTES),
        ("plain_f8", F8_CHUNK_BYTES),
    ] {
        let expected = ArrayError::ChunkTooLarge {
            bytes,
            limit: MAX_CHUNK_BYTES,
        };
        let direct = refusal(file.read_region_physical(name, &region), name);
        let through = refusal(store.read_region_physical(name, &region), name);
        assert_eq!(direct.0, expected, "{name} out of its file");
        assert_eq!(through.0, expected, "{name} through its reference");
        assert_eq!(through.1, direct.1, "{name}: the words");
    }
}

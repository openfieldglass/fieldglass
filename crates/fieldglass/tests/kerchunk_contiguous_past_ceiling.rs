//! A variable stored in one piece past 256 MiB, an HDF5 contiguous dataset
//! or a NetCDF-3 variable, reads a region out of its file but is refused
//! through a kerchunk reference to it (#2813, #2829).
//!
//! The file reads a region of such a variable by range. kerchunk writes it
//! as one Zarr chunk with no codec, and the Zarr store holds a chunk whole,
//! so it holds that chunk to the 256 MiB one chunk may decode to and refuses
//! it, before anything is fetched. The two readers disagree here until a
//! later release reads a region of such a chunk by range (#2837); this pins
//! the disagreement so that change shows up.
//!
//! Neither file is committed whole. `contiguous_past_ceiling.h5.head` is the
//! 2048 bytes of an h5py file before its one dataset's data, and kerchunk's
//! reference is to the whole file (`tools/build_kerchunk_contiguous_past_ceiling_fixture.py`,
//! provenance in `tests/fixtures/NOTICE.md`). The NetCDF-3 header is built
//! here, with a reference written as kerchunk's `NetCDF3ToZarr` writes one.
//! Each source serves its header and then zeros, the bytes each file holds.
#![cfg(all(feature = "zarr", feature = "netcdf", feature = "fetchplan"))]
// A one-dimensional region is one range.
#![allow(clippy::single_range_in_vec_init)]

use std::borrow::Cow;

use fieldglass::netcdf::{NetcdfArrays, NetcdfReader};
use fieldglass_core::FieldglassError;
use fieldglass_core::array::{ArrayError, ArraySource, MAX_CHUNK_BYTES};
use fieldglass_core::bytes::{ByteRange, ByteSource};
use fieldglass_fetchplan::{KerchunkObjects, KerchunkRefs};
use fieldglass_zarr::ZarrStore;

const H5_HEAD: &[u8] = include_bytes!("fixtures/kerchunk_netcdf/contiguous_past_ceiling.h5.head");
const H5_REFS: &str =
    include_str!("fixtures/kerchunk_netcdf/contiguous_past_ceiling.h5.kerchunk.json");

/// One `float64` past 256 MiB.
const COUNT: u64 = MAX_CHUNK_BYTES / 8 + 1;
const BYTES: u64 = COUNT * 8;

/// A file of `head` and then zeros, `size` bytes in all.
#[derive(Clone)]
struct HeadThenZeros {
    head: Vec<u8>,
    size: u64,
}

impl ByteSource for HeadThenZeros {
    fn size(&self) -> u64 {
        self.size
    }

    fn read(&self, range: ByteRange) -> Result<Cow<'_, [u8]>, FieldglassError> {
        let end = range.start + range.len;
        if end > self.size {
            return Err(FieldglassError::Parse("read past the end".into()));
        }
        let mut out = vec![0u8; range.len as usize];
        let head = self.head.len() as u64;
        if range.start < head {
            let n = (head.min(end) - range.start) as usize;
            out[..n].copy_from_slice(&self.head[range.start as usize..range.start as usize + n]);
        }
        Ok(Cow::Owned(out))
    }
}

/// A NetCDF-3 classic header for one `double` variable `v` of `COUNT`
/// values along a fixed dimension `x`, whose data begins where it ends.
fn classic_header() -> Vec<u8> {
    let mut h = b"CDF\x01".to_vec();
    let word = |h: &mut Vec<u8>, n: u32| h.extend_from_slice(&n.to_be_bytes());
    let name = |h: &mut Vec<u8>, s: &[u8]| {
        h.extend_from_slice(&(s.len() as u32).to_be_bytes());
        h.extend_from_slice(s);
        h.resize(h.len().next_multiple_of(4), 0);
    };
    word(&mut h, 0); // numrecs
    word(&mut h, 0x0A); // NC_DIMENSION
    word(&mut h, 1);
    name(&mut h, b"x");
    word(&mut h, COUNT as u32);
    word(&mut h, 0); // no global attributes
    word(&mut h, 0);
    word(&mut h, 0x0B); // NC_VARIABLE
    word(&mut h, 1);
    name(&mut h, b"v");
    word(&mut h, 1); // one dimension, `x`
    word(&mut h, 0);
    word(&mut h, 0); // no attributes
    word(&mut h, 0);
    word(&mut h, 6); // NC_DOUBLE
    word(&mut h, BYTES as u32); // vsize
    let begin = h.len() as u32 + 4;
    word(&mut h, begin);
    assert_eq!(h.len() as u32, begin);
    h
}

/// The reference kerchunk's `NetCDF3ToZarr` writes for that file: `v` as
/// one chunk with no codec, by range.
fn classic_refs(begin: usize) -> String {
    let zarray = format!(
        r#"{{"shape":[{COUNT}],"chunks":[{COUNT}],"dtype":">f8","fill_value":null,"order":"C","filters":null,"compressor":null,"zarr_format":2}}"#
    );
    serde_json::json!({
        "version": 1,
        "refs": {
            ".zgroup": r#"{"zarr_format":2}"#,
            "v/.zarray": zarray,
            "v/.zattrs": r#"{"_ARRAY_DIMENSIONS":["x"]}"#,
            "v/0": ["{{u}}", begin, BYTES],
        },
        "templates": {"u": "past_ceiling.nc"},
    })
    .to_string()
}

#[test]
fn a_variable_in_one_piece_past_the_ceiling_reads_from_its_file_not_its_reference() {
    let classic = classic_header();
    let cases = [
        (
            "an HDF5 contiguous dataset",
            "contiguous_past_ceiling.h5",
            H5_HEAD.to_vec(),
            H5_REFS.to_string(),
        ),
        (
            "a NetCDF-3 variable",
            "past_ceiling.nc",
            classic.clone(),
            classic_refs(classic.len()),
        ),
    ];
    let region = &[1000..1004];
    for (what, url, head, refs) in cases {
        let file = HeadThenZeros {
            size: head.len() as u64 + BYTES,
            head,
        };
        let direct = NetcdfArrays::open(NetcdfReader::from_source(file.clone()).expect("opens"))
            .expect("lists");
        assert_eq!(
            direct.read_region_physical("v", region).expect(what),
            vec![Some(0.0); 4],
            "{what} out of its file"
        );

        let mut objects = KerchunkObjects::new(KerchunkRefs::parse(&refs).expect("parses"));
        objects.insert(url, file);
        let store = ZarrStore::open(&objects).expect("the reference opens");
        let refused = store
            .read_region_physical("v", region)
            .expect_err("refused through the reference");
        assert!(
            matches!(
                refused,
                FieldglassError::Array(ArrayError::ChunkTooLarge { bytes, .. }) if bytes == BYTES
            ),
            "{what} through its reference: {refused:?}"
        );
    }
}

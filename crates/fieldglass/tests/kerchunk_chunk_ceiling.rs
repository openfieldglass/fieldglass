//! A chunk read through a kerchunk reference is held to the 256 MiB one chunk
//! may decode to, as the same chunk read out of its file is (#2804).
//!
//! `hdf5_chunk_past_ceiling.h5` is `fieldglass-netcdf`'s #970 fixture: four
//! `(4, 4)` datasets, each in one chunk that decodes past what a reader holds
//! for one chunk. Read directly, the HDF5 reader refuses each stored chunk
//! before reading it. Through kerchunk's reference to the file the Zarr store
//! used to decode `zstd_f8_past_ceiling`'s 10 KB chunk to 320 MiB and return
//! its values. Now both refuse it with the same error, and the store
//! allocates nothing near the chunk's size to do so.
//!
//! The reference is kerchunk's own output
//! (`tools/build_kerchunk_chunk_ceiling_fixture.py`, provenance in
//! `tests/fixtures/NOTICE.md`). It holds the two zstd chunks as byte ranges
//! of the file and `deflate_f8_bomb`'s 17-byte chunk inline. The inputs are
//! embedded with `include_bytes!`, so the `wasm32-wasip1` run reads no file.
//!
//! The test binary counts the bytes it holds, so this file has one test.
#![cfg(all(feature = "zarr", feature = "netcdf", feature = "fetchplan"))]

use std::alloc::{GlobalAlloc, Layout, System};
use std::ops::Range;
use std::sync::atomic::{AtomicUsize, Ordering};

use fieldglass::netcdf::{NetcdfArrays, NetcdfReader};
use fieldglass::{DecodeOptions, Selection, Session};
use fieldglass_core::FieldglassError;
use fieldglass_core::array::{ArrayError, ArraySource, MAX_CHUNK_BYTES};
use fieldglass_fetchplan::{KerchunkObjects, KerchunkRefs};
use fieldglass_zarr::ZarrStore;

/// The system allocator, counting the bytes held and the most held at once.
struct Counting;

static HELD: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

// SAFETY: each call forwards to `System` with the same arguments, and only
// adds to or takes from the counters.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let held = HELD.fetch_add(layout.size(), Ordering::Relaxed) + layout.size();
        PEAK.fetch_max(held, Ordering::Relaxed);
        // SAFETY: the caller's contract is `System`'s.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        HELD.fetch_sub(layout.size(), Ordering::Relaxed);
        // SAFETY: the caller's contract is `System`'s.
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static COUNTING: Counting = Counting;

const NAME: &str = "hdf5_chunk_past_ceiling.h5";
const FILE: &[u8] =
    include_bytes!("../../fieldglass-netcdf/tests/fixtures/hdf5_chunk_past_ceiling.h5");
const REFS: &str =
    include_str!("fixtures/kerchunk_netcdf/hdf5_chunk_past_ceiling.h5.kerchunk.json");

/// A `float64` chunk of `(5120, 8192)`: 40 Mi values, 320 MiB.
const F8_CHUNK_BYTES: u64 = 5120 * 8192 * 8;

/// The most the reads below may hold at once on top of what was held before
/// them: the file, the reference and its parsed store, a few times over. A
/// decode of the 320 MiB chunk is a hundred times this.
const SMALL: usize = 4 << 20;

/// Every cell of a `(4, 4)` dataset.
fn all() -> [Range<u64>; 2] {
    [0..4, 0..4]
}

/// The reference, with the file under the template's name.
fn objects() -> KerchunkObjects<Vec<u8>> {
    let refs = KerchunkRefs::parse(REFS).expect("the committed reference parses");
    let mut objects = KerchunkObjects::new(refs);
    objects.insert(NAME, FILE.to_vec());
    objects
}

/// `f`'s result and the most it held at once past what was held before it.
fn peak_of<T>(f: impl FnOnce() -> T) -> (T, usize) {
    let before = HELD.load(Ordering::Relaxed);
    PEAK.store(before, Ordering::Relaxed);
    let out = f();
    (out, PEAK.load(Ordering::Relaxed) - before)
}

/// The array error a read refused with.
fn array_error(result: Result<Vec<Option<f64>>, FieldglassError>, what: &str) -> ArrayError {
    match result {
        Err(FieldglassError::Array(e)) => e,
        other => panic!("{what}: not an array refusal: {other:?}"),
    }
}

#[test]
fn a_chunk_past_the_ceiling_is_refused_through_its_reference_as_out_of_its_file() {
    let direct =
        NetcdfArrays::open(NetcdfReader::from_bytes(FILE.to_vec()).expect("opens")).expect("lists");
    let objects = objects();
    let store = ZarrStore::open(&objects).expect("the reference opens");

    // Each stored chunk: the two zstd ones by range, the deflate bomb inline.
    let too_large = ArrayError::ChunkTooLarge {
        bytes: F8_CHUNK_BYTES,
        limit: MAX_CHUNK_BYTES,
    };
    // Past the field cap too, which bounds a region and not a chunk
    // (#2813): refused for its gigabyte.
    let past_field_cap = ArrayError::ChunkTooLarge {
        bytes: 16384 * 16384 * 4,
        limit: MAX_CHUNK_BYTES,
    };
    for (name, expected) in [
        ("zstd_f8_past_ceiling", &too_large),
        ("deflate_f8_bomb", &too_large),
        ("zstd_f4_past_field_cap", &past_field_cap),
    ] {
        let file = array_error(direct.read_region_physical(name, &all()), name);
        let (through, held) = peak_of(|| store.read_region_physical(name, &all()));
        let through = array_error(through, name);
        assert_eq!(&file, expected, "{name} out of its file");
        assert_eq!(through, file, "{name} through its reference");
        assert!(
            held < SMALL,
            "{name}: the refused read held {held} bytes at its peak"
        );
    }

    // A chunk nobody stored is not refused either way: it reads as the fill
    // value, 0. The reference's `fill_value` of 0 also masks it, where the
    // file keeps it as a value, the difference #2777 reports as a finding.
    let unwritten = "deflate_f8_unwritten";
    assert_eq!(
        direct
            .read_region_physical(unwritten, &all())
            .expect("reads"),
        vec![Some(0.0); 16]
    );
    assert_eq!(
        store
            .read_region_physical(unwritten, &all())
            .expect("reads"),
        vec![None; 16]
    );

    // Given the reference but not the file, the read refuses the chunk from
    // its size in the document, before it asks for the file: without the
    // check it reads the chunk and fails for the missing file instead. The
    // chunk held inline is refused the same way.
    let unfetched: KerchunkObjects<Vec<u8>> =
        KerchunkObjects::new(KerchunkRefs::parse(REFS).expect("parses"));
    let bare = ZarrStore::open(&unfetched).expect("the reference opens");
    for name in ["zstd_f8_past_ceiling", "deflate_f8_bomb"] {
        assert_eq!(
            array_error(bare.read_region_physical(name, &all()), name),
            too_large,
            "{name} with nothing fetched"
        );
    }
    // A reference names no key for a host to fetch: it is given a source
    // per object instead, which is not read here.
    assert!(
        bare.unfetched_keys_for("zstd_f8_past_ceiling", &all())
            .expect("planned")
            .is_empty()
    );
    let session = Session::open_store(KerchunkObjects::<Vec<u8>>::new(
        KerchunkRefs::parse(REFS).expect("parses"),
    ))
    .expect("the reference opens");
    let var = session
        .variables()
        .into_iter()
        .find(|v| v.name.trim_start_matches('/') == "zstd_f8_past_ceiling")
        .expect("listed");
    let refused = session
        .decode_slice(
            var.index,
            0,
            1,
            &Selection::new(),
            &DecodeOptions::default(),
        )
        .expect_err("refused");
    assert_eq!(refused.code(), "unsupported", "{refused:?}");

    // A host sees the same refusal from either: `unsupported`, in the same
    // words.
    let refusal = |session: &Session| {
        let var = session
            .variables()
            .into_iter()
            .find(|v| v.name.trim_start_matches('/') == "zstd_f8_past_ceiling")
            .expect("listed");
        session
            .decode_slice(
                var.index,
                0,
                1,
                &Selection::new(),
                &DecodeOptions::default(),
            )
            .expect_err("a slice is refused")
    };
    let file = refusal(&Session::open(FILE.to_vec()).expect("the file opens"));
    let (through, held) =
        peak_of(|| refusal(&Session::open_store(objects).expect("the reference opens")));
    assert!(held < SMALL, "the session's refused read held {held} bytes");
    assert_eq!(through.code(), "unsupported", "{through:?}");
    assert_eq!(through.code(), file.code());
    assert_eq!(through.message(), file.message());
    assert!(
        through
            .message()
            .contains("stored in chunks that decode to 320.0 MiB each"),
        "{}",
        through.message()
    );
}

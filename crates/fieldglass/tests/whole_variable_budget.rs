//! A slice too large to draw is refused through `Session`, not allocated, and
//! the largest slice allowed draws (#847, #942).
//!
//! `Session::decode_slice` reads one plane as a region (#939), and a region is
//! held to `MAX_FIELD_POINTS`, the most one field holds, before anything is
//! decoded. A 2-D variable's plane is the whole variable, so that cap, not the
//! whole-variable budget, is what a slice of one meets. Both refusals are a
//! valid file asked for too much at once, and reach a host as `unsupported`.
//!
//! Three small fill-only files, embedded so the `wasm32-wasip1` run reads
//! them, which is where a read past the cap used to abort the module rather
//! than fail (#942):
//!
//! - the 13 KB fuzz seed: 146,800,704 four-byte values, 2.9 GB whole;
//! - `fill_only_past_field_cap.nc`: 10000 × 10000, inside the whole-variable
//!   budget and past the field cap;
//! - `fill_only_at_field_cap.nc`: 8192 × 8192, exactly the field cap, which
//!   must draw.
//!
//! The reader-level test is `fieldglass-netcdf`'s `tests/whole_variable_budget.rs`.

// A build without one of these leaves out the tests that read it, and so
// leaves some helpers and fixtures here unused (#2394).
#![cfg_attr(not(feature = "netcdf"), allow(dead_code, unused_imports))]

use fieldglass::Selection;
use fieldglass::{DecodeOptions, Session};

/// The selection holding variable `index` of `session` at `at`, one index per
/// axis by position, the axes at `drawn` left out (#1075).
fn held_at(session: &Session, index: u32, drawn: &[u32], at: &[u32]) -> Selection {
    Selection::from_indices(&session.variables()[index as usize].dims, drawn, at)
        .expect("one index per axis")
}

const SEED: &[u8] =
    include_bytes!("../../fieldglass-netcdf/fuzz/corpus/parse/oom_large_fill_dataset.h5");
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
const PAST_FIELD_CAP: &[u8] =
    include_bytes!("../../fieldglass-netcdf/tests/fixtures/fill_only_past_field_cap.nc");
const HUGE_FIXED_ARRAY: &[u8] =
    include_bytes!("../../fieldglass-netcdf/tests/fixtures/hdf5_fixed_array_huge_count.h5");
const AT_FIELD_CAP: &[u8] =
    include_bytes!("../../fieldglass-netcdf/tests/fixtures/fill_only_at_field_cap.nc");
const CHUNK_PAST_CEILING: &[u8] =
    include_bytes!("../../fieldglass-netcdf/tests/fixtures/hdf5_chunk_past_ceiling.h5");
const ZSTD_WIDE_WINDOW: &[u8] =
    include_bytes!("../../fieldglass-netcdf/tests/fixtures/hdf5_zstd_wide_window.h5");

/// The session's largest variable, by index, and its rank.
fn largest(session: &Session) -> (u32, usize) {
    let (index, var) = session
        .variables()
        .into_iter()
        .enumerate()
        .max_by_key(|(_, v)| v.dims.iter().map(|d| d.length).product::<u64>())
        .expect("a variable");
    (u32::try_from(index).expect("small index"), var.dims.len())
}

/// The refusal a slice of `bytes`' largest variable meets.
fn refusal(bytes: &[u8]) -> fieldglass::Error {
    let session = Session::open(bytes.to_vec()).expect("the file opens");
    let (index, rank) = largest(&session);
    assert_eq!(rank, 2);
    session
        .decode_slice(index, 0, 1, &Selection::new(), &DecodeOptions::default())
        .expect_err("a slice past the field cap is refused")
}

#[cfg(feature = "netcdf")]
#[test]
fn a_slice_of_a_2_9_gb_variable_is_refused() {
    let refused = refusal(&seed());
    // A valid file asked for too much at once, not a corrupt one: `decode`
    // would tell a host the file is broken.
    assert_eq!(refused.code(), "unsupported", "{refused:?}");
    let message = refused.message();
    assert!(
        message.contains("asks for 146800704 values at once")
            && message.contains("more than the 67108864 one field may hold")
            && message.contains("The file may be fine, or it may be damaged."),
        "{message}"
    );
}

/// Inside the whole-variable budget, so the reader would read it whole, and
/// past the field cap, which is what the slice meets (#942).
#[cfg(feature = "netcdf")]
#[test]
fn a_slice_past_the_field_cap_is_refused_inside_the_whole_variable_budget() {
    let refused = refusal(PAST_FIELD_CAP);
    assert_eq!(refused.code(), "unsupported", "{refused:?}");
    assert!(
        refused
            .message()
            .contains("asks for 100000000 values at once"),
        "{refused}"
    );
}

/// The worst case the reader accepts: a plane of exactly `MAX_FIELD_POINTS`.
/// It draws, natively and on the 32-bit browser target.
#[cfg(feature = "netcdf")]
#[test]
fn a_slice_at_the_field_cap_draws() {
    let session = Session::open(AT_FIELD_CAP.to_vec()).expect("the file opens");
    let (index, _) = largest(&session);
    let field = session
        .decode_slice(index, 0, 1, &Selection::new(), &DecodeOptions::default())
        .expect("a plane at the field cap draws");
    assert_eq!((field.ni, field.nj), (8192, 8192));
    // Every value is the `_FillValue`, so every cell is masked.
    assert_eq!(field.mask.len(), 8192 * 8192);
    assert_eq!(field.stats.valid_count, 0);
}

/// A Zarr slice past the field cap reaches a host as the same `unsupported`
/// a NetCDF one does: both are core's one refusal (#942).
#[cfg(feature = "zarr")]
#[test]
fn a_zarr_slice_past_the_field_cap_is_unsupported_too() {
    use fieldglass::MemoryObjects;

    let objects = MemoryObjects::from_iter([
        (".zgroup", br#"{"zarr_format": 2}"#.to_vec()),
        (
            "t/.zarray",
            br#"{"zarr_format": 2, "shape": [10000, 10000], "chunks": [1000, 1000],
                "dtype": "<f4", "fill_value": 1.5, "compressor": null, "filters": null,
                "order": "C"}"#
                .to_vec(),
        ),
    ]);
    let session = Session::open_store(objects).expect("the store opens");
    let (index, rank) = largest(&session);
    assert_eq!(rank, 2);
    let refused = session
        .decode_slice(index, 0, 1, &Selection::new(), &DecodeOptions::default())
        .expect_err("a slice past the field cap is refused");
    assert_eq!(refused.code(), "unsupported", "{refused:?}");
    assert!(
        refused
            .message()
            .contains("asks for 100000000 values at once"),
        "{refused}"
    );
}

/// A line through a dataset whose Fixed Array index counts 2^34 chunks is
/// inside the field cap, so it reaches the index; the index is refused rather
/// than sized from that count, which used to abort the process, and on
/// `wasm32` trap (#939 review).
#[cfg(feature = "netcdf")]
#[test]
fn a_line_through_a_hostile_fixed_array_is_refused_not_allocated() {
    let session = Session::open(HUGE_FIXED_ARRAY.to_vec()).expect("the file opens");
    let (index, rank) = largest(&session);
    assert_eq!(rank, 2);
    let refused = session
        .decode_line(
            index,
            1,
            &held_at(&session, index, &[1], &[3, 0]),
            &DecodeOptions::default(),
        )
        .expect_err("the index is refused");
    assert!(refused_hostile_count(&refused.message()), "{refused}");
    // A limit of this reader, not damage it found (#2508).
    if cfg!(target_pointer_width = "64") {
        assert_eq!(refused.code(), "unsupported", "{refused:?}");
    }
}

/// A slice of the same damaged file asks for 2^34 values, the extent its
/// patched dataspace states, and meets the one-field cap before the index.
/// The file is damaged, so the refusal must not call it fine (#2508).
#[cfg(feature = "netcdf")]
#[test]
fn a_slice_of_a_damaged_extent_does_not_call_the_file_fine() {
    let refused = refusal(HUGE_FIXED_ARRAY);
    assert_eq!(refused.code(), "unsupported", "{refused:?}");
    let message = refused.message();
    assert!(
        message.starts_with(
            "this read asks for 17179869184 values at once, more than the 67108864 one \
             field may hold. The file may be fine, or it may be damaged."
        ),
        "{message}"
    );
}

/// The refusal a 2^34-entry Fixed Array meets: the chunk-grid cap, or on a
/// 32-bit target, earlier, the entry count itself, which does not fit its
/// address space. Either is an error rather than an allocation.
///
/// The cap is a limit of this reader on a count the file states, which this
/// damaged file states as readily as a valid file of 2^34 chunks would, so it
/// says the file may be fine or damaged (#2508).
fn refused_hostile_count(message: &str) -> bool {
    message.starts_with(
        "this file has more than 1048576 chunks in one HDF5 Fixed Array chunk index, \
         which is more than this reader holds at once. The file may be fine, or it \
         may be damaged.",
    ) || (cfg!(target_pointer_width = "32")
        && message.contains("17179869184 does not fit this target's address space"))
}

/// A 4 × 4 variable stored in compressed chunks too large to decode is
/// refused as `unsupported`, not as a corrupt file, for a slice and a line
/// alike (#970). Before, the reader inflated 256 MiB of the chunk and failed
/// with a parse error the session reported as `decode`.
#[cfg(feature = "netcdf")]
#[test]
fn a_variable_in_chunks_too_large_to_decode_is_unsupported() {
    let session = Session::open(CHUNK_PAST_CEILING.to_vec()).expect("the file opens");
    for (name, says) in [
        (
            "zstd_f8_past_ceiling",
            "stored in chunks that decode to 320.0 MiB each",
        ),
        (
            "deflate_f8_bomb",
            "stored in chunks that decode to 320.0 MiB each",
        ),
        (
            "zstd_f4_past_field_cap",
            "asks for 268435456 values at once",
        ),
    ] {
        let var = session
            .variables()
            .into_iter()
            .find(|v| v.name.trim_start_matches('/') == name)
            .unwrap_or_else(|| panic!("{name} is listed"));
        let options = DecodeOptions::default();
        let slice = session
            .decode_slice(var.index, 0, 1, &Selection::new(), &options)
            .expect_err("a slice is refused");
        let line = session
            .decode_line(
                var.index,
                1,
                &held_at(&session, var.index, &[1], &[2, 0]),
                &options,
            )
            .expect_err("a line is refused");
        for refused in [slice, line] {
            assert_eq!(refused.code(), "unsupported", "{name}: {refused:?}");
            let message = refused.message();
            assert!(
                message.contains(says)
                    && message.contains("The file may be fine, or it may be damaged."),
                "{name}: {message}"
            );
        }
    }
}

/// A zstd chunk whose frame states a window far past the chunk is refused as
/// `unsupported`, for a slice and a line alike (#989): a frame may legally
/// state a window wider than its content, so the file is not called corrupt.
/// The reader-level test, with what the read allocates, is
/// `fieldglass-netcdf`'s `tests/hdf5_codec_bombs.rs`.
#[cfg(feature = "netcdf")]
#[test]
fn a_zstd_window_too_large_to_keep_is_unsupported() {
    let session = Session::open(ZSTD_WIDE_WINDOW.to_vec()).expect("the file opens");
    let var = session
        .variables()
        .into_iter()
        .find(|v| v.name.trim_start_matches('/') == "zstd_wide_window")
        .expect("zstd_wide_window is listed");
    let options = DecodeOptions::default();
    let slice = session
        .decode_slice(var.index, 0, 1, &Selection::new(), &options)
        .expect_err("a slice is refused");
    let line = session
        .decode_line(
            var.index,
            1,
            &held_at(&session, var.index, &[1], &[2, 0]),
            &options,
        )
        .expect_err("a line is refused");
    for refused in [slice, line] {
        assert_eq!(refused.code(), "unsupported", "{refused:?}");
        let message = refused.message();
        assert!(
            message.contains("zstd chunks ask to keep 64.0 MiB of history")
                && message.contains("more than the 8.0 MiB")
                && message.contains("The file may be fine, or it may be damaged."),
            "{message}"
        );
    }
}

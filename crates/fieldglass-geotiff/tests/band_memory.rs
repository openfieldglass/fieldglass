//! What an open keeps for a file's bands is bounded by the bytes the file
//! holds, not by the samples it states (#2519).
//!
//! `SamplesPerPixel` is one short and an IFD of about 90 bytes can state
//! 65,535 samples, and a file may chain thousands of such IFDs. Each image
//! used to get a band list, an unpacking rule and a scale and offset for
//! every band, about 90 bytes a band, so a 92 KB file of 1,024 images took
//! 5.9 GB to open. Now an image keeps a rule only for a band whose
//! `GDAL_METADATA` gives it a scale or offset of its own, and its other
//! bands share one.
//!
//! A tracking global allocator records the most heap live on this thread
//! while armed, so tests on other threads cannot add to it. Each file is
//! built before arming.

mod common;

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use common::*;
use fieldglass_core::ByteSource;
use fieldglass_core::array::ArraySource;
use fieldglass_geotiff::{BAND_DATA, GeoTiffArrays};

struct Tracking;

thread_local! {
    static ARMED: Cell<bool> = const { Cell::new(false) };
    static LIVE: Cell<i64> = const { Cell::new(0) };
    static PEAK: Cell<i64> = const { Cell::new(0) };
}

fn note(grown: i64) {
    // `try_with`: the allocator also runs while thread-locals are torn down.
    let _ = ARMED.try_with(|armed| {
        if armed.get() {
            let _ = LIVE.try_with(|live| {
                let now = live.get() + grown;
                live.set(now);
                let _ = PEAK.try_with(|peak| peak.set(peak.get().max(now)));
            });
        }
    });
}

fn size(n: usize) -> i64 {
    i64::try_from(n).unwrap_or(i64::MAX)
}

// SAFETY: every method forwards to `System` unchanged; tracking touches only
// const-initialized thread-locals, which never allocate.
unsafe impl GlobalAlloc for Tracking {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        note(size(layout.size()));
        // SAFETY: the caller's contract for `alloc`, passed through.
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        note(size(layout.size()));
        // SAFETY: as above.
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        note(size(new_size) - size(layout.size()));
        // SAFETY: as above.
        unsafe { System.realloc(ptr, layout, new_size) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        note(-size(layout.size()));
        // SAFETY: as above.
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Tracking = Tracking;

/// The most heap live on this thread, above what was live when `f` began,
/// while `f` runs, its result included.
fn peak_heap_in<R>(f: impl FnOnce() -> R) -> (u64, R) {
    LIVE.with(|l| l.set(0));
    PEAK.with(|p| p.set(0));
    ARMED.with(|a| a.set(true));
    let result = f();
    ARMED.with(|a| a.set(false));
    let peak = PEAK.with(Cell::get);
    (u64::try_from(peak).unwrap_or(0), result)
}

/// The samples each image states: the most `SamplesPerPixel` can.
const SAMPLES: u64 = 65_535;

/// `images` IFDs, each a 1x1 image of 65,535 8-bit samples, Deflate, every
/// one's strip the same zlib stream of those samples, as the files #2519
/// was found with are.
fn many_images(images: usize) -> Vec<u8> {
    let entries = vec![
        e(256, LONG, &[1]),
        e(257, LONG, &[1]),
        e(258, SHORT, &[8]),
        e(259, SHORT, &[8]),
        e(273, LONG, &[0]),
        e(277, SHORT, &[SAMPLES]),
        e(279, LONG, &[0]),
    ];
    let mut built = build(CLASSIC_LE, &vec![entries; images]);
    let stream = miniz_oxide::deflate::compress_to_vec_zlib(&[0; SAMPLES as usize], 10);
    let at = built.bytes.len() as u64;
    built.bytes.extend_from_slice(&stream);
    for ifd in 0..images {
        built.set_value_field(ifd, 4, at);
        built.set_value_field(ifd, 6, stream.len() as u64);
    }
    built.bytes
}

/// What a listing asks of each image: its array, and the rule its bands
/// share, over the whole array as a host asks (#2507).
fn list<S: ByteSource>(arrays: &GeoTiffArrays<S>) -> usize {
    arrays
        .group()
        .arrays
        .iter()
        .filter(|array| {
            arrays
                .unpacking(&array.name, &[0..SAMPLES, 0..1, 0..1])
                .is_some()
        })
        .count()
}

/// Opening a file of images of 65,535 samples each, and listing it, keeps
/// heap in proportion to the file's bytes: at most 64 bytes for each, which
/// is a few kilobytes an image. Before, each image held 65,535 bands' rules,
/// about 6 MB, from 90 bytes of file.
#[test]
fn opening_many_images_of_many_samples_keeps_heap_in_proportion_to_the_file() {
    for images in [1, 8, 64] {
        let bytes = many_images(images);
        let len = bytes.len() as u64;
        let (peak, listed) = peak_heap_in(|| {
            let arrays = GeoTiffArrays::open(bytes.as_slice()).expect("opens");
            list(&arrays)
        });
        assert_eq!(listed, images, "every image is listed, with one rule");
        assert!(
            peak <= 64 * len,
            "{images} images: {peak} bytes of heap for a file of {len}"
        );
    }
}

/// Every band of such an image is still on its `band` axis, and each
/// unpacks by the image's rule: the bound leaves no band out.
#[test]
fn every_band_of_many_images_is_listed_and_unpacked() {
    let bytes = many_images(3);
    let arrays = GeoTiffArrays::open(bytes.as_slice()).expect("opens");
    assert_eq!(arrays.group().arrays.len(), 3);
    assert_eq!(arrays.group().dimensions[0].length, SAMPLES);
    for array in &arrays.group().arrays {
        for band in [0, 1, SAMPLES / 2, SAMPLES - 1] {
            let rule = arrays
                .unpacking(&array.name, &[band..band + 1, 0..1, 0..1])
                .expect("a band's rule");
            assert_eq!((rule.scale(), rule.offset()), (1.0, 0.0));
        }
        assert!(
            arrays
                .unpacking(&array.name, &[SAMPLES..SAMPLES + 1, 0..1, 0..1])
                .is_none()
        );
    }
    let values = arrays
        .read_region_physical(BAND_DATA, &[SAMPLES - 2..SAMPLES, 0..1, 0..1])
        .expect("reads");
    assert_eq!(values, [Some(0.0), Some(0.0)]);
}

/// The fuzz seed of such images, from the corpus (see `fixtures/NOTICE.md`):
/// 256 of them, 23 KB, the first size #2519 was measured at.
const SEED: &[u8] = include_bytes!("fuzz_seeds/many_images_of_65535_samples.tif");

/// The seed is what [`many_images`] builds, so its provenance is this file,
/// and it opens in proportion too.
#[test]
fn the_fuzz_seed_is_256_such_images_and_opens_in_proportion() {
    assert!(SEED == many_images(256).as_slice(), "the seed has drifted");
    let (peak, listed) = peak_heap_in(|| {
        let arrays = GeoTiffArrays::open(SEED).expect("opens");
        list(&arrays)
    });
    assert_eq!(listed, 256);
    assert!(peak <= 64 * SEED.len() as u64, "{peak} bytes of heap");
}

/// The GDAL metadata of `items`, each `(sample, role, value)`.
fn metadata(items: &[(u16, &str, &str)]) -> String {
    let mut xml = String::from("<GDALMetadata>");
    for (sample, role, value) in items {
        xml.push_str(&format!(
            r#"<Item name="{role}" sample="{sample}" role="{role}">{value}</Item>"#
        ));
    }
    xml + "</GDALMetadata>"
}

/// A 1x1 image of six 8-bit samples (0 to 5, from the data area's ramp)
/// whose `ExtraSamples` make sample 4 alpha, with the `GDAL_METADATA` of
/// `items`. Its bands are samples 0, 1, 2, 3 and 5.
fn six_samples(items: &[(u16, &str, &str)]) -> Vec<u8> {
    let mut entries = strip_image(CLASSIC_LE, 1, 1, 6);
    entries.push(e(258, SHORT, &[8]));
    entries.push(e(277, SHORT, &[6]));
    entries.push(e(338, SHORT, &[0, 2, 0]));
    entries.push(text(42112, &metadata(items)));
    build(CLASSIC_LE, &[entries]).bytes
}

/// A band keeps a rule of its own only when its scale or offset is its own,
/// and it is found by its band number, which counts past the alpha sample:
/// the metadata of sample 5 is band 4's, and the alpha sample's is no
/// band's.
#[test]
fn a_band_of_its_own_scale_or_offset_is_found_by_its_band_number() {
    let bytes = six_samples(&[
        (1, "scale", "1"),
        (2, "offset", "2"),
        (3, "offset", "2"),
        (4, "scale", "7"),
        (5, "scale", "3"),
        (9, "scale", "5"),
    ]);
    let arrays = GeoTiffArrays::open(bytes.as_slice()).expect("opens");
    assert_eq!(arrays.group().dimensions[0].length, 5);
    let rule = |bands: std::ops::Range<u64>| {
        arrays
            .unpacking(BAND_DATA, &[bands, 0..1, 0..1])
            .map(|r| (r.scale(), r.offset()))
    };
    let expected = [(1.0, 0.0), (1.0, 0.0), (1.0, 2.0), (1.0, 2.0), (3.0, 0.0)];
    for (band, &pair) in expected.iter().enumerate() {
        let band = band as u64;
        assert_eq!(rule(band..band + 1), Some(pair), "band {band}");
    }
    for (bands, pair) in [
        (0..2, Some((1.0, 0.0))),
        (2..4, Some((1.0, 2.0))),
        (1..3, None),
        (2..5, None),
        (3..5, None),
        (0..5, None),
        (4..6, None),
        (2..2, None),
        (5..6, None),
    ] {
        assert_eq!(rule(bands.clone()), pair, "{bands:?}");
    }
    let values = arrays
        .read_region_physical(BAND_DATA, &[0..5, 0..1, 0..1])
        .expect("reads");
    assert_eq!(
        values,
        [Some(0.0), Some(1.0), Some(4.0), Some(5.0), Some(15.0)]
    );
    let tail = arrays
        .read_region_physical(BAND_DATA, &[3..5, 0..1, 0..1])
        .expect("reads");
    assert_eq!(tail, [Some(5.0), Some(15.0)]);
    let attributes = &arrays.group().arrays[0].attributes;
    assert!(
        !attributes
            .iter()
            .any(|a| a.name == "scale_factor" || a.name == "add_offset"),
        "{attributes:?}"
    );
}

/// When every band states the same scale, every band holds it, the array
/// states it, and one rule covers the whole array. When every band but one
/// does, the one that says nothing has the shared scale of 1, and neither
/// holds.
#[test]
fn a_scale_every_band_states_is_the_arrays_and_one_short_is_not() {
    let all: Vec<(u16, &str, &str)> = [0, 1, 2, 3, 5].map(|s| (s, "scale", "2")).to_vec();
    let arrays = GeoTiffArrays::open(six_samples(&all)).expect("opens");
    let attributes = &arrays.group().arrays[0].attributes;
    let scale = attributes.iter().find(|a| a.name == "scale_factor");
    assert_eq!(scale.and_then(|a| a.value.number()), Some(2.0));
    let rule = arrays.unpacking(BAND_DATA, &[0..5, 0..1, 0..1]);
    assert_eq!(rule.map(|r| r.scale()), Some(2.0));

    let arrays = GeoTiffArrays::open(six_samples(&all[1..])).expect("opens");
    let attributes = &arrays.group().arrays[0].attributes;
    assert!(!attributes.iter().any(|a| a.name == "scale_factor"));
    assert_eq!(arrays.unpacking(BAND_DATA, &[0..5, 0..1, 0..1]), None);
    let rule = arrays.unpacking(BAND_DATA, &[1..5, 0..1, 0..1]);
    assert_eq!(rule.map(|r| r.scale()), Some(2.0));
}

//! Work over a count a file states, `SamplesPerPixel` above all, costs in
//! proportion to the samples or to the bytes, not to the samples times
//! either (#2507). `SamplesPerPixel` is one short, so a file of a few
//! hundred bytes can state 65,535 samples, each of which takes its
//! `BitsPerSample` and `SampleFormat` with the crate's repair of a short
//! list (#2470).
//!
//! Each case is timed as a scaling: eight times the samples cost under 24
//! times the time, where a cost of the samples squared is 64 times.

mod common;

use common::*;
use fieldglass_core::array::ArraySource;
use fieldglass_geotiff::{BAND_DATA, GeoTiffArrays, Tiff};

/// The four regression inputs the parse fuzz target timed out on (#2507),
/// each a file stating 47,361 to 65,535 samples, with one `BitsPerSample`
/// and one `SampleFormat` value for all, and a `GDAL_NODATA` text, copied
/// from the fuzz corpus so the packaged crate holds them (see
/// `fixtures/NOTICE.md`).
const TIMEOUTS: [&[u8]; 4] = [
    include_bytes!("fuzz_seeds/timeout-114916a9628e182a111474f99d7cc914041de1ff"),
    include_bytes!("fuzz_seeds/timeout-447592a92439f24204f4dac9efa1a49161e3413d"),
    include_bytes!("fuzz_seeds/timeout-9aad329daff4569665d135f994ff2f010410d3ce"),
    include_bytes!("fuzz_seeds/timeout-fe91cad7ea706b3d4be41b7e8b752ae161d3c6cd"),
];

/// A one-pixel image of `samples` 8-bit samples, the one `BitsPerSample`
/// value given for all, with `extra` of them alpha and the no-data text
/// `nodata`.
fn many_samples(samples: u64, extra: u64, nodata: &str) -> Vec<u8> {
    let mut entries = strip_image(CLASSIC_LE, 1, 1, DATA_LEN);
    entries.push(e(258, SHORT, &[8]));
    entries.push(e(277, SHORT, &[samples]));
    if extra > 0 {
        let alpha: Vec<u64> = (0..extra).map(|_| 2).collect();
        entries.push(e(338, SHORT, &alpha));
    }
    entries.push(text(42113, nodata));
    build(CLASSIC_LE, &[entries]).bytes
}

/// Every band of an image gets its unpacking rule, which holds the image's
/// fill: found once for the image, not once per band. Found per band, each
/// band read its sample type over every sample and parsed the no-data text
/// again, so 65,535 samples took the samples squared, and a long text the
/// samples times its length. Here the samples and the text grow together.
#[test]
fn the_bands_of_many_samples_are_described_in_proportion() {
    let file_of = |samples: u64| many_samples(samples, 0, &"1".repeat(samples as usize));
    let describe = |bytes: &[u8]| {
        let arrays = GeoTiffArrays::open(bytes.to_vec()).expect("opens");
        arrays.unpacking(BAND_DATA, &[0..1, 0..1, 0..1]).is_some()
    };
    let (small, big) = (file_of(4096), file_of(32_768));
    for bytes in [&small, &big] {
        assert!(describe(bytes));
    }
    let (small, big) = alternating(9, 36, || describe(&small), || describe(&big));
    assert_scales_linearly("bands of many samples", 8, small, big);
}

/// The bands are the samples that are not alpha, picked out once each, not
/// by searching every alpha sample for each one.
#[test]
fn many_alpha_samples_are_left_out_in_proportion() {
    let file_of = |samples: u64| many_samples(samples, samples / 2, "");
    let bands = |bytes: &[u8]| {
        let arrays = GeoTiffArrays::open(bytes.to_vec()).expect("opens");
        arrays.group().dimensions[0].length
    };
    let (small, big) = (file_of(4096), file_of(32_768));
    assert_eq!(bands(&small), 2048);
    assert_eq!(bands(&big), 16_384);
    let (small, big) = alternating(9, 36, || bands(&small), || bands(&big));
    assert_scales_linearly("alpha samples", 8, small, big);
}

/// Reading every band of an image with an alpha sample picks the bands out
/// of the samples read by looking each one up, not by searching every band
/// for it.
#[test]
fn every_band_of_an_image_with_alpha_is_read_in_proportion() {
    // Planar, so each sample's byte is a strip of its own in the data area.
    let file_of = |samples: u64| {
        let mut entries = planar_entries(samples, 8);
        entries.push(e(338, SHORT, &[2]));
        build(CLASSIC_LE, &[entries]).bytes
    };
    let read = |bytes: &[u8]| {
        let arrays = GeoTiffArrays::open(bytes.to_vec()).expect("opens");
        let bands = arrays.group().dimensions[0].length;
        arrays
            .read_region(BAND_DATA, &[0..bands, 0..1, 0..1])
            .expect("reads")
            .len()
    };
    let (small, big) = (file_of(4096), file_of(32_768));
    assert_eq!(read(&small), 4095);
    assert_eq!(read(&big), 32_767);
    let (small, big) = alternating(9, 36, || read(&small), || read(&big));
    assert_scales_linearly("bands of an image with alpha", 8, small, big);
}

/// A planar image of `samples` samples of `bits` bits, a strip for each.
fn planar(samples: u64, bits: u64) -> Vec<u8> {
    build(CLASSIC_LE, &[planar_entries(samples, bits)]).bytes
}

/// The entries of [`planar`]'s image.
fn planar_entries(samples: u64, bits: u64) -> Vec<E> {
    let start = data(false);
    let n = samples as usize;
    vec![
        e(256, LONG, &[1]),
        e(257, LONG, &[1]),
        e(258, SHORT, &[bits]),
        e(273, LONG, &vec![start; n]),
        e(277, SHORT, &[samples]),
        e(279, LONG, &vec![1; n]),
        e(284, SHORT, &[2]),
    ]
}

/// A planar image of `samples` one-byte samples has a strip per sample, and
/// each strip's decode checks the samples' types: over the values the tags
/// hold, not over every sample, so reading every strip costs in proportion
/// to the strips. So does refusing every strip of a type this crate doesn't
/// read, whose refusal names the samples' types.
#[test]
fn every_strip_of_a_planar_image_of_many_samples_is_read_in_proportion() {
    let read_all = |bytes: &[u8]| {
        let tiff = Tiff::read(bytes).expect("reads");
        let ifd = &tiff.ifds()[0];
        (0..ifd.blocks().len())
            .filter(|&i| ifd.read_block(bytes, i).is_ok())
            .count()
    };
    let (small, big) = (planar(2048, 8), planar(16_384, 8));
    assert_eq!(read_all(&small), 2048);
    assert_eq!(read_all(&big), 16_384);
    let (small, big) = alternating(9, 36, || read_all(&small), || read_all(&big));
    assert_scales_linearly("strips of a planar image", 8, small, big);

    let refusal = Tiff::read(&planar(3, 12)).unwrap().ifds()[0]
        .decode_refusal()
        .unwrap()
        .to_string();
    assert!(
        refusal.contains("12-bit unsigned integer samples are not decoded"),
        "{refusal}"
    );
    let (small, big) = (planar(2048, 12), planar(16_384, 12));
    let (small, big) = alternating(9, 36, || read_all(&small), || read_all(&big));
    assert_scales_linearly("refused strips of a planar image", 8, small, big);
}

/// The fuzz inputs that found this read whole as the fuzz target reads them
/// up to their arrays: the structure, then every image as an array with its
/// fill and band metadata.
#[test]
fn the_fuzz_timeouts_list_their_arrays() {
    for bytes in TIMEOUTS {
        let Ok(tiff) = Tiff::read(bytes) else {
            continue;
        };
        let arrays = GeoTiffArrays::new(bytes, tiff);
        for array in &arrays.group().arrays {
            let ifd = arrays.ifd(&array.name).expect("an IFD");
            let _ = ifd.nodata();
        }
    }
}

/// Reading every band of an image with many alpha samples and an internal
/// mask finds each band's sample by a search of the alpha samples, not by
/// walking them, since the bands are no longer listed one by one (#2519).
#[test]
fn every_band_of_an_image_with_alpha_and_a_mask_is_masked_in_proportion() {
    // Every sample extra, every other one alpha, so each band has alpha
    // samples below it, half of them at the last band. Each sample is 255
    // (opaque), and a one-bit mask of one sample holds every cell valid.
    let file_of = |samples: u64| {
        let mut entries = vec![
            e(256, LONG, &[1]),
            e(257, LONG, &[1]),
            e(258, SHORT, &[8]),
            e(273, LONG, &[0]),
            e(277, SHORT, &[samples]),
            e(279, LONG, &[samples]),
        ];
        let alpha: Vec<u64> = (0..samples)
            .map(|i| if i % 2 == 0 { 2 } else { 0 })
            .collect();
        entries.push(e(338, SHORT, &alpha));
        let mask = vec![
            e(254, LONG, &[4]),
            e(256, LONG, &[1]),
            e(257, LONG, &[1]),
            e(258, SHORT, &[1]),
            e(262, SHORT, &[4]),
            e(273, LONG, &[0]),
            e(277, SHORT, &[1]),
            e(279, LONG, &[1]),
        ];
        let mut built = build(CLASSIC_LE, &[entries, mask]);
        let at = built.bytes.len() as u64;
        built
            .bytes
            .extend(std::iter::repeat_n(255, samples as usize));
        built.set_value_field(0, 3, at);
        built.set_value_field(1, 5, at);
        built.bytes
    };
    let read = |bytes: &[u8]| {
        let arrays = GeoTiffArrays::open(bytes.to_vec()).expect("opens");
        let bands = arrays.group().dimensions[0].length;
        arrays
            .read_region_physical(BAND_DATA, &[0..bands, 0..1, 0..1])
            .expect("reads")
            .iter()
            .filter(|v| v.is_some())
            .count()
    };
    let (small, big) = (file_of(4096), file_of(32_768));
    assert_eq!(read(&small), 2048);
    assert_eq!(read(&big), 16_384);
    let (small, big) = alternating(9, 36, || read(&small), || read(&big));
    assert_scales_linearly("bands of an image with alpha and a mask", 8, small, big);
}

//! libFuzzer target for the TIFF structure reader and the pixel decode.
//!
//! `Tiff::read` walks attacker-controlled offsets: the header's first-IFD
//! offset, each IFD's entry count and next-IFD offset, every entry's value
//! offset and count, and the strip and tile offset and byte-count arrays. Each
//! is bounded against the file before it is used. This drives the whole read
//! on arbitrary bytes, then walks everything the result exposes, so an index
//! the parser let through that the accessors trip over is found too.
//!
//! Then it decodes (#1977): every block of every IFD whose blocks are small
//! enough to decode many times a second, through `read_block`, and the whole
//! image through `read_region`. The stream, the predictor, the sample type
//! and the block grid are all the file's, so a decompressor that writes past
//! its block, a predictor that runs off a row, or a layout that indexes past
//! its buffer panics here.
//!
//! Then it presents what `Tiff::read` accepted as arrays (#1980):
//! `GeoTiffArrays::new`, every image's `nodata()` and `band_metadata`,
//! `stated_placement` on the image axes, and `read_region_physical` and
//! `unpacking` over each small enough image, so the per-band rules, the
//! `GDAL_METADATA` reader, the masks and the placement see the same hostile
//! files.

#![no_main]

use libfuzzer_sys::fuzz_target;

use fieldglass_geotiff::{Action, ArraySource, Block, BlockLayout, GeoTiffArrays, Ifd, Tiff};

/// Decode only IFDs whose blocks hold at most this many bytes, and images of
/// at most this many samples, so one input takes milliseconds, not the
/// seconds a 256 MiB block would. The limits themselves are tested in
/// `tests/decode.rs`.
const BLOCK_BYTES: u64 = 1 << 20;
const IMAGE_SAMPLES: u64 = 1 << 22;
/// The most blocks of one IFD decoded one at a time.
const BLOCKS: usize = 256;
/// The most IFDs of one input decoded, and images read in physical units.
/// An input can chain thousands of IFDs of 65,535 samples each (#2519), and
/// decoding every one took a minute under ASan; the structure and the
/// arrays of every IFD are still read. No other seed has more than 6 IFDs.
const DECODED: usize = 8;

fn block_bytes(ifd: &Ifd) -> Option<u64> {
    let (rows, columns) = match ifd.blocks().layout() {
        BlockLayout::Strips { rows_per_strip } => (rows_per_strip, ifd.width()),
        BlockLayout::Tiles { width, length } => (length, width),
        _ => return None,
    };
    rows.checked_mul(columns)?
        .checked_mul(u64::from(ifd.samples_per_pixel()))?
        .checked_mul(8)
}

fn decode(ifd: &Ifd, data: &[u8]) {
    if ifd.decode_refusal().is_some() || block_bytes(ifd).is_none_or(|b| b > BLOCK_BYTES) {
        return;
    }
    for index in 0..ifd.blocks().len().min(BLOCKS) {
        if let Ok(block) = ifd.read_block(data, index) {
            let (b, r, c) = (block.bands(), block.rows(), block.columns());
            // A block is cut to the image and holds exactly its cells.
            assert!(b.end <= u64::from(ifd.samples_per_pixel()));
            assert!(r.end <= ifd.height() && c.end <= ifd.width());
            let cells = (b.end - b.start) * (r.end - r.start) * (c.end - c.start);
            assert_eq!(block.samples().len() as u64, cells);
        }
    }
    let bands = u64::from(ifd.samples_per_pixel());
    let samples = ifd
        .width()
        .checked_mul(ifd.height())
        .and_then(|n| n.checked_mul(bands));
    if samples.is_some_and(|n| n <= IMAGE_SAMPLES) {
        let region = [0..bands, 0..ifd.height(), 0..ifd.width()];
        if let Ok(all) = ifd.read_region(data, &region) {
            assert_eq!(Some(all.len() as u64), samples);
        }
    }
}

/// Every image as an array: its description, fill, band metadata,
/// placement and, when it is small enough, its values in physical units.
///
/// `unreadable` is the IFD a problem says could not be read, if one does.
fn arrays(tiff: Tiff, data: &[u8], unreadable: Option<usize>) {
    let arrays = GeoTiffArrays::new(data, tiff);
    let names: Vec<String> = arrays
        .group()
        .arrays
        .iter()
        .map(|a| a.name.clone())
        .collect();
    let _ = arrays.undecodable();
    // `findings` holds its debug assertion that it lines up with the
    // problems; `left_out` names at most the IFD the chain ended at, by the
    // index it would have had, under a name no array or dimension has.
    let _ = arrays.findings();
    let left_out = arrays.left_out();
    assert!(left_out.len() <= 1, "{left_out:?}");
    if let Some(i) = unreadable {
        let named: Vec<&str> = left_out.iter().map(|l| l.name.as_str()).collect();
        assert_eq!(named, [format!("IFD {i}")], "{left_out:?}");
    }
    for entry in &left_out {
        assert!(!names.contains(&entry.name), "{}", entry.name);
        assert!(
            !arrays
                .group()
                .dimensions
                .iter()
                .any(|d| d.name == entry.name),
            "{}",
            entry.name
        );
        assert_eq!(
            entry.name,
            format!("IFD {}", arrays.tiff().ifds().len()),
            "{}",
            entry.reason
        );
    }
    for (n, name) in names.iter().enumerate() {
        let Some(ifd) = arrays.ifd(name) else {
            panic!("{name} has no IFD");
        };
        let _ = ifd.nodata();
        for band in 0..ifd.samples_per_pixel().min(16) {
            let _ = ifd.band_metadata(band).scale();
        }
        if let Some(Ok(placement)) = arrays.stated_placement(name, 1, 2) {
            let _ = placement.geometry.label();
        }
        // The `band` axis, which leaves out an alpha sample, so the region
        // reaches the alpha path rather than running past the axis.
        let band_dim = arrays.array(name).and_then(|a| a.dimensions.first());
        let Some(bands) = band_dim.and_then(|dim| {
            let dims = &arrays.group().dimensions;
            dims.iter().find(|d| d.name == *dim).map(|d| d.length)
        }) else {
            panic!("{name} has no band axis");
        };
        let region = [0..bands, 0..ifd.height(), 0..ifd.width()];
        let _ = arrays.unpacking(name, &region);
        // A reversed band range is refused and an empty one reads nothing;
        // neither panics.
        let _ = arrays.read_region(name, &[bands..0, 0..1, 0..1]);
        let _ = arrays.read_region_physical(name, &[bands..bands, 0..1, 0..1]);
        let _ = arrays.unpacking(name, &[0..1, 0..1, 0..1]);
        let samples = ifd
            .width()
            .checked_mul(ifd.height())
            .and_then(|n| n.checked_mul(bands));
        let small = n < DECODED
            && ifd.decode_refusal().is_none()
            && block_bytes(ifd).is_some_and(|b| b <= BLOCK_BYTES)
            && samples.is_some_and(|n| n <= IMAGE_SAMPLES);
        if small {
            if let Ok(values) = arrays.read_region_physical(name, &region) {
                assert_eq!(Some(values.len() as u64), samples);
            }
        }
    }
}

fuzz_target!(|data: &[u8]| {
    let Ok(tiff) = Tiff::read(data) else {
        return;
    };
    let size = data.len() as u64;
    for (n, ifd) in tiff.ifds().iter().enumerate() {
        let _ = (ifd.sample_type(), ifd.has_color_map(), ifd.jpeg_tables());
        let blocks = ifd.blocks();
        assert_eq!(blocks.iter().len(), blocks.len());
        if let Some(computed) = blocks.computed_byte_counts() {
            assert_eq!(computed.len(), blocks.len());
        }
        for block in blocks.iter() {
            if let Block::At(range) = block {
                // The parser promises every stored block lies in the file.
                assert!(range.end().is_some_and(|end| end <= size));
            }
        }
        for plane in 0..blocks.planes() {
            assert!(blocks.at(plane, blocks.down(), 0).is_none());
            assert!(blocks.at(plane, 0, 0).is_some());
        }
        if n < DECODED {
            decode(ifd, data);
        }
    }
    for image in tiff.images() {
        let _ = &tiff.ifds()[image.ifd()];
        let _ = image.mask().map(|m| &tiff.ifds()[m]);
        for overview in image.overviews() {
            let _ = &tiff.ifds()[overview.ifd()];
            let _ = overview.mask().map(|m| &tiff.ifds()[m]);
        }
    }
    for &i in tiff.unattached_ifds() {
        let _ = &tiff.ifds()[i];
    }
    // Exactly one of `ifd` and `unreadable_ifd` answers (#2439): `ifd` indexes
    // `ifds()`, and `unreadable_ifd` is one past the last listed, the IFD that
    // ended the chain, which `left_out` names.
    let mut unreadable = None;
    for problem in tiff.problems() {
        match (problem.ifd(), problem.unreadable_ifd()) {
            (Some(i), None) => {
                assert_eq!(tiff.ifds()[i].index(), i);
            }
            (None, Some(i)) => {
                assert_eq!(i, tiff.ifds().len(), "{problem}");
                assert_eq!(problem.action(), Action::ChainEnded, "{problem}");
                assert!(unreadable.replace(i).is_none(), "{problem}");
            }
            other => panic!("{other:?}: {problem}"),
        }
        let _ = problem.to_string();
    }
    arrays(tiff, data, unreadable);
});

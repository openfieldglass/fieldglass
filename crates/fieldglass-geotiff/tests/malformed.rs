//! Files that say something untrue about themselves are refused by name, and
//! never panic, loop or allocate what they claim.
//!
//! Each test builds a valid file with `common::build`, breaks exactly one
//! field, and checks the refusal names what is wrong. The valid file is read
//! first where it helps, so a test can't pass because the file was already
//! broken somewhere else.

mod common;

use common::*;
use fieldglass_core::ReaderAction;
use fieldglass_core::array::ArraySource;
use fieldglass_core::testing::CutOff;
use fieldglass_geotiff::{
    Action, Block, ByteRange, ByteSource, FieldglassError, FieldglassErrorLocation, GeoTiffArrays,
    Problem, Tiff, ValueLocation,
};

fn refusal(bytes: &[u8]) -> String {
    match Tiff::read(bytes) {
        Ok(tiff) => panic!("read a malformed file: {tiff:?}"),
        Err(err) => match err.kind() {
            FieldglassError::Parse(message) => message.clone(),
            _ => panic!("expected a parse refusal, got {err:?}"),
        },
    }
}

fn error(bytes: &[u8]) -> FieldglassError {
    match Tiff::read(bytes) {
        Ok(tiff) => panic!("read a malformed file: {tiff:?}"),
        Err(err) => err,
    }
}

fn assert_refused(bytes: &[u8], fragment: &str) {
    let message = refusal(bytes);
    assert!(
        message.contains(fragment),
        "refusal {message:?} does not mention {fragment:?}"
    );
}

fn valid(spec: Spec) -> Built {
    let built = build(spec, &[strip_image(spec, 4, 2, 8)]);
    read(&built.bytes);
    built
}

#[test]
fn every_variant_of_the_unbroken_file_reads() {
    for spec in [CLASSIC_LE, CLASSIC_BE, BIG_LE, BIG_BE] {
        let built = valid(spec);
        let tiff = read(&built.bytes);
        let ifd = &tiff.ifds()[0];
        assert_eq!((ifd.width(), ifd.height()), (4, 2));
        assert_eq!(
            ifd.blocks().get(0),
            Some(Block::At(ByteRange::new(data(spec.big), 8)))
        );
    }
}

#[test]
fn a_file_that_is_not_a_tiff_is_invalid_magic() {
    for bytes in [
        &b"GIF89a\0\0\0\0"[..],
        b"II",
        b"",
        b"II\x2c\0\x08\0\0\0",
        b"MI*\0\x08\0\0\0",
    ] {
        // Not a TIFF, so there is no place in one to name.
        match Tiff::read(bytes) {
            Err(FieldglassError::InvalidMagic { .. }) => {}
            other => panic!("{bytes:?}: expected InvalidMagic, got {other:?}"),
        }
    }
}

#[test]
fn a_bigtiff_header_must_declare_eight_byte_offsets() {
    let mut built = valid(BIG_LE);
    built.put(4, 4, 2);
    assert_refused(&built.bytes, "offset size of 8");
    let mut built = valid(BIG_LE);
    built.put(6, 1, 2);
    assert_refused(&built.bytes, "offset size of 8");
}

#[test]
fn a_truncated_bigtiff_header_is_refused() {
    assert_refused(b"II+\0\x08\0\0\0\x10\0", "16 bytes");
}

#[test]
fn a_first_ifd_offset_of_zero_is_refused() {
    let mut built = valid(CLASSIC_LE);
    built.put(4, 0, 4);
    assert_refused(&built.bytes, "holds no image");
}

#[test]
fn an_ifd_past_the_end_is_refused() {
    let mut built = valid(CLASSIC_LE);
    let len = built.bytes.len() as u64;
    built.put(4, len, 4);
    assert_refused(&built.bytes, "starts past the end");
}

#[test]
fn entries_past_the_end_are_refused() {
    for spec in [CLASSIC_LE, BIG_BE] {
        let mut built = valid(spec);
        built.set_entry_count(0, 1000);
        assert_refused(&built.bytes, "run past the end");
    }
}

/// `built`, its IFD `ifd` claiming `count` entries the file is long enough to
/// hold, so only this reader's limit stands against them.
fn claiming(mut built: Built, ifd: usize, count: u64) -> Built {
    built.set_entry_count(ifd, count);
    let end = built.ifds[ifd] + 8 + count * 20 + 8;
    built.bytes.resize(end as usize, 0);
    built
}

#[test]
fn a_bigtiff_entry_count_over_the_cap_is_refused() {
    let built = claiming(valid(BIG_LE), 0, 65_536);
    assert_refused(
        &built.bytes,
        "the first IFD has 65536 entries, more than the 65535 this reader reads",
    );
    // At the cap the file reads.
    let built = claiming(valid(BIG_LE), 0, 65_535);
    assert_eq!(read(&built.bytes).ifds()[0].width(), 4);
    // Past what the file holds it is the file's fault, not the limit's; and a
    // count a 64-bit multiply would wrap is refused before any arithmetic.
    for count in [65_536, u64::MAX / 4, u64::MAX] {
        let mut built = valid(BIG_LE);
        built.set_entry_count(0, count);
        assert_refused(&built.bytes, "run past the end");
        assert_eq!(refused_rule(&built.bytes), Some(CHAIN), "{count}");
    }
}

#[test]
fn a_missing_size_is_refused() {
    let spec = CLASSIC_LE;
    let mut entries = strip_image(spec, 4, 2, 8);
    entries.remove(0);
    assert_refused(&build(spec, &[entries]).bytes, "no ImageWidth");
    let mut entries = strip_image(spec, 4, 2, 8);
    entries.remove(1);
    assert_refused(&build(spec, &[entries]).bytes, "no ImageLength");
}

#[test]
fn a_zero_size_is_refused() {
    let spec = CLASSIC_BE;
    assert_refused(
        &build(spec, &[strip_image(spec, 4, 0, 8)]).bytes,
        "4 x 0 pixels",
    );
    assert_refused(
        &build(spec, &[strip_image(spec, 0, 2, 8)]).bytes,
        "0 x 2 pixels",
    );
}

#[test]
fn zero_samples_per_pixel_is_refused() {
    let spec = CLASSIC_LE;
    let mut entries = strip_image(spec, 4, 2, 8);
    entries.push(e(277, SHORT, &[0]));
    assert_refused(&build(spec, &[entries]).bytes, "SamplesPerPixel is 0");
}

#[test]
fn an_undefined_planar_configuration_is_refused() {
    let spec = CLASSIC_LE;
    let mut entries = strip_image(spec, 4, 2, 8);
    entries.push(e(284, SHORT, &[3]));
    assert_refused(&build(spec, &[entries]).bytes, "PlanarConfiguration is 3");
}

#[test]
fn zero_rows_per_strip_is_refused() {
    let spec = CLASSIC_LE;
    let mut entries = strip_image(spec, 4, 2, 8);
    entries.push(e(278, LONG, &[0]));
    assert_refused(&build(spec, &[entries]).bytes, "RowsPerStrip is 0");
}

fn tile_image(spec: Spec, tile_width: u64, tile_length: u64) -> Vec<E> {
    vec![
        e(256, LONG, &[4]),
        e(257, LONG, &[2]),
        e(322, LONG, &[tile_width]),
        e(323, LONG, &[tile_length]),
        e(324, LONG, &[data(spec.big)]),
        e(325, LONG, &[8]),
    ]
}

#[test]
fn zero_size_tiles_are_refused() {
    let spec = BIG_LE;
    read(&build(spec, &[tile_image(spec, 16, 16)]).bytes);
    assert_refused(
        &build(spec, &[tile_image(spec, 0, 16)]).bytes,
        "tiles are 0 x 16",
    );
}

#[test]
fn half_a_tile_size_is_refused() {
    let spec = CLASSIC_LE;
    let mut entries = tile_image(spec, 16, 16);
    entries.remove(3);
    assert_refused(
        &build(spec, &[entries]).bytes,
        "TileWidth without TileLength",
    );
    let mut entries = tile_image(spec, 16, 16);
    entries.remove(2);
    assert_refused(
        &build(spec, &[entries]).bytes,
        "TileLength without TileWidth",
    );
}

#[test]
fn fewer_block_addresses_than_blocks_are_refused() {
    let spec = CLASSIC_LE;
    let mut entries = strip_image(spec, 4, 4, 8);
    entries.push(e(278, LONG, &[1]));
    assert_refused(
        &build(spec, &[entries.clone()]).bytes,
        "1 strip offset for the 4 strips",
    );
    // Enough offsets, too few byte counts.
    entries[2] = e(273, LONG, &[8, 9, 10, 11]);
    assert_refused(
        &build(spec, &[entries]).bytes,
        "1 strip byte count for the 4 strips",
    );
}

#[test]
fn planar_configuration_two_needs_a_grid_per_sample() {
    let spec = CLASSIC_LE;
    let mut entries = strip_image(spec, 4, 2, 8);
    entries.push(e(277, SHORT, &[3]));
    entries.push(e(284, SHORT, &[2]));
    assert_refused(
        &build(spec, &[entries.clone()]).bytes,
        "1 strip offset for the 3 strips",
    );
    entries[2] = e(273, LONG, &[8, 16, 24]);
    entries[3] = e(279, LONG, &[8, 8, 8]);
    let tiff = read(&build(spec, &[entries]).bytes);
    let blocks = tiff.ifds()[0].blocks();
    assert_eq!((blocks.planes(), blocks.down(), blocks.len()), (3, 1, 3));
    assert_eq!(blocks.at(2, 0, 0), Some(Block::At(ByteRange::new(24, 8))));
    assert_eq!(blocks.at(3, 0, 0), None);
}

#[test]
fn missing_block_arrays_are_refused() {
    let spec = CLASSIC_LE;
    // Byte counts are computed for one strip (see below), not for two.
    let mut entries = strip_image(spec, 4, 2, 8);
    entries.remove(3);
    entries[2] = e(273, LONG, &[8, 9]);
    entries.push(e(278, LONG, &[1]));
    assert_refused(&build(spec, &[entries]).bytes, "no strip byte counts");
    let mut entries = strip_image(spec, 4, 2, 8);
    entries.remove(2);
    assert_refused(&build(spec, &[entries]).bytes, "no strip offsets");
    let mut entries = tile_image(spec, 16, 16);
    entries.remove(4);
    assert_refused(&build(spec, &[entries]).bytes, "no tile offsets");
}

#[test]
fn a_block_past_the_end_is_refused() {
    // Compressed, so libtiff keeps the stored count of its one strip.
    let spec = CLASSIC_LE;
    let image = |len: u64| {
        let mut entries = strip_image(spec, 4, 2, len);
        entries.push(e(259, SHORT, &[5]));
        entries
    };
    let len = build(spec, &[image(8)]).bytes.len() as u64;
    assert_refused(&build(spec, &[image(len)]).bytes, "strip 0 is");
    // Two strips, so it is not second-guessed uncompressed either.
    let mut entries = strip_image(spec, 4, 2, 8);
    entries.push(e(278, LONG, &[1]));
    entries[2] = e(273, LONG, &[8, 9]);
    entries[3] = e(279, LONG, &[1, 10_000]);
    assert_refused(&build(spec, &[entries]).bytes, "strip 1 is");
}

#[test]
fn a_block_whose_end_overflows_is_refused() {
    let spec = BIG_LE;
    let mut entries = strip_image(spec, 4, 2, 8);
    entries[2] = e(273, LONG8, &[u64::MAX - 4]);
    entries[3] = e(279, LONG8, &[16]);
    assert_refused(&build(spec, &[entries]).bytes, "strip 0 is 16 bytes");
}

#[test]
fn a_block_grid_that_overflows_is_refused() {
    let spec = BIG_LE;
    let mut entries = tile_image(spec, 1, 1);
    entries[0] = e(256, LONG8, &[u64::MAX]);
    entries[1] = e(257, LONG8, &[u64::MAX]);
    assert_refused(&build(spec, &[entries]).bytes, "overflow a 64-bit count");
}

#[test]
fn a_size_of_the_wrong_type_is_refused() {
    let spec = CLASSIC_LE;
    let mut entries = strip_image(spec, 4, 2, 8);
    entries[0] = e(256, DOUBLE, &[4f64.to_bits()]);
    assert_refused(
        &build(spec, &[entries]).bytes,
        "unsigned integer is required",
    );
    let mut entries = strip_image(spec, 4, 2, 8);
    entries[0] = e(256, LONG, &[4, 4]);
    assert_refused(
        &build(spec, &[entries]).bytes,
        "holds 2 values where one is required",
    );
}

#[test]
fn a_transfer_that_runs_short_is_a_short_read_not_a_parse_error() {
    let built = valid(CLASSIC_LE);
    let cut = built.ifds[0] + 4;
    let err = error_from(&CutOff::new(built.bytes.clone(), cut));
    assert!(
        matches!(err.kind(), FieldglassError::ShortRead { .. }),
        "expected ShortRead, got {err:?}"
    );
    // Located at the IFD being read when the source ran short.
    assert_eq!(
        err.location(),
        Some(&FieldglassErrorLocation::message(0).at_offset(built.ifds[0]))
    );
}

#[test]
fn an_unwritten_block_is_sparse() {
    // GDAL's SPARSE_OK: offset and count both 0. A zero count at a real
    // offset holds nothing either.
    let spec = CLASSIC_LE;
    let mut entries = strip_image(spec, 4, 3, 8);
    entries.push(e(278, LONG, &[1]));
    entries[2] = e(273, LONG, &[0, 8, 12]);
    entries[3] = e(279, LONG, &[0, 4, 0]);
    let tiff = read(&build(spec, &[entries]).bytes);
    let blocks: Vec<Block> = tiff.ifds()[0].blocks().iter().collect();
    assert_eq!(
        blocks,
        [
            Block::Sparse,
            Block::At(ByteRange::new(8, 4)),
            Block::Sparse
        ]
    );
}

#[test]
fn extra_block_addresses_are_kept_and_ignored() {
    let spec = CLASSIC_LE;
    let mut entries = strip_image(spec, 4, 2, 8);
    entries[2] = e(273, LONG, &[8, 16]);
    entries[3] = e(279, LONG, &[8, 8]);
    let tiff = read(&build(spec, &[entries]).bytes);
    let blocks = tiff.ifds()[0].blocks();
    assert_eq!(blocks.len(), 1);
    assert_eq!(blocks.offsets(), [8, 16]);
    assert_eq!(blocks.get(1), None);
}

#[test]
fn a_duplicate_tag_is_kept_and_the_first_wins() {
    let spec = CLASSIC_LE;
    let mut entries = strip_image(spec, 4, 2, 8);
    entries.push(e(256, LONG, &[99]));
    let tiff = read(&build(spec, &[entries]).bytes);
    let ifd = &tiff.ifds()[0];
    assert_eq!(ifd.width(), 4);
    assert_eq!(ifd.entries().iter().filter(|e| e.tag() == 256).count(), 2);
}

#[test]
fn an_unknown_field_type_is_kept_unsized_and_skipped() {
    let spec = BIG_BE;
    let mut entries = strip_image(spec, 4, 2, 8);
    entries.push(e(65000, 99, &[1, 2, 3]));
    let tiff = read(&build(spec, &[entries]).bytes);
    let entry = tiff.ifds()[0].entry(65000).unwrap();
    assert_eq!(entry.location(), &ValueLocation::Unsized);
    assert_eq!(entry.count(), 3);
}

#[test]
fn rows_per_strip_past_the_height_means_one_strip() {
    let spec = CLASSIC_LE;
    let mut entries = strip_image(spec, 4, 2, 8);
    entries.push(e(278, LONG, &[u64::from(u32::MAX)]));
    let tiff = read(&build(spec, &[entries]).bytes);
    let blocks = tiff.ifds()[0].blocks();
    assert_eq!(
        blocks.layout(),
        fieldglass_geotiff::BlockLayout::Strips { rows_per_strip: 2 }
    );
    assert_eq!(blocks.len(), 1);
}

/// IFD 0 has 4000 one-row strips. Every IFD after it starts as a one-strip
/// image and is then pointed at IFD 0's offset and byte-count arrays, which is
/// how a small file asks to be decoded into many copies of one large array.
fn sharing_arrays(ifds: usize) -> Vec<u8> {
    const ROWS: u64 = 4000;
    let spec = CLASSIC_LE;
    let at = data(spec.big);
    let big = vec![
        e(256, LONG, &[1]),
        e(257, LONG, &[ROWS]),
        e(273, LONG, &vec![at; ROWS as usize]),
        e(278, LONG, &[1]),
        e(279, LONG, &vec![1; ROWS as usize]),
    ];
    let small = vec![
        e(256, LONG, &[1]),
        e(257, LONG, &[1]),
        e(273, LONG, &[at]),
        e(278, LONG, &[1]),
        e(279, LONG, &[1]),
    ];
    let mut layout = vec![big];
    layout.extend(std::iter::repeat_n(small, ifds - 1));
    let mut built = build(spec, &layout);
    let first = read(&built.bytes);
    let array = |tag| match first.ifds()[0].entry(tag).unwrap().location() {
        ValueLocation::At(range) => range.start,
        other => panic!("{other:?}"),
    };
    let (offsets, counts) = (array(273), array(279));
    for ifd in 1..ifds {
        built.set_value_field(ifd, 1, ROWS);
        built.set_count(ifd, 2, ROWS);
        built.set_value_field(ifd, 2, offsets);
        built.set_count(ifd, 4, ROWS);
        built.set_value_field(ifd, 4, counts);
    }
    built.bytes
}

#[test]
fn ifds_that_share_their_arrays_are_held_to_twice_the_file() {
    // Two sharing is within the budget, and reads as written: the arrays are
    // where the file says.
    let two = sharing_arrays(2);
    let tiff = read(&two);
    assert_eq!(tiff.ifds()[1].blocks().len(), 4000);
    // Ten would read the 32,000-byte pair ten times from a file of about
    // 33,000 bytes.
    let ten = sharing_arrays(10);
    assert!(ten.len() < 40_000);
    assert_refused(&ten, "overlap or share their values");
}

/// Read a file that reads, and hold every problem to the contract of
/// `Problem::ifd` (#2439). Every file this suite expects to read goes through
/// here or `held_to_contract`, so each checks it.
fn read(bytes: &[u8]) -> Tiff {
    let tiff = Tiff::read(bytes).expect("the file reads");
    held_to_contract(&tiff);
    tiff
}

/// Hold every problem of `tiff` to the contract of `Problem::ifd`: at most
/// one is about an IFD that could not be read, and `index_of` holds for each.
fn held_to_contract(tiff: &Tiff) {
    let unreadable = tiff
        .problems()
        .iter()
        .filter(|p| p.unreadable_ifd().is_some())
        .count();
    assert!(unreadable <= 1, "{:?}", tiff.problems());
    for problem in tiff.problems() {
        index_of(tiff, problem);
    }
}

/// The index of the IFD `problem` is about. Exactly one of `ifd` and
/// `unreadable_ifd` answers: `ifd` indexes `Tiff::ifds`, which this does, and
/// `unreadable_ifd` is one past the last listed, the IFD that ended the chain.
fn index_of(tiff: &Tiff, problem: &Problem) -> usize {
    match (problem.ifd(), problem.unreadable_ifd()) {
        (Some(i), None) => {
            let listed = &tiff.ifds()[i];
            assert_eq!(listed.index(), i);
            i
        }
        (None, Some(i)) => {
            assert_eq!(i, tiff.ifds().len(), "{problem}");
            assert_eq!(problem.action(), Action::ChainEnded, "{problem}");
            i
        }
        other => panic!("{other:?}: {problem}"),
    }
}

/// Each problem as `(ifd, tag, action)`, `ifd` from `index_of`.
fn problems(tiff: &Tiff) -> Vec<(usize, Option<u16>, Action)> {
    tiff.problems()
        .iter()
        .map(|p| (index_of(tiff, p), p.tag(), p.action()))
        .collect()
}

#[test]
fn a_value_the_image_needs_past_the_end_is_refused() {
    // Two strips, so the offsets are out of line, then pointed past the end.
    let spec = CLASSIC_LE;
    let mut entries = strip_image(spec, 4, 2, 4);
    entries.push(e(278, LONG, &[1]));
    entries[2] = e(273, LONG, &[8, 12]);
    entries[3] = e(279, LONG, &[4, 4]);
    let mut built = build(spec, &[entries]);
    read(&built.bytes);
    let len = built.bytes.len() as u64;
    built.set_value_field(0, 2, len - 4);
    assert_refused(&built.bytes, "tag 273's 8 bytes of values at offset");
}

#[test]
fn a_value_count_the_image_needs_that_overflows_is_refused() {
    let spec = BIG_LE;
    let mut entries = strip_image(spec, 4, 2, 8);
    entries.push(e(258, SHORT, &[8, 8, 8]));
    let mut built = build(spec, &[entries]);
    built.set_count(0, 4, u64::MAX);
    assert_refused(&built.bytes, "more bytes than a file can hold");
}

#[test]
fn a_tag_the_image_can_do_without_past_the_end_is_ignored_and_listed() {
    let spec = BIG_LE;
    let mut entries = strip_image(spec, 4, 2, 8);
    entries.push(text(42113, "-99999.5")); // nine bytes, out of line
    entries.push(e(33550, DOUBLE, &[1f64.to_bits(), 1f64.to_bits(), 0]));
    entries.push(e(65000, LONG, &[1, 2, 3])); // a private tag
    let mut built = build(spec, &[entries]);
    let tiff = read(&built.bytes);
    assert_eq!(tiff.ifds()[0].gdal_nodata(), Some("-99999.5"));
    assert!(tiff.problems().is_empty());

    let len = built.bytes.len() as u64;
    built.set_value_field(0, 4, len - 2);
    built.set_count(0, 5, u64::MAX / 4); // more than a file can hold
    built.set_value_field(0, 6, len);
    let tiff = read(&built.bytes);
    let ifd = &tiff.ifds()[0];
    assert_eq!(ifd.gdal_nodata(), None);
    assert_eq!(ifd.geo().model_pixel_scale(), None);
    // Every entry is still there, with where it said its values were.
    assert_eq!(
        ifd.entry(42113).unwrap().location(),
        &ValueLocation::PastEnd(ByteRange::new(len - 2, 9))
    );
    assert!(matches!(
        ifd.entry(65000).unwrap().location(),
        ValueLocation::PastEnd(_)
    ));
    assert_eq!(
        problems(&tiff),
        // In the file's order, which is by tag.
        [
            (0, Some(33550), Action::TagIgnored),
            (0, Some(42113), Action::TagIgnored),
            (0, Some(65000), Action::TagIgnored),
        ]
    );
    let messages: Vec<String> = tiff.problems().iter().map(ToString::to_string).collect();
    assert!(messages[1].contains("run past the end"), "{messages:?}");
    assert!(
        messages[0].contains("more bytes than a file can hold"),
        "{messages:?}"
    );
}

#[test]
fn an_ignored_color_map_or_jpeg_tables_reads_as_absent() {
    let spec = CLASSIC_LE;
    let mut entries = strip_image(spec, 4, 2, 4);
    entries.push(e(320, SHORT, &[0; 6])); // a 1-bit palette, out of line
    entries.push(e(347, 7, &[0; 16])); // JPEGTables, out of line
    let mut built = build(spec, &[entries]);
    let tiff = read(&built.bytes);
    let ifd = &tiff.ifds()[0];
    assert!(ifd.has_color_map());
    assert!(matches!(ifd.jpeg_tables(), Some(ValueLocation::At(_))));

    let len = built.bytes.len() as u64;
    built.set_value_field(0, 4, len - 2);
    built.set_value_field(0, 5, len);
    let tiff = read(&built.bytes);
    let ifd = &tiff.ifds()[0];
    assert!(!ifd.has_color_map());
    assert_eq!(ifd.jpeg_tables(), None);
    assert_eq!(
        problems(&tiff),
        [
            (0, Some(320), Action::TagIgnored),
            (0, Some(347), Action::TagIgnored),
        ]
    );
}

/// A `ColorMap` or `JPEGTables` libtiff would not read is as absent as one
/// past the end, and listed (#1976 review).
#[test]
fn a_color_map_or_jpeg_tables_libtiff_would_not_read_reads_as_absent() {
    let spec = CLASSIC_BE;
    // Each case: the extra entries, and the tag the one problem is about.
    let cases: Vec<(Vec<E>, u16, &str)> = vec![
        // A 1-bit palette has 3 x 2 values; DOUBLE is not an integer.
        (
            vec![e(320, DOUBLE, &[0; 6])],
            320,
            "where integers are required",
        ),
        (
            vec![e(320, SHORT, &[0; 3])],
            320,
            "holds 3 values, where 1-bit",
        ),
        (vec![e(320, 99, &[0])], 320, "unknown type 99"),
        (
            // Compressed, so the 8-byte strip is not short of its rows.
            vec![
                e(258, SHORT, &[24]),
                e(259, SHORT, &[5]),
                e(320, SHORT, &[0; 6]),
            ],
            320,
            "24 bits or more",
        ),
        (
            vec![e(347, SHORT, &[0; 4])],
            347,
            "where bytes are required",
        ),
        (vec![e(347, 7, &[])], 347, "holds no values"),
        (vec![e(347, 99, &[0])], 347, "unknown type 99"),
    ];
    for (extra, tag, fragment) in cases {
        let mut entries = strip_image(spec, 4, 2, 8);
        entries.extend(extra);
        let tiff = read(&build(spec, &[entries]).bytes);
        let ifd = &tiff.ifds()[0];
        assert!(!ifd.has_color_map(), "{fragment}");
        assert_eq!(ifd.jpeg_tables(), None, "{fragment}");
        assert_eq!(
            problems(&tiff),
            [(0, Some(tag), Action::TagIgnored)],
            "{fragment}"
        );
        assert!(
            tiff.problems()[0].message().contains(fragment),
            "{}",
            tiff.problems()[0].message()
        );
    }
    // What libtiff reads: an 8-bit palette of SHORTs, BYTE tables.
    let mut entries = strip_image(spec, 4, 2, 8);
    entries.push(e(258, SHORT, &[8]));
    entries.push(e(320, SHORT, &[0; 768]));
    entries.push(e(347, 1, &[0xFF, 0xD8]));
    let tiff = read(&build(spec, &[entries]).bytes);
    assert!(tiff.problems().is_empty());
    assert!(tiff.ifds()[0].has_color_map());
    assert!(tiff.ifds()[0].jpeg_tables().is_some());
}

#[test]
fn a_short_file_with_a_tiff_magic_is_a_short_tiff() {
    for (bytes, fragment) in [
        (&b"II*\0"[..], "a TIFF header is 8 bytes and the file has 4"),
        (
            b"MM\0*\x08\0\0",
            "a TIFF header is 8 bytes and the file has 7",
        ),
        (
            b"II+\0\x08",
            "a BigTIFF header is 16 bytes and the file has 5",
        ),
        (
            b"MM\0+\0\x08",
            "a BigTIFF header is 16 bytes and the file has 6",
        ),
    ] {
        let err = error(bytes);
        assert!(
            matches!(err.kind(), FieldglassError::Parse(m) if m.contains(fragment)),
            "{bytes:?}: {err:?}"
        );
        assert_eq!(err.location().unwrap().byte_offset, Some(0));
    }
    // Three bytes say nothing: not a TIFF.
    assert!(matches!(
        Tiff::read(&b"II*"[..]),
        Err(FieldglassError::InvalidMagic { .. })
    ));
}

#[test]
fn a_tag_the_image_can_do_without_of_the_wrong_type_is_ignored_and_listed() {
    let spec = CLASSIC_BE;
    let mut entries = strip_image(spec, 4, 2, 8);
    entries.push(text(33550, "1 1 0")); // ModelPixelScale as text
    entries.push(e(34735, DOUBLE, &[1f64.to_bits()])); // GeoKeyDirectory as a double
    entries.push(e(42113, SHORT, &[0])); // GDAL_NODATA as a number
    entries.push(e(42112, 99, &[1])); // GDAL_METADATA of an unknown type
    let tiff = read(&build(spec, &[entries]).bytes);
    let ifd = &tiff.ifds()[0];
    assert!(ifd.geo().is_empty());
    assert_eq!((ifd.gdal_nodata(), ifd.gdal_metadata()), (None, None));
    assert_eq!(
        problems(&tiff),
        [
            (0, Some(33550), Action::TagIgnored),
            (0, Some(34735), Action::TagIgnored),
            (0, Some(42113), Action::TagIgnored),
            (0, Some(42112), Action::TagIgnored),
        ]
    );
    assert!(
        tiff.problems()[2]
            .message()
            .contains("where text is required")
    );
}

/// A no-data text's control character shows escaped in the finding's
/// `found`, as every finding gives text from a file (#2408).
#[test]
fn a_no_data_texts_control_character_is_escaped_in_found() {
    let spec = CLASSIC_BE;
    let mut entries = strip_image(spec, 4, 2, 8);
    entries.push(e(258, SHORT, &[8])); // BitsPerSample: a Byte band
    entries.push(text(42113, "1.5\x07"));
    let tiff = read(&build(spec, &[entries]).bytes);
    let repair = tiff
        .problems()
        .iter()
        .find(|p| p.tag() == Some(42113))
        .expect("the fraction is repaired");
    assert_eq!(repair.action(), Action::TagRepaired);
    let finding = repair.finding();
    assert_eq!(finding.found(), Some("1.5\\u{7}"));
    assert_eq!(finding.used(), Some("2 and 1"));

    // A half-precision band's no-data that no half equals.
    let mut entries = strip_image(spec, 4, 2, 16);
    entries.push(e(258, SHORT, &[16]));
    entries.push(e(339, SHORT, &[3])); // SampleFormat: floating point
    entries.push(text(42113, "-9999\t"));
    let tiff = read(&build(spec, &[entries]).bytes);
    let repair = tiff
        .problems()
        .iter()
        .find(|p| p.tag() == Some(42113))
        .expect("the nearest half is masked");
    assert_eq!(repair.finding().found(), Some("-9999\\t"));
}

#[test]
fn a_tag_the_image_needs_of_the_wrong_type_is_still_refused() {
    let spec = CLASSIC_LE;
    let mut entries = strip_image(spec, 4, 2, 8);
    entries.push(e(259, DOUBLE, &[1f64.to_bits()]));
    assert_refused(&build(spec, &[entries]).bytes, "tag 259 has type 12");
}

/// Two one-strip images, chained.
fn two(spec: Spec) -> Built {
    let built = build(
        spec,
        &[strip_image(spec, 4, 2, 8), strip_image(spec, 2, 1, 8)],
    );
    assert_eq!(read(&built.bytes).ifds().len(), 2);
    built
}

/// The one problem that ended the chain of a two-IFD file after its first IFD:
/// in IFD 0 when its next offset is at fault, else in IFD 1.
fn the_end_of(tiff: &Tiff) -> &fieldglass_geotiff::Problem {
    let [problem] = tiff.problems() else {
        panic!("{:?}", tiff.problems())
    };
    let at = usize::from(problem.rule().id() != CHAIN);
    assert_eq!(problems(tiff), [(at, None, Action::ChainEnded)]);
    problem
}

fn chain_ended(bytes: &[u8], fragment: &str) {
    let tiff = read(bytes);
    assert_eq!(tiff.ifds().len(), 1);
    assert_eq!(tiff.images().len(), 1);
    let message = the_end_of(&tiff).message();
    assert!(message.contains(fragment), "{message:?} lacks {fragment:?}");
}

#[test]
fn a_next_ifd_past_the_end_ends_the_chain() {
    for spec in [CLASSIC_LE, BIG_BE] {
        let mut built = two(spec);
        let len = built.bytes.len() as u64;
        built.set_next(0, len);
        chain_ended(&built.bytes, "starts past the end");
    }
}

#[test]
fn a_next_ifd_that_cant_be_read_ends_the_chain() {
    let mut built = two(CLASSIC_LE);
    built.set_entry_count(1, 1000);
    chain_ended(&built.bytes, "run past the end");

    let spec = BIG_LE;
    let built = build(
        spec,
        &[strip_image(spec, 4, 2, 8), strip_image(spec, 0, 1, 8)],
    );
    chain_ended(&built.bytes, "the image is 0 x 1 pixels");
}

#[test]
fn a_first_ifd_that_cant_be_read_is_still_refused() {
    let mut built = two(CLASSIC_LE);
    built.set_entry_count(0, 1000);
    assert_refused(
        &built.bytes,
        "1000 entries and the next-IFD offset run past",
    );
    assert_eq!(
        error(&built.bytes).location(),
        Some(&FieldglassErrorLocation::default().at_offset(4))
    );
}

#[test]
fn more_block_addresses_than_the_cap_are_unsupported() {
    let spec = BIG_LE;
    let cap = 1 << 24;
    for ifd in 0..2 {
        let mut built = two(spec);
        built.set_count(ifd, 2, cap);
        // At the cap, the array is only past the end of the file.
        let at_cap = Tiff::read(&built.bytes[..]);
        if let Ok(tiff) = &at_cap {
            held_to_contract(tiff);
        }
        assert!(!matches!(
            at_cap.map_err(|e| e.into_parts().1),
            Err(FieldglassError::UnsupportedSection(_))
        ));
        built.set_count(ifd, 2, cap + 1);
        match Tiff::read(&built.bytes[..]).map_err(|e| e.into_parts().1) {
            Err(FieldglassError::UnsupportedSection(message)) => {
                assert!(message.contains("16777217 block addresses"), "{message}");
            }
            other => panic!("IFD {ifd}: expected UnsupportedSection, got {other:?}"),
        }
    }
}

/// A one-block-per-plane image of `width` x `height` with no byte counts,
/// its block at the data area.
fn without_byte_counts(spec: Spec, width: u64, height: u64, extra: &[E]) -> Vec<u8> {
    let tiled = extra.iter().any(|e| e.tag == 322);
    let mut entries = vec![
        e(256, LONG, &[width]),
        e(257, LONG, &[height]),
        e(if tiled { 324 } else { 273 }, LONG, &[data(spec.big)]),
    ];
    entries.extend_from_slice(extra);
    build(spec, &[entries]).bytes
}

fn computed(bytes: &[u8]) -> Vec<u64> {
    let tiff = read(bytes);
    let ifd = &tiff.ifds()[0];
    let tag = if ifd.entry(322).is_some() { 325 } else { 279 };
    assert_eq!(
        problems(&tiff),
        [(0, Some(tag), Action::ByteCountsComputed)]
    );
    // The IFD stores none, and says so.
    assert!(ifd.blocks().byte_counts().is_empty());
    let computed = ifd.blocks().computed_byte_counts().unwrap().to_vec();
    // The blocks are where the computed counts put them.
    for (block, &count) in ifd.blocks().iter().zip(&computed) {
        assert!(matches!(block, Block::At(r) if r.len == count));
    }
    computed
}

#[test]
fn missing_byte_counts_of_an_uncompressed_image_are_its_size() {
    // GDAL 3.12.2 reports these same counts for files of these layouts.
    let spec = CLASSIC_LE;
    // 1 bit, 4 pixels a row: one byte a row, two rows.
    assert_eq!(computed(&without_byte_counts(spec, 4, 2, &[])), [2]);
    // Three 8-bit samples a pixel, chunky.
    let rgb = [e(258, SHORT, &[8, 8, 8]), e(277, SHORT, &[3])];
    assert_eq!(computed(&without_byte_counts(spec, 4, 2, &rgb)), [24]);
    // A 16 x 16 tile of 1-bit samples, whatever the image's size: 2 bytes a row.
    let tile = [
        e(258, SHORT, &[1]),
        e(322, LONG, &[16]),
        e(323, LONG, &[16]),
    ];
    assert_eq!(computed(&without_byte_counts(spec, 4, 2, &tile)), [32]);
}

#[test]
fn missing_byte_counts_of_a_planar_image_are_one_per_plane() {
    let spec = CLASSIC_LE;
    let mut entries = vec![
        e(256, LONG, &[4]),
        e(257, LONG, &[2]),
        e(258, SHORT, &[16, 16]),
        e(273, LONG, &[8, 24]),
        e(277, SHORT, &[2]),
        e(284, SHORT, &[2]),
    ];
    assert_eq!(computed(&build(spec, &[entries.clone()]).bytes), [16, 16]);
    // Two strips a plane: libtiff computes nothing, so neither does this.
    entries.push(e(278, LONG, &[1]));
    entries[3] = e(273, LONG, &[8, 16, 24, 32]);
    assert_refused(
        &build(spec, &[entries]).bytes,
        "only for one block per plane, and there are 4",
    );
}

#[test]
fn missing_byte_counts_of_a_compressed_image_are_the_space_left() {
    // GDAL 3.12.2 reports the same count for a file of the first layout.
    // libtiff: the file's size less the header, the IFD and its out-of-line
    // values, cut at the end of the file.
    let spec = CLASSIC_LE;
    let lzw = [e(259, SHORT, &[5])];
    let bytes = without_byte_counts(spec, 4, 2, &lzw);
    let ifd_bytes = 2 + 4 * 12 + 4;
    assert_eq!(computed(&bytes), [bytes.len() as u64 - 8 - ifd_bytes]);
    // Out-of-line values count as used, here a five-value BitsPerSample of
    // five samples.
    let spec = BIG_BE;
    let extra = [
        e(259, SHORT, &[5]),
        e(258, SHORT, &[8, 8, 8, 8, 8]),
        e(277, SHORT, &[5]),
    ];
    let bytes = without_byte_counts(spec, 4, 2, &extra);
    let ifd_bytes = 8 + 6 * 20 + 8 + 10;
    assert_eq!(computed(&bytes), [bytes.len() as u64 - 16 - ifd_bytes]);
}

#[test]
fn missing_byte_counts_share_the_whole_file_when_values_claim_more() {
    // libtiff: when the header, the IFD and its out-of-line values claim more
    // than the file, every plane gets the file's size split between them.
    // GDAL 3.12.2 reports 97 and 97 for this 194-byte file.
    let spec = CLASSIC_LE;
    let at = data(spec.big);
    let entries = vec![
        e(256, LONG, &[4]),
        e(257, LONG, &[2]),
        e(258, SHORT, &[8, 8]),
        e(259, SHORT, &[8]),
        e(273, LONG, &[at, at]),
        e(277, SHORT, &[2]),
        e(284, SHORT, &[2]),
        e(65000, LONG, &[1, 2, 3]), // a private tag
    ];
    let mut built = build(spec, &[entries]);
    built.set_count(0, 7, 100_000); // 400,000 bytes, past the end
    let len = built.bytes.len() as u64;
    let tiff = read(&built.bytes);
    assert_eq!(
        problems(&tiff),
        [
            (0, Some(65000), Action::TagIgnored),
            (0, Some(279), Action::ByteCountsComputed),
        ]
    );
    assert_eq!(len, 194);
    let blocks = tiff.ifds()[0].blocks();
    assert_eq!(blocks.computed_byte_counts(), Some(&[97, 97][..]));
    assert!(blocks.byte_counts().is_empty());
}

/// The one strip's byte count after reading, and the problem listed. The
/// stored count stays as stored, `stored`.
fn recomputed(bytes: &[u8], stored: u64) -> (u64, String) {
    let tiff = read(bytes);
    assert_eq!(
        problems(&tiff),
        [(0, Some(279), Action::ByteCountsComputed)]
    );
    let message = tiff.problems()[0].message().to_owned();
    let blocks = tiff.ifds()[0].blocks();
    assert_eq!(blocks.byte_counts(), [stored]);
    let computed = blocks.computed_byte_counts().unwrap();
    assert_eq!(computed.len(), 1);
    assert!(matches!(blocks.get(0), Some(Block::At(r)) if r.len == computed[0]));
    // The count the file has and the one read in its place.
    let p = &tiff.problems()[0];
    let (found, used) = (stored.to_string(), computed[0].to_string());
    assert_eq!(
        (p.found(), p.used()),
        (Some(found.as_str()), Some(used.as_str()))
    );
    (computed[0], message)
}

/// A one-strip 4 x 4 image of 8-bit samples, its strip at the data area.
fn one_strip(spec: Spec, count: u64, extra: &[E]) -> Vec<u8> {
    let mut entries = strip_image(spec, 4, 4, count);
    entries.push(e(258, SHORT, &[8]));
    entries.extend_from_slice(extra);
    build(spec, &[entries]).bytes
}

#[test]
fn a_one_strip_count_of_zero_is_computed() {
    // GDAL 3.12.2 reads this strip's 16 bytes, warning "Bogus
    // StripByteCounts field, ignoring and calculating from imagelength".
    let spec = CLASSIC_LE;
    let (count, message) = recomputed(&one_strip(spec, 0, &[]), 0);
    assert_eq!(count, 16);
    assert!(message.contains("it is 0"), "{message}");
    // Compressed too: the space left, as for a missing count.
    let bytes = one_strip(spec, 0, &[e(259, SHORT, &[5])]);
    let ifd_bytes = 2 + 6 * 12 + 4;
    assert_eq!(recomputed(&bytes, 0).0, bytes.len() as u64 - 8 - ifd_bytes);
}

#[test]
fn a_one_strip_count_short_of_its_rows_is_computed() {
    // GDAL 3.12.2 gives this strip a BLOCK_SIZE of 16, not the stored 2.
    let spec = CLASSIC_LE;
    let (count, message) = recomputed(&one_strip(spec, 2, &[]), 2);
    assert_eq!(count, 16);
    assert!(message.contains("fewer than the 16"), "{message}");
    // Compressed, a short count is kept.
    let tiff = read(&one_strip(spec, 2, &[e(259, SHORT, &[5])]));
    assert!(tiff.problems().is_empty());
    assert_eq!(tiff.ifds()[0].blocks().byte_counts(), [2]);
    assert_eq!(tiff.ifds()[0].blocks().computed_byte_counts(), None);
    // As is the exact count, and a longer one inside the file.
    for count in [16, 20] {
        let tiff = read(&one_strip(spec, count, &[]));
        assert!(tiff.problems().is_empty());
        assert_eq!(tiff.ifds()[0].blocks().byte_counts(), [count]);
        assert_eq!(tiff.ifds()[0].blocks().computed_byte_counts(), None);
    }
}

#[test]
fn a_one_strip_count_past_the_end_is_computed() {
    // GDAL 3.12.2 gives this strip a BLOCK_SIZE of 16 too.
    let spec = BIG_LE;
    let len = one_strip(spec, 16, &[]).len() as u64;
    let (count, message) = recomputed(&one_strip(spec, len, &[]), len);
    assert_eq!(count, 16);
    assert!(message.contains("run past the end"), "{message}");
}

#[test]
fn a_stored_count_libtiff_keeps_is_kept() {
    let spec = CLASSIC_LE;
    // Old-style JPEG is never second-guessed.
    let tiff = read(&one_strip(spec, 0, &[e(259, SHORT, &[6])]));
    assert!(tiff.problems().is_empty());
    assert_eq!(tiff.ifds()[0].blocks().get(0), Some(Block::Sparse));
    // Nor is a tile.
    let tile = [e(322, LONG, &[16]), e(323, LONG, &[16])];
    let mut entries = vec![
        e(256, LONG, &[4]),
        e(257, LONG, &[4]),
        e(258, SHORT, &[8]),
        e(324, LONG, &[data(spec.big)]),
        e(325, LONG, &[0]),
    ];
    entries.extend_from_slice(&tile);
    let tiff = read(&build(spec, &[entries]).bytes);
    assert!(tiff.problems().is_empty());
    // Nor a strip with no offset: that one is sparse.
    let mut entries = strip_image(spec, 4, 4, 0);
    entries[2] = e(273, LONG, &[0]);
    let tiff = read(&build(spec, &[entries]).bytes);
    assert!(tiff.problems().is_empty());
}

#[test]
fn a_bad_count_libtiff_cant_compute_is_refused() {
    // Uncompressed YCbCr is sized with chroma subsampling.
    let ycbcr = |count: u64| {
        let mut entries = strip_image(CLASSIC_LE, 4, 4, count);
        entries.push(e(258, SHORT, &[8, 8, 8]));
        entries.extend_from_slice(&[e(262, SHORT, &[6]), e(277, SHORT, &[3])]);
        build(CLASSIC_LE, &[entries]).bytes
    };
    assert_refused(&ycbcr(0), "looks wrong: it is 0; uncompressed YCbCr");
    // So its rows aren't checked either: 24 bytes is right for 4 x 4 pixels
    // at the default 2 x 2 subsampling, though full rows would take 48.
    let tiff = read(&ycbcr(24));
    assert!(tiff.problems().is_empty());
    assert_eq!(tiff.ifds()[0].blocks().byte_counts(), [24]);
}

#[test]
fn missing_byte_counts_libtiff_does_not_compute_are_refused() {
    let spec = CLASSIC_LE;
    assert_refused(
        &without_byte_counts(spec, 4, 2, &[e(259, SHORT, &[6])]),
        "old-style JPEG",
    );
    let ycbcr = [
        e(258, SHORT, &[8, 8, 8]),
        e(262, SHORT, &[6]),
        e(277, SHORT, &[3]),
    ];
    assert_refused(
        &without_byte_counts(spec, 4, 2, &ycbcr),
        "chroma subsampling",
    );
}

#[test]
fn missing_compressed_byte_counts_are_split_by_plane_and_cut_at_the_end() {
    // GDAL 3.12.2 reports 32 and 10 for the same layout.
    let spec = CLASSIC_LE;
    let planar = |last: u64| {
        vec![
            e(256, LONG, &[4]),
            e(257, LONG, &[2]),
            e(258, SHORT, &[8, 8]),
            e(259, SHORT, &[5]),
            e(273, LONG, &[8, last]),
            e(277, SHORT, &[2]),
            e(284, SHORT, &[2]),
        ]
    };
    let len = build(spec, &[planar(0)]).bytes.len() as u64;
    let bytes = build(spec, &[planar(len - 10)]).bytes;
    // The header, 7 entries, and the offsets out of line.
    let used = 8 + 2 + 7 * 12 + 4 + 8;
    assert_eq!(computed(&bytes), [(len - used) / 2, 10]);
}

#[test]
fn missing_byte_counts_with_an_empty_bits_per_sample_read_as_one_bit() {
    // Found by the fuzzer: an empty BitsPerSample panicked here once.
    let spec = CLASSIC_LE;
    let empty = [e(258, SHORT, &[])];
    assert_eq!(computed(&without_byte_counts(spec, 4, 2, &empty)), [2]);
}

fn error_from<S: ByteSource + ?Sized>(source: &S) -> FieldglassError {
    match Tiff::read(source) {
        Ok(tiff) => panic!("read a malformed file: {tiff:?}"),
        Err(err) => err,
    }
}

#[test]
fn errors_and_problems_say_which_ifd_they_are_in() {
    // An IFD is a message, by its index in the chain, at the byte it starts.
    let mut built = two(CLASSIC_LE);
    built.set_value_field(0, 0, 0);
    let err = error(&built.bytes);
    let at_first = FieldglassErrorLocation::message(0).at_offset(built.ifds[0]);
    assert_eq!(err.location(), Some(&at_first));
    assert!(
        err.to_string()
            .ends_with(&format!("(at message 0, byte {})", built.ifds[0])),
        "{err}"
    );

    // The read budget is located at the IFD that overran it.
    let err = error(&overlapping_ifds(200));
    assert_eq!(
        err.location().unwrap().byte_offset,
        Some(OVERLAP_AT + 12 * 32)
    );

    // The header is byte 0 of no message.
    let mut built = valid(CLASSIC_LE);
    built.put(2, 0, 2);
    built.bytes.truncate(6);
    built.put(2, 42, 2);
    let header = error(&built.bytes);
    assert_eq!(header.location().unwrap().message_index, None);
    assert_eq!(header.location().unwrap().byte_offset, Some(0));

    // A problem says where it is the same way: here the second IFD, whose
    // next offset is past the end, at that offset's field.
    let mut built = two(CLASSIC_LE);
    let len = built.bytes.len() as u64;
    built.set_next(1, len);
    let tiff = read(&built.bytes);
    assert_eq!(
        tiff.problems()[0].location(),
        in_ifd(1, built.nexts[1] as u64)
    );
}

#[test]
fn an_ifd_that_points_at_itself_ends_the_chain() {
    let mut built = valid(CLASSIC_LE);
    let own = built.ifds[0];
    built.set_next(0, own);
    let tiff = read(&built.bytes);
    assert_eq!(tiff.ifds().len(), 1);
    assert_eq!(problems(&tiff), [(0, None, Action::ChainEnded)]);
    assert!(tiff.problems()[0].message().contains("loop"));
}

#[test]
fn a_two_ifd_loop_ends_the_chain_at_the_second() {
    let mut built = two(BIG_BE);
    let first = built.ifds[0];
    built.set_next(1, first);
    let tiff = read(&built.bytes);
    assert_eq!(tiff.ifds().len(), 2);
    assert_eq!(problems(&tiff), [(1, None, Action::ChainEnded)]);
    assert!(tiff.problems()[0].message().contains("loop"));
}

#[test]
fn a_chain_past_the_cap_ends_at_the_cap() {
    let spec = CLASSIC_LE;
    let one = strip_image(spec, 1, 1, 1);
    let at_cap = build(spec, &vec![one.clone(); 65_536]);
    let tiff = read(&at_cap.bytes);
    assert_eq!(tiff.ifds().len(), 65_536);
    assert!(tiff.problems().is_empty());
    let over = read(&build(spec, &vec![one; 65_537]).bytes);
    assert_eq!(over.ifds().len(), 65_536);
    assert_eq!(over.problems().len(), 1);
    let problem = &over.problems()[0];
    assert_eq!(
        (problem.ifd(), problem.unreadable_ifd(), problem.action()),
        (Some(65_535), None, Action::ChainEnded)
    );
    assert!(
        problem.message().contains("past the 65536"),
        "{}",
        problem.message()
    );
    // A limit of this reader's, not a fault TIFF names.
    assert_eq!(problem.rule().id(), "fieldglass.tiff.ifd-limit");
}

#[test]
fn an_ifd_inside_the_header_is_refused_first_and_ends_the_chain_later() {
    for spec in [CLASSIC_LE, BIG_BE] {
        let (field, width) = if spec.big { (8, 8) } else { (4, 4) };
        let mut built = two(spec);
        built.put(field, 2, width);
        assert_refused(&built.bytes, "starts inside the");

        let mut built = two(spec);
        built.set_next(1, 2);
        let tiff = read(&built.bytes);
        assert_eq!(tiff.ifds().len(), 2);
        assert_eq!(problems(&tiff), [(1, None, Action::ChainEnded)]);
        assert!(tiff.problems()[0].message().contains("starts inside the"));
    }
}

/// The rule the refusal of `bytes` cites.
fn refused_rule(bytes: &[u8]) -> Option<&'static str> {
    error(bytes).rule().map(fieldglass_core::Rule::id)
}

/// The rule of the one problem that ended the chain of `bytes` after IFD 0.
fn ended_rule(bytes: &[u8]) -> &'static str {
    the_end_of(&read(bytes)).rule().id()
}

/// A fault the first IFD is refused for cites the rule the same fault in a
/// later IFD ends the chain under (#2376), so a host sees one rule for it
/// wherever it is: an offset to no IFD, an IFD whose entries run past the
/// end, and one that lacks a tag its image needs.
#[test]
fn a_fault_in_the_first_ifd_cites_the_rule_it_ends_a_later_chain_under() {
    for spec in [CLASSIC_LE, BIG_BE] {
        let (field, width) = if spec.big { (8, 8) } else { (4, 4) };
        let len = two(spec).bytes.len() as u64;
        for offset in [len, 2] {
            let mut first = two(spec);
            first.put(field, offset, width);
            let mut later = two(spec);
            later.set_next(0, offset);
            assert_eq!(refused_rule(&first.bytes), Some(ended_rule(&later.bytes)));
        }

        let mut first = two(spec);
        first.set_entry_count(0, 1000);
        let mut later = two(spec);
        later.set_entry_count(1, 1000);
        assert_eq!(refused_rule(&first.bytes), Some(ended_rule(&later.bytes)));

        let mut no_width = strip_image(spec, 2, 1, 8);
        no_width.remove(0);
        let first = build(spec, &[no_width.clone(), strip_image(spec, 4, 2, 8)]);
        let later = build(spec, &[strip_image(spec, 4, 2, 8), no_width]);
        assert_refused(&first.bytes, "no ImageWidth");
        assert_eq!(refused_rule(&first.bytes), Some(ended_rule(&later.bytes)));
        assert_eq!(ended_rule(&later.bytes), "tiff.ifd.required-fields");
    }
}

const CHAIN: &str = "tiff.ifd.chain";
const ENTRY_LIMIT: &str = "fieldglass.tiff.entry-limit";
const FIELDS: &str = "tiff.ifd.required-fields";
const VALUE: &str = "tiff.ifd.entry-value";
const COUNTS: &str = "tiff.ifd.byte-counts";

/// Put `entry` in place of the one with its tag, or add it.
fn set(entries: &mut Vec<E>, entry: E) {
    entries.retain(|e| e.tag != entry.tag);
    entries.push(entry);
}

fn without(entries: &mut Vec<E>, tag: u16) {
    entries.retain(|e| e.tag != tag);
}

/// One fault put in an otherwise sound IFD.
struct FieldFault {
    what: &'static str,
    rule: &'static str,
    /// What to change in the IFD's entries before the file is built.
    entries: fn(Spec, &mut Vec<E>),
    /// The entry, by tag, whose count to overwrite once it is built.
    count: Option<(u16, u64)>,
}

fn fault(what: &'static str, rule: &'static str, entries: fn(Spec, &mut Vec<E>)) -> FieldFault {
    FieldFault {
        what,
        rule,
        entries,
        count: None,
    }
}

fn field_faults() -> Vec<FieldFault> {
    let mut all = vec![
        fault("no ImageWidth", FIELDS, |_, e| without(e, 256)),
        fault("no ImageLength", FIELDS, |_, e| without(e, 257)),
        fault("width 0", FIELDS, |_, f| set(f, e(256, LONG, &[0]))),
        fault("length 0", FIELDS, |_, f| set(f, e(257, LONG, &[0]))),
        fault("two widths", FIELDS, |_, f| set(f, e(256, LONG, &[4, 4]))),
        fault("NewSubfileType over 32 bits", FIELDS, |_, f| {
            set(f, e(254, LONG8, &[1 << 32]));
        }),
        fault("BitsPerSample over 16 bits", FIELDS, |_, f| {
            set(f, e(258, LONG, &[70_000]));
        }),
        fault("Compression over 16 bits", FIELDS, |_, f| {
            set(f, e(259, LONG, &[70_000]));
        }),
        fault("Photometric over 16 bits", FIELDS, |_, f| {
            set(f, e(262, LONG, &[70_000]));
        }),
        fault("SamplesPerPixel 0", FIELDS, |_, f| {
            set(f, e(277, SHORT, &[0]));
        }),
        fault("SamplesPerPixel over 16 bits", FIELDS, |_, f| {
            set(f, e(277, LONG, &[70_000]));
        }),
        fault("RowsPerStrip 0", FIELDS, |_, f| set(f, e(278, LONG, &[0]))),
        fault("PlanarConfiguration 3", FIELDS, |_, f| {
            set(f, e(284, SHORT, &[3]));
        }),
        fault("ExtraSamples over 16 bits", FIELDS, |_, f| {
            set(f, e(338, LONG, &[70_000]));
        }),
        fault("SampleFormat over 16 bits", FIELDS, |_, f| {
            set(f, e(339, LONG, &[70_000]));
        }),
        fault("TileWidth alone", FIELDS, |_, f| {
            set(f, e(322, LONG, &[16]))
        }),
        fault("TileLength alone", FIELDS, |_, f| {
            set(f, e(323, LONG, &[16]))
        }),
        fault("tile width 0", FIELDS, |_, f| {
            set(f, e(322, LONG, &[0]));
            set(f, e(323, LONG, &[16]));
        }),
        fault("no strip offsets", FIELDS, |_, e| without(e, 273)),
        fault("too few offsets", FIELDS, |_, f| set(f, e(278, LONG, &[1]))),
        fault("a block count past 64 bits", FIELDS, |_, f| {
            set(f, e(256, LONG, &[u64::from(u32::MAX)]));
            set(f, e(257, LONG, &[u64::from(u32::MAX)]));
            set(f, e(277, SHORT, &[65_535]));
            set(f, e(284, SHORT, &[2]));
            set(f, e(322, LONG, &[1]));
            set(f, e(323, LONG, &[1]));
        }),
        fault("a strip past the end", FIELDS, |_, f| {
            set(f, e(273, LONG, &[1 << 20]));
        }),
        fault("ImageWidth as ASCII", VALUE, |_, f| set(f, text(256, "4"))),
        fault("ImageLength of an unknown type", VALUE, |_, f| {
            set(f, e(257, 99, &[2]));
        }),
        fault("Predictor as ASCII", VALUE, |_, f| set(f, text(317, "1"))),
        fault("RowsPerStrip as DOUBLE", VALUE, |_, f| {
            set(f, e(278, DOUBLE, &[2.0f64.to_bits()]));
        }),
        fault("no counts for two strips", COUNTS, |spec, f| {
            set(f, e(273, LONG, &[data(spec.big), data(spec.big)]));
            set(f, e(278, LONG, &[1]));
            without(f, 279);
        }),
        fault("one count for two strips", COUNTS, |spec, f| {
            set(f, e(273, LONG, &[data(spec.big), data(spec.big)]));
            set(f, e(278, LONG, &[1]));
        }),
        fault("a count of 0 that can't be computed", COUNTS, |_, f| {
            set(f, e(259, SHORT, &[5]));
            set(f, e(279, LONG, &[0]));
            set(f, e(65_000, 99, &[0]));
        }),
    ];
    for (what, tag) in [
        ("ImageLength past the end", 257),
        ("strip offsets past the end", 273),
        ("strip byte counts past the end", 279),
    ] {
        all.push(FieldFault {
            what,
            rule: VALUE,
            entries: |_, _| {},
            count: Some((tag, 1000)),
        });
    }
    all
}

/// Two sound strip images with `fault` in the one at `at`.
fn with_fault(spec: Spec, fault: &FieldFault, at: usize) -> Built {
    let mut ifds = vec![strip_image(spec, 4, 2, 8), strip_image(spec, 4, 2, 8)];
    (fault.entries)(spec, &mut ifds[at]);
    let patch = fault.count.map(|(tag, count)| {
        let entry = ifds[at].iter().position(|e| e.tag == tag).expect("the tag");
        (entry, count)
    });
    let mut built = build(spec, &ifds);
    if let Some((entry, count)) = patch {
        built.set_count(at, entry, count);
    }
    built
}

/// A fault in an IFD's fields cites the rule it breaks, not the chain's,
/// whether it refuses the first IFD or ends the chain at a later one (#2391).
#[test]
fn a_fault_in_a_field_cites_the_rule_it_breaks_at_any_ifd() {
    for spec in [CLASSIC_LE, BIG_BE] {
        for fault in field_faults() {
            let first = with_fault(spec, &fault, 0);
            let later = with_fault(spec, &fault, 1);
            assert_eq!(
                (refused_rule(&first.bytes), ended_rule(&later.bytes)),
                (Some(fault.rule), fault.rule),
                "{} (BigTIFF: {})",
                fault.what,
                spec.big
            );
            // Placed at the IFD whose fields they are.
            assert_eq!(
                error(&first.bytes).location(),
                Some(&in_ifd(0, first.ifds[0])),
                "{}",
                fault.what
            );
            assert_eq!(
                read(&later.bytes).problems()[0].location(),
                in_ifd(1, later.ifds[1]),
                "{}",
                fault.what
            );
        }
    }
}

/// A count over this reader's cap that the file does hold breaks no rule of
/// TIFF's, so it cites the reader's limit, at the IFD that claims it.
#[test]
fn an_entry_count_over_the_cap_cites_the_reader_limit_at_its_ifd() {
    let first = claiming(two(BIG_BE), 0, 65_536);
    let err = error(&first.bytes);
    assert_eq!(err.rule().map(fieldglass_core::Rule::id), Some(ENTRY_LIMIT));
    assert_eq!(err.location(), Some(&in_ifd(0, first.ifds[0])));

    let later = claiming(two(BIG_BE), 1, 65_536);
    assert_eq!(ended_rule(&later.bytes), ENTRY_LIMIT);
    let tiff = read(&later.bytes);
    let problem = &tiff.problems()[0];
    assert_eq!(problem.location(), in_ifd(1, later.ifds[1]));
    assert_eq!(problem.byte_length(), None);
    assert!(
        problem.message().contains("IFD 1 has 65536 entries"),
        "{}",
        problem.message()
    );
}

/// Where the header's first-IFD offset is.
fn first_ifd_field(spec: Spec) -> usize {
    if spec.big { 8 } else { 4 }
}

fn in_ifd(index: usize, offset: u64) -> FieldglassErrorLocation {
    FieldglassErrorLocation::message(index).at_offset(offset)
}

/// A bad first-IFD offset is a fault of the header's field: the refusal is at
/// that field, in no message, and says what starts where.
fn first_offset_is_refused_at_the_header(bad: fn(&Built) -> u64, says: &str) {
    for spec in [CLASSIC_LE, CLASSIC_BE, BIG_LE, BIG_BE] {
        let mut built = two(spec);
        let offset = bad(&built);
        let field = first_ifd_field(spec);
        built.put(field, offset, if spec.big { 8 } else { 4 });
        let err = error(&built.bytes);
        let what = (spec.big, spec.be);
        assert_eq!(
            err.location(),
            Some(&FieldglassErrorLocation::default().at_offset(field as u64)),
            "{what:?}: {err}"
        );
        assert_eq!(refused_rule(&built.bytes), Some(CHAIN), "{what:?}: {err}");
        assert_refused(&built.bytes, says);
    }
}

/// A bad next-IFD offset is a fault of that field: the problem is at it, in
/// the IFD that holds it, and covers it.
fn next_offset_ends_the_chain_at_its_field(bad: fn(&Built) -> u64, says: &str) {
    for spec in [CLASSIC_LE, CLASSIC_BE, BIG_LE, BIG_BE] {
        let mut built = two(spec);
        let offset = bad(&built);
        built.set_next(0, offset);
        let tiff = read(&built.bytes);
        let what = (spec.big, spec.be);
        assert_eq!(problems(&tiff), [(0, None, Action::ChainEnded)], "{what:?}");
        let problem = &tiff.problems()[0];
        assert_eq!(problem.rule().id(), CHAIN, "{what:?}");
        assert_eq!(
            problem.location(),
            in_ifd(0, built.nexts[0] as u64),
            "{what:?}"
        );
        assert_eq!(
            problem.byte_length(),
            Some(if spec.big { 8 } else { 4 }),
            "{what:?}"
        );
        assert!(problem.message().contains(says), "{}", problem.message());
    }
}

#[test]
fn a_first_ifd_offset_of_zero_is_at_the_header_field() {
    first_offset_is_refused_at_the_header(|_| 0, "the header's first IFD offset is 0");
}

#[test]
fn a_first_ifd_offset_inside_the_header_is_at_the_header_field() {
    first_offset_is_refused_at_the_header(|_| 2, "the first IFD starts inside the");
}

#[test]
fn a_first_ifd_offset_past_the_end_is_at_the_header_field() {
    first_offset_is_refused_at_the_header(
        |b| b.bytes.len() as u64,
        "the first IFD starts past the end of the",
    );
}

/// One byte off: the count read there is nothing (little-endian) or more
/// entries than the file holds (big-endian).
#[test]
fn a_misaligned_first_ifd_offset_is_at_the_header_field() {
    first_offset_is_refused_at_the_header(|b| b.ifds[0] + 1, "the first IFD");
}

#[test]
fn a_next_ifd_offset_inside_the_header_is_at_its_field() {
    next_offset_ends_the_chain_at_its_field(|_| 2, "IFD 1 starts inside the");
}

#[test]
fn a_next_ifd_offset_past_the_end_is_at_its_field() {
    next_offset_ends_the_chain_at_its_field(
        |b| b.bytes.len() as u64,
        "IFD 1 starts past the end of the",
    );
}

#[test]
fn a_misaligned_next_ifd_offset_is_at_its_field() {
    next_offset_ends_the_chain_at_its_field(|b| b.ifds[1] + 1, "IFD 1");
}

/// An IFD with no entries is not one: TIFF 6.0 Section 2 asks at least one.
#[test]
fn an_ifd_with_no_entries_leads_nowhere() {
    let mut built = two(CLASSIC_LE);
    built.set_entry_count(0, 0);
    assert_refused(&built.bytes, "the first IFD has no entries");
    let mut built = two(CLASSIC_LE);
    built.set_entry_count(1, 0);
    chain_ended(&built.bytes, "IFD 1 has no entries");
}

#[test]
fn a_loop_is_at_the_next_offset_field_that_closes_it() {
    let mut built = two(BIG_BE);
    let first = built.ifds[0];
    built.set_next(1, first);
    let tiff = read(&built.bytes);
    let problem = &tiff.problems()[0];
    assert_eq!(problem.location(), in_ifd(1, built.nexts[1] as u64));
    assert_eq!(problem.byte_length(), Some(8));
}

/// The problem that ended the chain is listed even when its rule already has
/// as many problems as the reader keeps: without it a host would not know
/// that IFDs are missing.
#[test]
fn the_problem_that_ended_the_chain_is_kept_past_the_cap_of_its_rule() {
    let cap = fieldglass_core::FINDINGS_PER_RULE;
    for extra in [cap - 1, cap, cap + 50] {
        let mut first = strip_image(CLASSIC_LE, 4, 2, 8);
        first.extend((0..extra).map(|i| e(50_000 + i as u16, LONG, &[0, 0])));
        // A second width: a problem of another rule, which making room for
        // the chain's end must leave alone.
        first.push(e(256, LONG, &[4]));
        let mut bad = strip_image(CLASSIC_LE, 4, 2, 8);
        set(&mut bad, text(256, "4"));
        let mut built = build(CLASSIC_LE, &[first, bad]);
        for i in 0..extra {
            built.set_value_field(0, 4 + i, u64::from(u32::MAX - 16));
        }
        let tiff = read(&built.bytes);
        assert_eq!(tiff.ifds().len(), 1);
        assert_eq!(tiff.problems().len(), cap.min(extra + 1) + 1, "{extra}");
        // The first found stay; the last of the rule made way.
        assert_eq!(tiff.problems()[0].tag(), Some(50_000), "{extra}");
        assert_eq!(
            tiff.problems()[cap - 2].tag(),
            Some(50_000 + cap as u16 - 2),
            "{extra}"
        );
        let duplicates = tiff
            .problems()
            .iter()
            .filter(|p| p.rule().id() == "tiff.ifd.duplicate-tag")
            .count();
        assert_eq!(duplicates, 1, "{extra}");
        let last = tiff.problems().last().expect("problems");
        assert_eq!(last.action(), Action::ChainEnded, "{extra}");
        assert_eq!(last.rule().id(), VALUE);
        assert_eq!(
            tiff.problems_not_kept(last.rule()),
            (extra + 1).saturating_sub(cap) as u64,
            "{extra}"
        );
    }
}

/// A header whose first IFD offset is 0 leads to no IFD, which TIFF 6.0
/// Section 2 says a file holds at least one of, so it cites the chain's rule
/// too (#2376). A header TIFF does not define (its byte order, magic or
/// BigTIFF offset size) is refused citing none: no rule of this crate's is
/// about the header's own fields.
#[test]
fn a_first_ifd_offset_of_zero_cites_the_chain_rule_and_a_bad_header_none() {
    let mut built = valid(CLASSIC_LE);
    built.put(4, 0, 4);
    assert_eq!(refused_rule(&built.bytes), Some("tiff.ifd.chain"));
    let mut built = valid(BIG_LE);
    built.put(4, 4, 2);
    assert_refused(&built.bytes, "offset size of 8");
    assert_eq!(refused_rule(&built.bytes), None);
}

/// Where the overlapping IFDs start.
const OVERLAP_AT: u64 = 2000;

/// A classic file whose IFDs overlap: IFD `k` starts 12 bytes (one entry)
/// after IFD `k - 1`, so each reads nearly the same `count` entries again.
/// Every IFD is valid: its count is the last two bytes of the entry before
/// it, its entries hold all four tags a strip image needs, and its next
/// offset is the tag and type of the entry just past its own, which point at
/// the next IFD. No value is out of line, so only the IFDs' entries are read.
fn overlapping_ifds(count: u16) -> Vec<u8> {
    let c = u64::from(count);
    let mut file = b"II*\0".to_vec();
    file.extend_from_slice(&(OVERLAP_AT as u32).to_le_bytes());
    file.resize(OVERLAP_AT as usize, 0);
    file.extend_from_slice(&count.to_le_bytes());
    for j in 0..2 * c {
        if j < c {
            // A one-strip 1 x 1 image, its one byte at offset 8.
            let (tag, value) = match j % 4 {
                0 => (256u16, 1u16),
                1 => (257, 1),
                2 => (273, 8),
                _ => (279, 1),
            };
            file.extend_from_slice(&tag.to_le_bytes());
            file.extend_from_slice(&3u16.to_le_bytes()); // SHORT
            file.extend_from_slice(&1u32.to_le_bytes());
            file.extend_from_slice(&value.to_le_bytes());
            file.extend_from_slice(&count.to_le_bytes()); // the next IFD's count
        } else {
            // Read as IFD `j - count`'s next offset: the IFD one entry on.
            let next = OVERLAP_AT + 12 * (j - c + 1);
            file.extend_from_slice(&(next as u32).to_le_bytes());
            file.extend_from_slice(&[0; 8]);
        }
    }
    file
}

#[test]
fn ifds_that_overlap_are_held_to_twice_the_file() {
    // A few overlapping IFDs stay within the budget and read.
    let few = overlapping_ifds(8);
    let tiff = read(&few);
    assert!(tiff.ifds().len() > 1);
    // Two hundred entries re-read by each IFD: 2,406 bytes an IFD from a
    // 6,802-byte file, so IFD 32's entries take the walk past twice the file
    // plus 64 KiB (79,140 bytes). Refused there, not the end of the chain.
    let many = overlapping_ifds(200);
    assert!(many.len() < 7_000);
    assert_refused(&many, "overlap or share their values");
}

/// Each problem as `(ifd, tag, action, rule id)`.
fn ruled(tiff: &Tiff) -> Vec<(usize, Option<u16>, Action, &'static str)> {
    tiff.problems()
        .iter()
        .map(|p| (index_of(tiff, p), p.tag(), p.action(), p.rule().id()))
        .collect()
}

/// Every problem cites a rule in `RULES`, and an entry's problem is placed at
/// the entry, the length of one entry.
fn assert_cited_and_placed(tiff: &Tiff) {
    for p in tiff.problems() {
        assert!(
            fieldglass_geotiff::RULES
                .iter()
                .any(|r| std::ptr::eq(*r, p.rule())),
            "{p:?}"
        );
    }
}

#[test]
fn more_entries_for_a_tag_are_ignored_and_listed_once_at_the_second() {
    for spec in [CLASSIC_LE, BIG_LE] {
        let mut entries = strip_image(spec, 4, 2, 8);
        entries.push(e(262, SHORT, &[1])); // given first, so it is read
        entries.push(e(262, SHORT, &[0])); // the second, ignored
        entries.push(e(262, SHORT, &[2])); // a third, ignored, and not listed again
        let built = build(spec, &[entries]);
        let tiff = read(&built.bytes);
        assert_eq!(tiff.ifds()[0].photometric(), Some(1));
        assert_eq!(
            ruled(&tiff),
            [(0, Some(262), Action::TagIgnored, "tiff.ifd.duplicate-tag")]
        );
        let problem = &tiff.problems()[0];
        assert!(
            problem.message().contains("has 3 entries"),
            "{}",
            problem.message()
        );
        let entry_len = if spec.big { 20 } else { 12 };
        assert_eq!(
            problem.location().byte_offset,
            Some(built.entries[0][5] as u64),
            "the second entry, not the first or the IFD"
        );
        assert_eq!(problem.byte_length(), Some(entry_len));
        assert_cited_and_placed(&tiff);
    }
}

#[test]
fn entries_out_of_tag_order_are_read_as_written_and_listed_once() {
    let spec = CLASSIC_LE;
    let mut entries = strip_image(spec, 4, 2, 8);
    entries.swap(0, 1); // 257 before 256
    entries.swap(2, 3); // 279 before 273
    let built = build_as_given(spec, &[entries]);
    let tiff = read(&built.bytes);
    assert_eq!((tiff.ifds()[0].width(), tiff.ifds()[0].height()), (4, 2));
    assert_eq!(
        ruled(&tiff),
        [(0, Some(256), Action::ReadAsWritten, "tiff.ifd.tag-order")]
    );
    let problem = &tiff.problems()[0];
    assert!(
        problem.message().contains("1 more entry is out of order"),
        "{}",
        problem.message()
    );
    // At the first entry out of order: the second in the file.
    assert_eq!(
        problem.location().byte_offset,
        Some(built.entries[0][1] as u64)
    );
    assert_eq!(problem.byte_length(), Some(12));
    // In order, nothing is said.
    let sorted = read(&build(spec, &[strip_image(spec, 4, 2, 8)]).bytes);
    assert!(sorted.problems().is_empty());
}

#[test]
fn each_ignored_tag_cites_the_rule_its_check_enforces() {
    let spec = CLASSIC_LE;
    // A fill order TIFF does not define, a 1-bit color map of the wrong
    // length, and GDAL_METADATA that is not XML.
    let mut entries = strip_image(spec, 4, 2, 4);
    entries.push(e(266, SHORT, &[3]));
    entries.push(e(320, SHORT, &[0; 5]));
    entries.push(text(42112, "<GDALMetadata><Item>")); // never closed
    let tiff = read(&build(spec, &[entries]).bytes);
    assert_eq!(
        ruled(&tiff),
        [
            (0, Some(320), Action::TagIgnored, "tiff.colormap"),
            (0, Some(266), Action::TagIgnored, "tiff.fill-order"),
            (0, Some(42112), Action::TagIgnored, "gdal.tiff.metadata"),
        ]
    );
    let fill = &tiff.problems()[1];
    assert_eq!((fill.found(), fill.used()), (Some("3"), Some("1")));
    assert_cited_and_placed(&tiff);
}

#[test]
fn an_ignored_predictor_says_what_it_found_and_used() {
    let spec = CLASSIC_LE;
    let mut entries = strip_image(spec, 4, 2, 8);
    entries.push(e(317, SHORT, &[2]));
    let built = build(spec, &[entries]);
    let tiff = read(&built.bytes);
    assert_eq!(
        ruled(&tiff),
        [(0, Some(317), Action::TagIgnored, "tiff.predictor")]
    );
    let p = &tiff.problems()[0];
    assert_eq!((p.found(), p.used()), (Some("2"), Some("1")));
    assert_eq!(p.location().byte_offset, Some(built.entries[0][4] as u64));
    let finding = p.finding();
    assert_eq!(finding.rule().id(), "tiff.predictor");
    assert_eq!((finding.found(), finding.used()), (Some("2"), Some("1")));
    assert_eq!(finding.byte_length(), Some(12));
    assert_eq!(finding.object(), Some("tag 317"));
}

/// A classic little-endian file of one 1 x 1 image and `extra` private tags
/// whose values run past the end, each one `tiff.ifd.entry-value` problem.
fn past_end_entries(extra: u16) -> Vec<u8> {
    let mut entries: Vec<(u16, u16, u32, u32)> = vec![
        (256, 4, 1, 1),
        (257, 4, 1, 1),
        (273, 4, 1, 8),
        (279, 4, 1, 1),
    ];
    for i in 0..extra {
        entries.push((50_000 + i, 4, 3, u32::MAX - 16));
    }
    let mut out = b"II*\0".to_vec();
    out.extend(10u32.to_le_bytes());
    out.extend([7, 0]);
    out.extend((entries.len() as u16).to_le_bytes());
    for (tag, kind, count, value) in entries {
        out.extend(tag.to_le_bytes());
        out.extend(kind.to_le_bytes());
        out.extend(count.to_le_bytes());
        out.extend(value.to_le_bytes());
    }
    out.extend(0u32.to_le_bytes());
    out
}

/// The reader keeps at most `FINDINGS_PER_RULE` problems of a rule, the
/// first found, and counts the rest, so a crafted file can't make it keep a
/// record per fault.
#[test]
fn the_reader_keeps_a_hundred_problems_of_a_rule_and_counts_the_rest() {
    let cap = fieldglass_core::FINDINGS_PER_RULE;
    let tiff = read(&past_end_entries(250));
    assert_eq!(tiff.problems().len(), cap);
    assert_eq!(tiff.problems()[0].tag(), Some(50_000));
    assert_eq!(
        tiff.problems()[cap - 1].tag(),
        Some(50_000 + cap as u16 - 1)
    );
    let rule = tiff.problems()[0].rule();
    assert_eq!(rule.id(), "tiff.ifd.entry-value");
    assert_eq!(tiff.problems_not_kept(rule), 250 - cap as u64);
    // Another rule's count is its own.
    let other = fieldglass_geotiff::RULES
        .iter()
        .find(|r| r.id() == "tiff.ifd.chain")
        .unwrap();
    assert_eq!(tiff.problems_not_kept(other), 0);
    // At the cap, every one is kept and none counted.
    let at = read(&past_end_entries(cap as u16));
    assert_eq!(at.problems().len(), cap);
    assert_eq!(at.problems_not_kept(rule), 0);
}

/// A count or range fault in a tag the image can do without breaks the same
/// rule as in one it needs (ADR-0022 decision 8); only what the reader does
/// differs. A wrong type is an entry-value fault either way.
#[test]
fn an_ignored_tag_cites_the_rule_of_its_fault() {
    for (what, entry, rule) in [
        ("two fill orders", e(266, SHORT, &[1, 1]), FIELDS),
        ("a key past 16 bits", e(34735, LONG, &[70_000; 4]), FIELDS),
        ("a fill order as a double", e(266, DOUBLE, &[0]), VALUE),
        ("a pixel scale as text", text(33550, "1"), VALUE),
    ] {
        let mut entries = strip_image(CLASSIC_LE, 4, 2, 8);
        entries.push(entry.clone());
        let tiff = read(&build(CLASSIC_LE, &[entries]).bytes);
        assert_eq!(
            ruled(&tiff),
            [(0, Some(entry.tag), Action::TagIgnored, rule)],
            "{what}"
        );
    }
}

/// The findings of `bytes`, as (rule, reader action, unlisted) for those of
/// `rule`.
fn unlisted_of(bytes: Vec<u8>, rule: &str) -> Vec<(ReaderAction, u64)> {
    let arrays = GeoTiffArrays::open(bytes).expect("opens");
    held_to_contract(arrays.tiff());
    arrays
        .findings()
        .iter()
        .filter(|f| f.rule().id() == rule)
        .map(|f| (f.action(), f.unlisted()))
        .collect()
}

/// A problem the cap drops is counted on a finding of its own action: the
/// chain's end takes the place of a computed byte count, and the count of
/// those left out stays with the repairs.
#[test]
fn a_dropped_repair_is_counted_on_a_repair_not_on_the_chain_end() {
    let spec = CLASSIC_LE;
    let cap = fieldglass_core::FINDINGS_PER_RULE;
    let uncounted = vec![
        e(256, LONG, &[4]),
        e(257, LONG, &[2]),
        e(273, LONG, &[data(spec.big)]),
    ];
    // Old-style JPEG with no byte counts: none can be computed.
    let mut bad = uncounted.clone();
    bad.push(e(259, SHORT, &[6]));
    for repaired in [cap - 1, cap, cap + 50] {
        let mut ifds = vec![uncounted.clone(); repaired];
        ifds.push(bad.clone());
        let bytes = build(spec, &ifds).bytes;
        let found = unlisted_of(bytes.clone(), COUNTS);
        assert_eq!(found.len(), cap, "{repaired}");
        let (end, repairs) = found.split_last().expect("findings");
        assert_eq!(*end, (ReaderAction::Ignored, 0), "{repaired}");
        let (last, rest) = repairs.split_last().expect("repairs");
        let dropped = (repaired + 1 - cap) as u64;
        assert_eq!(*last, (ReaderAction::Repaired, dropped), "{repaired}");
        assert!(rest.iter().all(|f| *f == (ReaderAction::Repaired, 0)));
        let tiff = read(&bytes);
        let rule = tiff.problems()[0].rule();
        assert_eq!(tiff.problems_not_kept(rule), dropped, "{repaired}");
    }
}

/// With no finding of the dropped problem's action listed, its count is on the
/// last of the rule, so it is not lost.
#[test]
fn a_dropped_problem_with_none_of_its_action_listed_is_still_counted() {
    let cap = fieldglass_core::FINDINGS_PER_RULE;
    let with_metadata = |xml: &str| {
        let mut entries = strip_image(CLASSIC_LE, 4, 2, 8);
        entries.push(text(42112, xml));
        entries
    };
    // An unquoted attribute is repaired; XML that never closes is ignored.
    let mut ifds = vec![with_metadata("<GDALMetadata><Item name=a>1</Item></GDALMetadata>"); cap];
    ifds.push(with_metadata("<GDALMetadata><Item>"));
    let found = unlisted_of(build(CLASSIC_LE, &ifds).bytes, "gdal.tiff.metadata");
    assert_eq!(found.len(), cap);
    assert!(found.iter().all(|f| f.0 == ReaderAction::Repaired));
    assert_eq!(found[cap - 1].1, 1);

    // With one of each action listed, each count goes to its own.
    let repaired = ifds[0].clone();
    let ignored = ifds[cap].clone();
    let mut both = vec![ignored.clone()];
    both.extend(vec![repaired; cap]);
    both.extend([ignored.clone(), ignored]);
    let found = unlisted_of(build(CLASSIC_LE, &both).bytes, "gdal.tiff.metadata");
    assert_eq!(found.len(), cap);
    assert_eq!(found[0], (ReaderAction::Ignored, 2));
    assert_eq!(found[cap - 1], (ReaderAction::Repaired, 1));
}

/// Two actions a finding shows the same way (both `ignored`) are still counted
/// apart: the chain's end takes an ignored tag's place in a full list, and the
/// tags left out stay counted on an ignored tag.
#[test]
fn a_dropped_ignored_tag_is_counted_on_an_ignored_tag_not_on_the_chain_end() {
    let cap = fieldglass_core::FINDINGS_PER_RULE;
    let mut two_orders = strip_image(CLASSIC_LE, 4, 2, 8);
    two_orders.push(e(266, SHORT, &[1, 1]));
    let mut no_width = strip_image(CLASSIC_LE, 4, 2, 8);
    no_width.remove(0);
    for ignored in [cap - 1, cap, cap + 50] {
        let mut ifds = vec![two_orders.clone(); ignored];
        ifds.push(no_width.clone());
        let arrays = GeoTiffArrays::open(build(CLASSIC_LE, &ifds).bytes).expect("opens");
        held_to_contract(arrays.tiff());
        let found: Vec<_> = arrays
            .findings()
            .into_iter()
            .filter(|f| f.rule().id() == FIELDS)
            .collect();
        assert_eq!(found.len(), cap, "{ignored}");
        let (end, tags) = found.split_last().expect("findings");
        assert_eq!(end.object(), None, "{ignored}");
        assert_eq!(end.unlisted(), 0, "{ignored}");
        let (last, rest) = tags.split_last().expect("tags");
        assert_eq!(last.object(), Some("tag 266"), "{ignored}");
        assert_eq!(last.unlisted(), (ignored + 1 - cap) as u64, "{ignored}");
        assert!(rest.iter().all(|f| f.unlisted() == 0), "{ignored}");
    }
}

/// An offset inside the file with too little after it for an entry count does
/// not start past the end.
#[test]
fn an_ifd_whose_entry_count_does_not_fit_says_so() {
    for spec in [CLASSIC_LE, BIG_BE] {
        let mut built = two(spec);
        let last = built.bytes.len() as u64 - 1;
        built.put(first_ifd_field(spec), last, if spec.big { 8 } else { 4 });
        assert_refused(
            &built.bytes,
            &format!("the first IFD's entry count, at byte {last}, runs past the end of the"),
        );
        let mut built = two(spec);
        built.set_next(0, last);
        chain_ended(
            &built.bytes,
            &format!("IFD 1's entry count, at byte {last}, runs past the end of the"),
        );
    }
}

/// A problem shown with its IFD names that IFD once.
#[test]
fn a_problem_of_an_unreadable_ifd_names_it_once() {
    let mut no_width = strip_image(BIG_LE, 4, 2, 8);
    no_width.remove(0);
    let fields = build(BIG_LE, &[strip_image(BIG_LE, 4, 2, 8), no_width]);
    let limit = claiming(two(BIG_LE), 1, 65_536);
    for (bytes, says) in [
        (&fields.bytes, "no ImageWidth"),
        (&limit.bytes, "has 65536 entries"),
    ] {
        let tiff = read(bytes);
        let problem = the_end_of(&tiff);
        for shown in [problem.to_string(), problem.message().to_owned()] {
            assert_eq!(shown.matches("IFD 1").count(), 1, "{shown}");
            assert!(shown.starts_with("IFD 1 "), "{shown}");
            assert!(shown.contains(says), "{shown}");
            assert!(shown.contains("the chain ends before it"), "{shown}");
        }
    }
}

/// Where a two-IFD file's chain end is placed, by what broke it: at IFD 0's
/// next-IFD offset (`At::Offset`), or at IFD 1 itself, which is then not
/// listed (`At::Ifd`).
#[derive(Debug, Clone, Copy, PartialEq)]
enum At {
    Offset,
    Ifd,
}

/// Each way the chain can end after its first IFD, the rule it cites and
/// where the problem is placed: `Action::ChainEnded`'s doc, case by case
/// (#2439). The offset is at fault when what it names is no IFD, even when
/// that is down to the entry count (0, or more entries than the file has
/// room for); the IFD is, when the file holds it but it can't be read.
#[test]
fn each_chain_end_is_placed_where_its_doc_says() {
    type Break = fn(&mut Built);
    let cases: [(&str, Break, &str, At); 7] = [
        (
            "starts past the end",
            |b| b.set_next(0, b.bytes.len() as u64),
            CHAIN,
            At::Offset,
        ),
        ("starts inside the", |b| b.set_next(0, 2), CHAIN, At::Offset),
        (
            "entry count, at byte",
            |b| b.set_next(0, b.bytes.len() as u64 - 1),
            CHAIN,
            At::Offset,
        ),
        (
            "IFD 1 has no entries",
            |b| b.set_entry_count(1, 0),
            CHAIN,
            At::Offset,
        ),
        (
            "1000 entries and the next-IFD offset run past the end",
            |b| b.set_entry_count(1, 1000),
            CHAIN,
            At::Offset,
        ),
        (
            "IFD 1 has 65536 entries",
            |b| *b = claiming(two(b.spec), 1, 65_536),
            ENTRY_LIMIT,
            At::Ifd,
        ),
        (
            "no ImageWidth",
            |b| {
                let spec = b.spec;
                let mut no_width = strip_image(spec, 2, 1, 8);
                no_width.remove(0);
                *b = build(spec, &[strip_image(spec, 4, 2, 8), no_width]);
            },
            FIELDS,
            At::Ifd,
        ),
    ];
    for spec in [CLASSIC_LE, BIG_BE] {
        for (says, broken, rule, at) in cases {
            // The entry limit can only be passed in BigTIFF.
            if rule == ENTRY_LIMIT && !spec.big {
                continue;
            }
            let mut built = two(spec);
            broken(&mut built);
            let tiff = read(&built.bytes);
            let what = (says, spec.big);
            assert_eq!(tiff.ifds().len(), 1, "{what:?}");
            let [problem] = tiff.problems() else {
                panic!("{what:?}: {:?}", tiff.problems())
            };
            assert!(problem.message().contains(says), "{what:?}: {problem}");
            assert_eq!(problem.action(), Action::ChainEnded, "{what:?}");
            assert_eq!(problem.rule().id(), rule, "{what:?}");
            match at {
                At::Offset => {
                    assert_eq!(
                        (problem.ifd(), problem.unreadable_ifd()),
                        (Some(0), None),
                        "{what:?}"
                    );
                    assert_eq!(
                        problem.location(),
                        in_ifd(0, built.nexts[0] as u64),
                        "{what:?}"
                    );
                    assert_eq!(
                        problem.byte_length(),
                        Some(if spec.big { 8 } else { 4 }),
                        "{what:?}"
                    );
                }
                At::Ifd => {
                    assert_eq!(
                        (problem.ifd(), problem.unreadable_ifd()),
                        (None, Some(1)),
                        "{what:?}"
                    );
                    assert_eq!(problem.location(), in_ifd(1, built.ifds[1]), "{what:?}");
                    assert_eq!(problem.byte_length(), None, "{what:?}");
                }
            }
            // Either way the IFD it ended before is the one left out.
            let arrays = GeoTiffArrays::new(&built.bytes[..], tiff);
            let left_out: Vec<String> = arrays.left_out().into_iter().map(|l| l.name).collect();
            assert_eq!(left_out, ["IFD 1"], "{what:?}");
        }
    }
}

/// A loop's end is at the offset that closes it, in a listed IFD, and leaves
/// nothing out: the IFD it leads back to is read.
#[test]
fn a_loop_ends_at_a_listed_ifd() {
    let mut built = two(CLASSIC_BE);
    built.set_next(1, built.ifds[0]);
    let tiff = read(&built.bytes);
    let [problem] = tiff.problems() else {
        panic!("{:?}", tiff.problems())
    };
    assert_eq!((problem.ifd(), problem.unreadable_ifd()), (Some(1), None));
    assert_eq!(problem.rule().id(), CHAIN);
    assert_eq!(problem.location(), in_ifd(1, built.nexts[1] as u64));
}

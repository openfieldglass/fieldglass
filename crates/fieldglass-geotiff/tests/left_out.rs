//! What the end of a damaged IFD chain cost, listed where a host looks for
//! what a file holds and this reader does not read (#2416).
//!
//! The chain ends at an IFD that can't be read, and the reader keeps every
//! IFD before it, as GDAL does. The IFD it could not read, and any after it,
//! are then in no array; `left_out` names the first of them, by index, with
//! why, so a host lists it rather than showing a shorter file.

mod common;

use common::*;
use fieldglass_core::ReaderAction;
use fieldglass_core::array::{ArraySource, LeftOut, LeftOutCause};
use fieldglass_geotiff::{GeoTiffArrays, Tiff};

/// `hand/second_ifd_no_width.tif`: three one-row images, the second with no
/// `ImageWidth`. GDAL 3.12.2 reads the first and nothing after it.
const NO_WIDTH: &[u8] = include_bytes!("fixtures/hand/second_ifd_no_width.tif");

fn left_out(bytes: &[u8]) -> Vec<LeftOut> {
    GeoTiffArrays::open(bytes.to_vec())
        .expect("the file opens")
        .left_out()
}

/// The one entry `bytes` leaves out, with its name and cause checked.
fn the_one(bytes: &[u8], name: &str, cause: &LeftOutCause) -> String {
    let all = left_out(bytes);
    let [entry] = all.as_slice() else {
        panic!("{all:?}")
    };
    assert_eq!(entry.name, name);
    assert_eq!(&entry.cause, cause, "{}", entry.reason);
    entry.reason.clone()
}

/// The entry's reason opens with the chain-end finding's message, so a host
/// that shows both says one thing (#2460). Gives that message.
fn says_what_the_finding_says(bytes: &[u8], rule: &str, reason: &str) -> String {
    let findings = GeoTiffArrays::open(bytes.to_vec())
        .expect("the file opens")
        .findings();
    let finding = findings
        .iter()
        .find(|f| f.rule().id() == rule && f.action() == ReaderAction::Ignored)
        .unwrap_or_else(|| panic!("the chain's end is a finding: {findings:?}"));
    assert!(
        reason.starts_with(finding.message()),
        "{reason}\n{}",
        finding.message()
    );
    finding.message().to_string()
}

/// The words every chain-end entry closes with: what is not read, and that
/// how many IFDs that is is not known, rather than a count it can't give.
fn says_the_rest_is_unknown(reason: &str, ifd: usize) {
    assert!(
        reason.ends_with(&format!(
            "IFD {ifd} and any IFDs after it are not read, so how many there are is not \
             known."
        )),
        "{reason}"
    );
}

#[test]
fn a_second_ifd_with_no_width_is_left_out_by_index_and_the_first_is_listed() {
    let arrays = GeoTiffArrays::open(NO_WIDTH.to_vec()).expect("the file opens");
    let names: Vec<&str> = arrays
        .group()
        .arrays
        .iter()
        .map(|a| a.name.as_str())
        .collect();
    assert_eq!(names, ["band_data"], "the first image, as GDAL reads it");
    let reason = the_one(NO_WIDTH, "IFD 1", &LeftOutCause::UnreadableMetadata);
    assert!(
        reason.starts_with("IFD 1 can't be read, so the chain ends before it: no ImageWidth (256)"),
        "the problem's own words: {reason}"
    );
    says_the_rest_is_unknown(&reason, 1);
    says_what_the_finding_says(NO_WIDTH, "tiff.ifd.required-fields", &reason);
}

/// The crate reads the IFDs GDAL reads of the file, with GDAL's samples.
#[test]
fn the_ifds_read_are_the_ones_gdal_reads() {
    let reference: serde_json::Value = serde_json::from_str(include_str!(
        "fixtures/hand/second_ifd_no_width.values.ref.json"
    ))
    .unwrap();
    let gdal = reference["ifds"].as_array().unwrap();
    let tiff = Tiff::read(NO_WIDTH).unwrap();
    assert_eq!(tiff.ifds().len(), gdal.len());
    let ifd = &tiff.ifds()[0];
    let samples = ifd.read_region(NO_WIDTH, &[0..1, 0..1, 0..4]).unwrap();
    assert_eq!(samples, fieldglass_geotiff::Samples::U8(vec![1, 2, 3, 4]));
    assert_eq!(gdal[0]["bands"], serde_json::json!([[1, 2, 3, 4]]));
}

#[test]
fn a_file_whose_chain_ends_where_it_says_leaves_nothing_out() {
    for spec in [CLASSIC_LE, BIG_BE] {
        let built = build(
            spec,
            &[strip_image(spec, 4, 2, 8), strip_image(spec, 2, 1, 8)],
        );
        assert_eq!(left_out(&built.bytes), []);
    }
}

#[test]
fn a_next_ifd_offset_to_no_ifd_leaves_out_the_ifd_it_names() {
    for spec in [CLASSIC_LE, BIG_BE] {
        let mut built = build(
            spec,
            &[strip_image(spec, 4, 2, 8), strip_image(spec, 2, 1, 8)],
        );
        let len = built.bytes.len() as u64;
        built.set_next(1, len);
        let reason = the_one(&built.bytes, "IFD 2", &LeftOutCause::UnreadableMetadata);
        // The words name the IFD that holds the offset themselves: a finding
        // and a list row both show them with no "IFD 1:" before them.
        let message = says_what_the_finding_says(&built.bytes, "tiff.ifd.chain", &reason);
        assert!(
            message.starts_with(&format!(
                "IFD 1's next IFD offset, {len}, leads to no IFD this reader can read"
            )),
            "{message}"
        );
        // `Display` does not name it a second time.
        let tiff = Tiff::read(&built.bytes).expect("the file reads");
        assert_eq!(tiff.problems()[0].to_string(), message);
        assert!(reason.contains("IFD 2 starts past the end"), "{reason}");
        says_the_rest_is_unknown(&reason, 2);
    }
}

#[test]
fn an_ifd_with_more_entries_than_this_reader_reads_is_left_out_as_unsupported() {
    let spec = BIG_LE;
    let mut built = build(
        spec,
        &[strip_image(spec, 4, 2, 8), strip_image(spec, 2, 1, 8)],
    );
    let count = 65_536;
    built.set_entry_count(1, count);
    let end = built.ifds[1] + 8 + count * 20 + 8;
    built.bytes.resize(end as usize, 0);
    // The file holds them: only this reader's limit stands against them, so
    // nothing is said to be damaged.
    let reason = the_one(&built.bytes, "IFD 1", &LeftOutCause::Unsupported);
    assert!(
        reason.starts_with(
            "IFD 1 has 65536 entries, more than the 65535 this reader reads in one IFD, so the \
             chain ends before it"
        ),
        "named once: {reason}"
    );
    says_what_the_finding_says(&built.bytes, "fieldglass.tiff.entry-limit", &reason);
    says_the_rest_is_unknown(&reason, 1);
}

#[test]
fn a_chain_past_the_cap_leaves_out_the_ifds_past_it_as_unsupported() {
    let spec = CLASSIC_LE;
    let one = strip_image(spec, 1, 1, 1);
    let over = build(spec, &vec![one; 65_537]);
    let reason = the_one(&over.bytes, "IFD 65536", &LeftOutCause::Unsupported);
    assert!(
        reason.contains("past the 65536 one chain may hold"),
        "{reason}"
    );
    says_what_the_finding_says(&over.bytes, "fieldglass.tiff.ifd-limit", &reason);
    says_the_rest_is_unknown(&reason, 65_536);
}

#[test]
fn a_loop_leaves_nothing_out() {
    // The offset leads back to an IFD already read and listed: the chain as
    // written holds no other IFD, so nothing is lost.
    for (ifds, back_to) in [(1, 0), (2, 0), (2, 1)] {
        let spec = CLASSIC_LE;
        let mut built = build(spec, &vec![strip_image(spec, 4, 2, 8); ifds]);
        let target = built.ifds[back_to];
        built.set_next(ifds - 1, target);
        let tiff = Tiff::read(&built.bytes).expect("the file reads");
        assert_eq!(tiff.ifds().len(), ifds);
        assert!(tiff.problems()[0].message().contains("loop"));
        assert_eq!(left_out(&built.bytes), [], "{ifds} IFDs, back to {back_to}");
    }
}

/// The same `left_out` for a [`GeoTiffArrays`] built from a [`Tiff`] read
/// apart, which carries the chain's end with it.
#[test]
fn arrays_built_from_a_tiff_read_apart_leave_out_the_same() {
    let tiff = Tiff::read(NO_WIDTH).unwrap();
    let arrays = GeoTiffArrays::new(NO_WIDTH.to_vec(), tiff);
    assert_eq!(arrays.left_out(), left_out(NO_WIDTH));
}

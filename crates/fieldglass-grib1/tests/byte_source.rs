//! GRIB1 reads through the `ByteSource` seam (#697, ADR-0005).
//!
//! What this file checks rather than assumes: a decode prefetches exactly the
//! sections it then reads, in one batch; the scan's reads grow with the
//! messages rather than with the bytes, garbage and a GRIB2 message included;
//! one message decodes from a source that holds nothing but its own range; and
//! a source that serves short fails the parse rather than panicking or
//! answering with a field that looks complete.

use fieldglass_core::testing::{CutOff, FailsOne, Failure, OneRange, Recording, Starved};
use fieldglass_core::{ByteRange, FieldglassError};
use fieldglass_grib1::{Grib1Message, Grib1MessageKind, Grib1Reader};

fn fixture(path: &str) -> Vec<u8> {
    // Relative, like every other fixture read here: the wasm32-wasip1 run in
    // CI preopens only the crate directory and its parent.
    std::fs::read(path).expect("fixture")
}

/// Every GRIB1 fixture, by name.
fn corpus() -> Vec<(String, Vec<u8>)> {
    let mut paths: Vec<_> = std::fs::read_dir("tests/fixtures")
        .expect("fixture dir")
        .map(|e| e.expect("entry").path())
        .filter(|p| p.extension().is_some_and(|e| e == "grib1" || e == "grib"))
        .collect();
    paths.sort();
    paths
        .into_iter()
        .map(|p| {
            let name = p.file_name().unwrap().to_string_lossy().into_owned();
            (name, std::fs::read(&p).expect("fixture"))
        })
        .collect()
}

/// Several real messages behind a kilobyte of garbage, with a false start
/// between each pair and a GRIB2 message the scan has to step over.
fn multi_message_file() -> Vec<u8> {
    let mut file = vec![0x5a_u8; 1024];
    for name in [
        "cmc_wind_300_2010052400_p012.grib",
        "reduced_gg_n32.grib1",
        "spectral_complex_t63.grib1",
        "ecmwf_lfpw_msg0.grib1",
    ] {
        file.extend(fixture(&format!("tests/fixtures/{name}")));
        // The magic with edition 2 in its eighth byte: not a GRIB1 message.
        file.extend_from_slice(b"GRIB\0\0\0\x02 and then some padding");
    }
    file.extend(fixture("tests/other_edition/regular_latlon_surface.grib2"));
    file.extend(fixture("tests/fixtures/ieee32_cmc_wind.grib1"));
    file
}

/// Decoded values as bit patterns, so a `NaN` compares equal to itself.
fn bits(values: &[Option<f64>]) -> Vec<Option<u64>> {
    values.iter().map(|v| v.map(f64::to_bits)).collect()
}

#[test]
fn the_scan_over_a_source_finds_what_the_buffer_scan_finds() {
    let file = multi_message_file();
    let from_buffer = Grib1Reader::from_bytes(file.clone()).expect("buffer scan");
    let recording = Recording::new(&file);
    let from_source = Grib1Reader::from_source(&recording).expect("source scan");
    assert_eq!(from_buffer.message_count(), 5);
    assert_eq!(from_buffer.messages(), from_source.messages());
}

/// The scan is a chain — each message's length says where the next begins —
/// so it cannot be one batch. What it can be is bounded by the messages: a few
/// reads each, and never the data sections themselves.
#[test]
fn the_scan_reads_a_few_windows_per_message_and_never_the_data() {
    let file = multi_message_file();
    let recording = Recording::new(&file);
    let reader = Grib1Reader::from_source(&recording).expect("scan");
    let n = reader.message_count();

    let reads = recording.reads();
    // Per message: the search window that finds it, the indicator, the
    // trailing `7777`, and a few growing windows over the PDS, GDS and BMS
    // headers. Plus a handful of windows over the garbage, the false starts and
    // the GRIB2 message the search steps across.
    assert!(
        reads.len() <= 8 * n + 24,
        "{} reads to scan {n} messages",
        reads.len()
    );
    let fetched: u64 = reads.iter().map(|r| r.len).sum();
    assert!(
        fetched < file.len() as u64 / 2,
        "the scan fetched {fetched} of {} bytes",
        file.len()
    );
    assert!(
        recording.prefetches().is_empty(),
        "a scan has no plan to state"
    );
}

/// A megabyte of garbage before one message is a couple of dozen reads, not a
/// million.
#[test]
fn leading_garbage_costs_windows_not_bytes() {
    let mut file = vec![0_u8; 1 << 20];
    file.extend(fixture("tests/fixtures/ieee32_cmc_wind.grib1"));
    let recording = Recording::new(&file);
    let reader = Grib1Reader::from_source(&recording).expect("scan");
    assert_eq!(reader.message_count(), 1);
    assert_eq!(reader.messages()[0].byte_offset(), 1 << 20);
    let reads = recording.reads().len();
    assert!(reads <= 40, "{reads} reads to step over 1 MiB of garbage");
}

/// A metadata question reads a bounded prefix of the BDS, not the field.
///
/// `try_packing_label` and `try_message_kind` parse an 11-byte header and used to
/// prefetch and read the *whole* data section to get at it. Over a buffer that
/// is free; over a transport it downloads the field to answer a metadata
/// question, once per message in a listing — which is the shape a host builds a
/// file's message table with (#709).
///
/// What is asserted is the bytes, not the answers: both calls must still agree
/// with what they said before, and neither may read more than
/// `BDS_HEADER_PREFIX` from any message whose kind is decided by the header
/// alone. A message with the extra-flags bit set is exempt and says so — the
/// matrix sub-header's length depends on its coefficient lists, so that check
/// needs the section.
#[test]
fn a_metadata_question_reads_the_header_prefix_and_not_the_field() {
    const PREFIX: u64 = 18; // `fieldglass_grib1::BDS_HEADER_PREFIX`
    let mut checked = 0usize;
    let mut exempt = 0usize;
    for (name, bytes) in corpus() {
        let recording = Recording::new(&bytes);
        let reader = Grib1Reader::from_source(&recording).expect("fixture scans");
        let whole = Grib1Reader::from_bytes(bytes.clone()).expect("buffer scan");

        for i in 0..reader.message_count() {
            let bds_len = reader.messages()[i].bds_range().len;

            recording.clear();
            let label = reader.try_packing_label(i).expect("a buffer read");
            assert_eq!(
                label,
                whole.try_packing_label(i).expect("a buffer read"),
                "{name}[{i}]: label changed"
            );
            let read: u64 = recording.reads().iter().map(|r| r.len).sum();
            assert!(
                read <= PREFIX.min(bds_len),
                "{name}[{i}]: packing_label read {read} bytes of a {bds_len}-byte BDS"
            );

            recording.clear();
            let kind = reader.try_message_kind(i).expect("a buffer read");
            assert_eq!(
                kind,
                whole.try_message_kind(i).expect("a buffer read"),
                "{name}[{i}]: kind changed"
            );
            let read: u64 = recording.reads().iter().map(|r| r.len).sum();
            if read > PREFIX.min(bds_len) {
                // Only the extra-flags path may exceed it, and only to the
                // section it needs.
                assert!(
                    read <= PREFIX + bds_len,
                    "{name}[{i}]: message_kind read {read} bytes of a {bds_len}-byte BDS"
                );
                exempt += 1;
            }
            checked += 1;
        }
    }
    assert!(checked > 10, "only {checked} messages measured");
    // The corpus has to contain some ordinary messages, or the bound above is
    // vacuous — every one of them could have been taking the exempt path.
    assert!(
        exempt < checked,
        "every one of {checked} messages took the whole-section path"
    );
}

/// The sections a message's decode reads: the BMS when there is one, then the
/// BDS.
fn plan(m: &Grib1Message) -> Vec<ByteRange> {
    m.bms_range().into_iter().chain([m.bds_range()]).collect()
}

/// Every decode entry point resolves the sections it reads, prefetches them in
/// one batch, then reads exactly those: not a superset, which would fetch bytes
/// nobody wants, and not one request per section.
#[test]
fn a_decode_prefetches_its_sections_once_then_reads_exactly_them() {
    let (mut decoded, mut with_bitmap) = (0, 0);
    for (name, bytes) in corpus() {
        let recording = Recording::new(&bytes);
        let reader = Grib1Reader::from_source(&recording).expect("fixture scans");
        for (i, m) in reader.messages().iter().enumerate() {
            // Routing a gridded message reads the BDS header too, and is held
            // to the same rule — one batch, and it reads exactly that. What it
            // asks for is a **bounded prefix** of the BDS since #709, not the
            // whole section: eleven bytes of header decide a grid, and fetching
            // the field to read them is what that issue removed. A matrix
            // message is the exception and needs the section, because the
            // sub-header's length depends on its coefficient lists.
            recording.clear();
            let kind = reader.try_message_kind(i).expect("a buffer read");
            if matches!(kind, Grib1MessageKind::Grid | Grib1MessageKind::Matrix) {
                let prefix = ByteRange::new(m.bds_range().start, m.bds_range().len.min(18));
                // Two legal shapes, and the flag octet decides which. Without
                // the extra-flags bit the prefix settles it — one batch of at
                // most eighteen bytes. With it, the matrix sub-header has to be
                // read, so the section follows in a second batch; second-order
                // packing sets that bit too, so a `Grid` can take either path.
                let whole = vec![vec![prefix], vec![m.bds_range()]];
                assert!(
                    recording.prefetches() == vec![vec![prefix]] || recording.prefetches() == whole,
                    "{name}[{i}]: routing asked for {:?}",
                    recording.prefetches()
                );
                // Whichever it asked for, it read exactly that and nothing else.
                assert_eq!(
                    recording.reads(),
                    recording.prefetches().concat(),
                    "{name}[{i}]: routing read something it did not prefetch"
                );
            }

            recording.clear();
            let (expected, ok) = match kind {
                Grib1MessageKind::Grid => (plan(m), reader.decode_message_values(i).is_ok()),
                Grib1MessageKind::Matrix => (plan(m), reader.decode_matrix_message(i).is_ok()),
                Grib1MessageKind::Spectral => (
                    vec![m.bds_range()],
                    reader.decode_spectral_message(i).is_ok(),
                ),
                Grib1MessageKind::Unsupported => continue,
                other => panic!("a message kind this test does not know: {other:?}"),
            };
            if !ok {
                continue;
            }
            decoded += 1;
            if m.bms_range().is_some() {
                with_bitmap += 1;
            }
            assert_eq!(
                recording.prefetches(),
                vec![expected.clone()],
                "{name} message {i}: one batch, naming the sections"
            );
            assert_eq!(
                recording.reads(),
                expected,
                "{name} message {i}: reads exactly the batch"
            );
        }
    }
    // A count near zero would mean the loop above checked nothing, and the
    // two-section batch has to have been exercised at least once.
    assert!(decoded >= 15, "only {decoded} messages decoded");
    assert!(with_bitmap > 0, "no fixture exercised a BMS + BDS batch");
}

/// What a sidecar index makes possible: the host fetches one message's range,
/// and the message decodes from that alone, with no scan and no read outside
/// it — matching the whole-file decode of the same message.
#[test]
fn one_message_decodes_from_a_source_holding_only_its_range() {
    let file = multi_message_file();
    let whole = Grib1Reader::from_bytes(file.clone()).expect("scan");
    for (i, m) in whole.messages().iter().enumerate() {
        let held = ByteRange::new(m.byte_offset(), u64::from(m.is().total_length));
        let source = OneRange::new(&file, held);
        let one = Grib1Reader::from_message_at(&source, m.byte_offset())
            .unwrap_or_else(|e| panic!("message {i} alone: {e}"));
        assert_eq!(one.message_count(), 1);
        let got = &one.messages()[0];
        assert_eq!(
            got.message_index(),
            0,
            "message {i}: the one message is index 0"
        );
        assert_eq!(
            (got.byte_offset(), got.is(), got.pds(), got.gds()),
            (m.byte_offset(), m.is(), m.pds(), m.gds()),
            "message {i}: the sections are the file's"
        );
        assert_eq!(
            (got.bms_range(), got.bds_range()),
            (m.bms_range(), m.bds_range()),
            "message {i}: the offsets are still the file's"
        );
        assert_eq!(
            one.number_included(0).expect("alone"),
            whole.number_included(i).expect("whole"),
            "message {i}"
        );
        assert_eq!(
            one.ensemble_member(0).expect("alone"),
            whole.ensemble_member(i).expect("whole"),
            "message {i}"
        );
        match whole.try_message_kind(i).expect("a buffer read") {
            Grib1MessageKind::Spectral => assert_eq!(
                one.decode_spectral_message(0).expect("alone"),
                whole.decode_spectral_message(i).expect("whole"),
            ),
            _ => assert_eq!(
                bits(&one.decode_message_raster(0).expect("alone")),
                bits(&whole.decode_message_raster(i).expect("whole")),
                "message {i}"
            ),
        }
    }
    // And that source really holds only the one range: the scan, which reads
    // from the start of the file, cannot run over it.
    let m = &whole.messages()[1];
    let source = OneRange::new(
        &file,
        ByteRange::new(m.byte_offset(), u64::from(m.is().total_length)),
    );
    assert!(Grib1Reader::from_source(&source).is_err());
}

/// Handed an offset directly, the reader has not been through the scan, so it
/// holds the offset to what the scan would have: an edition-1 indicator there.
#[test]
fn an_offset_that_is_not_a_grib1_message_is_refused_not_searched_from() {
    let file = multi_message_file();
    let whole = Grib1Reader::from_bytes(file.clone()).expect("scan");
    let first = whole.messages()[0].byte_offset();
    assert!(Grib1Reader::from_message_at(file.as_slice(), first + 1).is_err());
    assert!(
        Grib1Reader::from_message_at(file.as_slice(), 0).is_err(),
        "garbage"
    );
    // The GRIB2 message sits just before the last GRIB1 one.
    let grib2_len = fixture("tests/other_edition/regular_latlon_surface.grib2").len();
    let grib2_at = whole.messages()[4].byte_offset() - grib2_len as u64;
    let err = Grib1Reader::from_message_at(file.as_slice(), grib2_at).expect_err("edition 2");
    assert!(err.to_string().contains("edition"), "{err}");
    assert!(Grib1Reader::from_message_at(file.as_slice(), file.len() as u64 + 1).is_err());
}

/// A response cut off anywhere in the message fails the scan, at every cut
/// point and without a panic. The scan reads the trailing `7777` as well as
/// the headers, so no truncation of the message gets past it to a decode.
#[test]
fn a_source_cut_off_anywhere_fails_the_scan_cleanly() {
    let bytes = fixture("tests/fixtures/ieee32_cmc_wind.grib1");
    for cut in 0..bytes.len() as u64 {
        let source = CutOff::new(&bytes, cut);
        assert!(
            Grib1Reader::from_source(&source).is_err(),
            "a cut at {cut} of {} scanned",
            bytes.len()
        );
    }
    let whole = CutOff::new(&bytes, bytes.len() as u64);
    assert_eq!(
        Grib1Reader::from_source(&whole)
            .expect("uncut")
            .message_count(),
        1
    );
}

/// A source whose sections come back short after the scan — a data transfer
/// that was truncated — fails every call that reads them, rather than decoding
/// a short buffer into a field that looks complete.
#[test]
fn a_decode_whose_sections_come_back_short_fails_cleanly() {
    let bytes = fixture("tests/fixtures/ieee32_cmc_wind.grib1");
    let source = Starved::new(&bytes);
    let reader = Grib1Reader::from_source(&source).expect("scan");
    assert_eq!(
        reader.try_message_kind(0).expect("a buffer read"),
        Grib1MessageKind::Grid
    );
    source.arm();
    let err = reader.decode_message_values(0).expect_err("short BDS");
    assert!(
        matches!(err.kind(), FieldglassError::ShortRead { .. }),
        "a truncated transfer is its own error, not a malformed file: {err}"
    );
    assert!(reader.decode_message_raster(0).is_err());
    // A metadata question answers the short read as itself too (#2512),
    // where it used to answer `None` and `Unsupported`.
    for err in [
        reader
            .try_packing_label(0)
            .map(|_| ())
            .expect_err("short BDS header"),
        reader
            .try_message_kind(0)
            .map(|_| ())
            .expect_err("short BDS header"),
    ] {
        assert!(
            matches!(err.kind(), FieldglassError::ShortRead { .. }),
            "{err}"
        );
    }
    // The deprecated forms keep their answers.
    #[allow(deprecated)]
    {
        assert_eq!(reader.packing_label(0), None);
        assert_eq!(reader.message_kind(0), Grib1MessageKind::Unsupported);
    }
}

/// Metadata question `q` about message `i`, its answer worded so the three
/// compare alike.
fn metadata_answer(
    reader: &Grib1Reader<impl fieldglass_core::ByteSource>,
    q: usize,
    i: usize,
) -> Result<String, FieldglassError> {
    match q {
        0 => reader.try_message_kind(i).map(|k| format!("{k:?}")),
        1 => reader.try_packing_label(i).map(|l| format!("{l:?}")),
        _ => reader
            .try_spectral_counts_disagree(i)
            .map(|c| format!("{c:?}")),
    }
}

/// A read that fails in a metadata question is the source's error, of the
/// source's own kind, and never an answer about the message (#2512):
/// `try_message_kind` does not call it `Unsupported`, `try_packing_label`
/// does not call it a header that does not parse, and
/// `try_spectral_counts_disagree` does not call it counts that agree.
///
/// Every read each question makes is failed in turn, in each of the four ways
/// a source fails, over every message of every fixture.
#[test]
fn a_failed_read_in_a_metadata_question_is_the_sources_error() {
    let (mut failed, mut whole_sections) = (0usize, 0usize);
    for (name, bytes) in corpus() {
        let whole = Grib1Reader::from_bytes(bytes.clone()).expect("buffer scan");
        for i in 0..whole.message_count() {
            for q in 0..3 {
                let want = metadata_answer(&whole, q, i).expect("a buffer read");
                for &how in Failure::ALL {
                    for k in 0.. {
                        let source = FailsOne::new(bytes.as_slice(), usize::MAX, how);
                        let reader = Grib1Reader::from_source(&source).expect("scan");
                        let before = source.reads();
                        source.arm(k);
                        let got = metadata_answer(&reader, q, i);
                        let made = source.reads() - before;
                        if made <= k {
                            // Read `k` was never asked for: every read it made
                            // came back whole.
                            assert_eq!(got.ok().as_ref(), Some(&want), "{name}[{i}] q{q}");
                            break;
                        }
                        let e = got.expect_err(&format!(
                            "{name}[{i}] q{q}: {how:?} read {k} failed and it answered"
                        ));
                        assert!(
                            how.is(&e),
                            "{name}[{i}] q{q}: {how:?} read {k} failed as {e}"
                        );
                        failed += 1;
                        whole_sections += usize::from(k == 1);
                    }
                }
            }
        }
    }
    assert!(
        failed > 100,
        "only {failed} failed reads reached a question"
    );
    // The extra-flags path reads the section after the prefix; it has to have
    // been failed too.
    assert!(whole_sections > 0, "no question made a second read");
}

/// The indicator read at an offset handed in directly is checked for length
/// (#998): a source that serves one byte fewer than asked is a short read, not
/// an indicator that "requires N bytes".
#[test]
fn a_short_indicator_read_at_an_offset_is_a_short_read() {
    use fieldglass_core::testing::Short;

    let file = multi_message_file();
    let whole = Grib1Reader::from_bytes(file.clone()).expect("scan");
    let at = whole.messages()[0].byte_offset();
    let err = Grib1Reader::from_message_at(Short::new(file, at, 1), at)
        .map(|_| ())
        .expect_err("a truncated indicator read is no verdict");
    assert!(
        matches!(err.kind(), FieldglassError::ShortRead { .. }),
        "{err}"
    );
}

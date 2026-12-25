//! GRIB2 reads through the `ByteSource` seam (#697, ADR-0005).
//!
//! What this file checks rather than assumes: a decode prefetches exactly the
//! sections it then reads, in one batch; the scan's reads grow with the
//! messages rather than with the bytes, garbage and a GRIB1 message included;
//! one message decodes from a source that holds nothing but its own range; and
//! a source that serves short fails the parse rather than panicking or
//! answering with a field that looks complete.

use fieldglass_core::testing::{CutOff, OneRange, Recording, Starved};
use fieldglass_core::{ByteRange, FieldglassError};
use fieldglass_grib2::{Grib2Message, Grib2Reader};

fn fixture(path: &str) -> Vec<u8> {
    // Relative, like every other fixture read here: the wasm32-wasip1 run in
    // CI preopens only the crate directory and its parent.
    std::fs::read(path).expect("fixture")
}

/// Every GRIB2 fixture, by name.
fn corpus() -> Vec<(String, Vec<u8>)> {
    let mut paths: Vec<_> = std::fs::read_dir("tests/fixtures")
        .expect("fixture dir")
        .map(|e| e.expect("entry").path())
        .filter(|p| p.extension().is_some_and(|e| e == "grib2"))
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
/// between each pair and a GRIB1 message the scan has to step over.
fn multi_message_file() -> Vec<u8> {
    let mut file = vec![0x5a_u8; 1024];
    for name in [
        "gfs_c255_latlon.grib2",
        "rap_jpeg2000_lambert.grib2",
        "ecmwf_ccsds_latlon.grib2",
        "regular_latlon_surface.grib2",
    ] {
        file.extend(fixture(&format!("tests/fixtures/{name}")));
        // The magic with edition 1 in its eighth byte: not a GRIB2 message.
        file.extend_from_slice(b"GRIB\0\0\0\x01 and then some padding");
    }
    file.extend(fixture("tests/other_edition/ieee32_cmc_wind.grib1"));
    file.extend(fixture("tests/fixtures/healpix_n2_nested.grib2"));
    file
}

/// Where a message sits and what it records, for comparing two readers'
/// answers without depending on the parsed sections being comparable.
fn layout(m: &Grib2Message) -> (u64, Option<ByteRange>, ByteRange, ByteRange) {
    (m.byte_offset(), m.lus_range(), m.bms_range(), m.ds_range())
}

/// Decoded values as bit patterns, so a `NaN` compares equal to itself.
fn bits(values: &[Option<f64>]) -> Vec<Option<u64>> {
    values.iter().map(|v| v.map(f64::to_bits)).collect()
}

#[test]
fn the_scan_over_a_source_finds_what_the_buffer_scan_finds() {
    let file = multi_message_file();
    let from_buffer = Grib2Reader::from_bytes(file.clone()).expect("buffer scan");
    let recording = Recording::new(&file);
    let from_source = Grib2Reader::from_source(&recording).expect("source scan");
    assert_eq!(
        from_buffer.message_count(),
        5,
        "four GRIB2 messages and HEALPix"
    );
    let a: Vec<_> = from_buffer.messages().iter().map(layout).collect();
    let b: Vec<_> = from_source.messages().iter().map(layout).collect();
    assert_eq!(a, b);
}

/// The scan is a chain — each message's length says where the next begins —
/// so it cannot be one batch. What it can be is bounded by the messages: a few
/// reads each, and never the data sections themselves. Before #697 there were
/// no reads to count; over a transport the naive form of the same scan is one
/// read per skipped byte, which here would be thousands.
#[test]
fn the_scan_reads_a_few_windows_per_message_and_never_the_data() {
    let file = multi_message_file();
    let recording = Recording::new(&file);
    let reader = Grib2Reader::from_source(&recording).expect("scan");
    let n = reader.message_count();

    let reads = recording.reads();
    // Per message: the search window that finds it, the indicator, the
    // trailing `7777`, and a few growing windows over §1–§7's headers. Plus a
    // handful of windows over the garbage, the false starts and the GRIB1
    // message the search steps across.
    assert!(
        reads.len() <= 8 * n + 24,
        "{} reads to scan {n} messages",
        reads.len()
    );
    let fetched: u64 = reads.iter().map(|r| r.len).sum();
    assert!(
        fetched < file.len() as u64 / 8,
        "the scan fetched {fetched} of {} bytes",
        file.len()
    );
    // No read starts inside a data section: the scan reads §7's header from
    // where it begins and then jumps to the trailing `7777`. The payload is a
    // decode's to fetch, not the scan's.
    for m in reader.messages() {
        let (start, end) = (m.ds_range().start, m.ds_range().start + m.ds_range().len);
        for r in reads.iter() {
            assert!(
                !(r.start > start && r.start < end),
                "{r:?} starts inside the data section {:?}",
                m.ds_range()
            );
        }
    }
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
    file.extend(fixture("tests/fixtures/regular_latlon_surface.grib2"));
    let recording = Recording::new(&file);
    let reader = Grib2Reader::from_source(&recording).expect("scan");
    assert_eq!(reader.message_count(), 1);
    assert_eq!(reader.messages()[0].byte_offset(), 1 << 20);
    let reads = recording.reads().len();
    assert!(reads <= 40, "{reads} reads to step over 1 MiB of garbage");
}

/// Every decode entry point resolves the sections it reads, prefetches them in
/// one batch, then reads exactly those: not a superset, which would fetch bytes
/// nobody wants, and not one request per section.
#[test]
fn a_decode_prefetches_its_sections_once_then_reads_exactly_them() {
    let mut decoded = 0;
    for (name, bytes) in corpus() {
        let recording = Recording::new(&bytes);
        let reader = Grib2Reader::from_source(&recording).expect("fixture scans");
        for (i, m) in reader.messages().iter().enumerate() {
            let (plan, ok) = if m.gds().spherical_harmonic().is_some() {
                recording.clear();
                (
                    vec![m.ds_range()],
                    reader.decode_spectral_message(i).is_ok(),
                )
            } else if m.gds().bifourier().is_some() {
                recording.clear();
                (
                    vec![m.ds_range()],
                    reader.decode_bifourier_message(i).is_ok(),
                )
            } else {
                recording.clear();
                let ok = reader.decode_message_values(i).is_ok();
                (vec![m.bms_range(), m.ds_range()], ok)
            };
            if !ok {
                continue;
            }
            decoded += 1;
            assert_eq!(
                recording.prefetches(),
                vec![plan.clone()],
                "{name} message {i}: one batch, naming the sections"
            );
            assert_eq!(
                recording.reads(),
                plan,
                "{name} message {i}: reads exactly the batch"
            );
        }
    }
    // The corpus is 53 fixtures; a count near zero would mean the loop above
    // checked nothing.
    assert!(decoded >= 45, "only {decoded} messages decoded");
}

/// What a sidecar index makes possible: the host fetches one message's range,
/// and the message decodes from that alone, with no scan and no read outside
/// it — matching the whole-file decode of the same message.
#[test]
fn one_message_decodes_from_a_source_holding_only_its_range() {
    let file = multi_message_file();
    let whole = Grib2Reader::from_bytes(file.clone()).expect("scan");
    for (i, m) in whole.messages().iter().enumerate() {
        let held = ByteRange::new(m.byte_offset(), m.is().total_length);
        let source = OneRange::new(&file, held);
        let one = Grib2Reader::from_message_at(&source, m.byte_offset())
            .unwrap_or_else(|e| panic!("message {i} alone: {e}"));
        assert_eq!(one.message_count(), 1);
        assert_eq!(one.messages()[0].message_index(), 0);
        assert_eq!(
            layout(&one.messages()[0]),
            layout(m),
            "message {i}: the offsets are still the file's"
        );
        if m.gds().dimensions().is_none() {
            // HEALPix: no raster, but its stored field still decodes.
            assert_eq!(
                bits(&one.decode_message_values(0).expect("healpix")),
                bits(&whole.decode_message_values(i).expect("healpix"))
            );
            continue;
        }
        assert_eq!(
            bits(&one.decode_message_raster(0).expect("alone")),
            bits(&whole.decode_message_raster(i).expect("whole")),
            "message {i}"
        );
    }
    // And that source really holds only the one range: the scan, which reads
    // from the start of the file, cannot run over it.
    let m = &whole.messages()[1];
    let source = OneRange::new(&file, ByteRange::new(m.byte_offset(), m.is().total_length));
    assert!(Grib2Reader::from_source(&source).is_err());
}

/// Handed an offset directly, the reader has not been through the scan, so it
/// holds the offset to what the scan would have: an edition-2 indicator there.
#[test]
fn an_offset_that_is_not_a_grib2_message_is_refused_not_searched_from() {
    let file = multi_message_file();
    let whole = Grib2Reader::from_bytes(file.clone()).expect("scan");
    let first = whole.messages()[0].byte_offset();
    assert!(Grib2Reader::from_message_at(file.as_slice(), first + 1).is_err());
    assert!(
        Grib2Reader::from_message_at(file.as_slice(), 0).is_err(),
        "garbage"
    );
    // The GRIB1 message sits just before the last GRIB2 one.
    let grib1_len = fixture("tests/other_edition/ieee32_cmc_wind.grib1").len();
    let grib1_at = whole.messages()[4].byte_offset() - grib1_len as u64;
    let err = Grib2Reader::from_message_at(file.as_slice(), grib1_at).expect_err("edition 1");
    assert!(err.to_string().contains("edition"), "{err}");
    assert!(Grib2Reader::from_message_at(file.as_slice(), file.len() as u64 + 1).is_err());
}

/// A response cut off anywhere in the message fails the scan, at every cut
/// point and without a panic. The scan reads the trailing `7777` as well as
/// the headers, so no truncation of the message gets past it to a decode.
#[test]
fn a_source_cut_off_anywhere_fails_the_scan_cleanly() {
    let bytes = fixture("tests/fixtures/regular_latlon_surface.grib2");
    for cut in 0..bytes.len() as u64 {
        let source = CutOff::new(&bytes, cut);
        assert!(
            Grib2Reader::from_source(&source).is_err(),
            "a cut at {cut} of {} scanned",
            bytes.len()
        );
    }
    let whole = CutOff::new(&bytes, bytes.len() as u64);
    assert_eq!(
        Grib2Reader::from_source(&whole)
            .expect("uncut")
            .message_count(),
        1
    );
}

/// A source whose sections come back short after the scan — a data transfer
/// that was truncated — fails every decode that reads them, rather than
/// decoding a short buffer into a field that looks complete.
#[test]
fn a_decode_whose_sections_come_back_short_fails_cleanly() {
    let bytes = fixture("tests/fixtures/regular_latlon_surface.grib2");
    let source = Starved::new(&bytes);
    let reader = Grib2Reader::from_source(&source).expect("scan");
    source.arm();
    let err = reader.decode_message_values(0).expect_err("short sections");
    assert!(
        matches!(err.kind(), FieldglassError::ShortRead { .. }),
        "a truncated transfer is its own error, not a malformed file: {err}"
    );
    assert!(reader.decode_message_raster(0).is_err());
}

/// The indicator read at an offset handed in directly is checked for length
/// (#998): a source that serves one byte fewer than asked is a short read, not
/// an indicator that "requires N bytes".
#[test]
fn a_short_indicator_read_at_an_offset_is_a_short_read() {
    use fieldglass_core::testing::Short;

    let file = multi_message_file();
    let whole = Grib2Reader::from_bytes(file.clone()).expect("scan");
    let at = whole.messages()[0].byte_offset();
    let err = Grib2Reader::from_message_at(Short::new(file, at, 1), at)
        .map(|_| ())
        .expect_err("a truncated indicator read is no verdict");
    assert!(
        matches!(err.kind(), FieldglassError::ShortRead { .. }),
        "{err}"
    );
}

/// What [`FailsOne`] makes of the read it fails.
#[derive(Clone, Copy, Debug)]
enum Failure {
    Io,
    Short,
    NotFetched,
    Canceled,
}

impl Failure {
    const ALL: [Self; 4] = [Self::Io, Self::Short, Self::NotFetched, Self::Canceled];

    /// Whether `err` is this failure, as the reader passes it on.
    fn is(self, err: &FieldglassError) -> bool {
        match (self, err.kind()) {
            (Self::Io, FieldglassError::Io(e)) => e.to_string() == "the transport failed",
            (Self::Short, FieldglassError::ShortRead { .. })
            | (Self::NotFetched, FieldglassError::NotFetched { .. })
            | (Self::Canceled, FieldglassError::Canceled) => true,
            _ => false,
        }
    }
}

/// A buffer whose read number `fail` (counted from 0) fails as `how`: a
/// short read comes back with half the bytes, as a cut-off transfer does.
struct FailsOne {
    bytes: Vec<u8>,
    fail: usize,
    how: Failure,
    reads: std::sync::atomic::AtomicUsize,
}

impl FailsOne {
    fn new(bytes: Vec<u8>, fail: usize, how: Failure) -> Self {
        Self {
            bytes,
            fail,
            how,
            reads: std::sync::atomic::AtomicUsize::new(0),
        }
    }
}

impl fieldglass_core::ByteSource for FailsOne {
    fn size(&self) -> u64 {
        self.bytes.len() as u64
    }

    fn read(&self, range: ByteRange) -> Result<std::borrow::Cow<'_, [u8]>, FieldglassError> {
        let n = self
            .reads
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let got = self.bytes.read(range)?;
        if n != self.fail {
            return Ok(got);
        }
        match self.how {
            Failure::Io => Err(std::io::Error::other("the transport failed").into()),
            Failure::Short => Ok(got[..got.len() / 2].to_vec().into()),
            Failure::NotFetched => Err(FieldglassError::not_fetched(vec!["object".into()])),
            Failure::Canceled => Err(FieldglassError::Canceled),
        }
    }
}

/// Every read of validating `file`, failed in turn with each failure, is
/// that failure: `validate` answers a failure of the source as an error,
/// never as a finding about the file (#2482). A short window that still
/// held what the parse asked for loses nothing, and validates as `clean`.
fn every_failed_read_of_a_validation_is_the_sources(name: &str, file: &[u8]) {
    let reads = Recording::new(file.to_vec());
    let clean = Grib2Reader::validate(&reads).expect("in memory");
    let count = reads.reads().len();
    assert!(count > 0, "{name}");
    for how in Failure::ALL {
        for fail in 0..count {
            let source = FailsOne::new(file.to_vec(), fail, how);
            match Grib2Reader::validate(source) {
                Err(err) => assert!(how.is(&err), "{name}: {how:?} read {fail}: {err:?}"),
                Ok(found) if matches!(how, Failure::Short) => {
                    assert_eq!(
                        format!("{found:?}"),
                        format!("{clean:?}"),
                        "{name}: read {fail}"
                    );
                }
                Ok(found) => {
                    panic!("{name}: {how:?} read {fail} failed and validated: {found:#?}")
                }
            }
        }
    }
}

/// A broken message whose length and `7777` hold, between two whole ones:
/// the scan reads the broken one's end again to step over it, and a failure
/// of that read was taken for an end that could not be found.
#[test]
fn a_validating_scan_a_read_fails_in_is_the_sources_error() {
    let file = fixture("tests/validator_fixtures/resume_after_delimited.grib2");
    assert_eq!(
        Grib2Reader::validate(file.clone())
            .expect("in memory")
            .len(),
        1
    );
    every_failed_read_of_a_validation_is_the_sources("resume_after_delimited", &file);
}

/// Every validator fixture, each breaking a rule. A refusal's finding reads
/// the length of the section it covers, and a failure of that read left the
/// finding without its byte length rather than failing the validation.
#[test]
fn every_failed_read_of_validating_a_broken_file_is_the_sources_error() {
    let mut paths: Vec<_> = std::fs::read_dir("tests/validator_fixtures")
        .expect("fixture dir")
        .map(|e| e.expect("entry").path())
        .filter(|p| p.extension().is_some_and(|e| e == "grib2"))
        .collect();
    paths.sort();
    assert!(paths.len() > 30, "{} fixtures", paths.len());
    for path in paths {
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        every_failed_read_of_a_validation_is_the_sources(&name, &fixture(path.to_str().unwrap()));
    }
}

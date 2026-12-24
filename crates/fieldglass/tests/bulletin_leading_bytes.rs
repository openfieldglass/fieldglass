//! A GRIB or BUFR message found after bytes that are not bulletin framing
//! opens as a repair, and `Session::findings` names it (#2245): binary
//! octets between a heading and the message, a heading that is out of shape,
//! and FORTRAN record markers. The message must state a length that ends on
//! `7777`, so a text bulletin, or a marker with a wrong length, stays
//! unknown. The reader then reads from that message, so a decoy section 0
//! among the bytes skipped doesn't stop it (#2265). Driven through `Session::open` and `Session::open_source` over
//! committed bytes, so this runs under wasm32 too.
#![cfg(all(feature = "bufr", feature = "grib1", feature = "grib2"))]

use fieldglass::{
    DecodeOptions, Dtype, Finding, Format, ReaderAction, Session, SourceFormat, detect_from_bytes,
};

/// NESDIS GOES-16 winds from the eccodes test data: a starting line and the
/// heading `INRX17 KNES 090846`, then the octets `00 00 43 90`, then a BUFR
/// message of 17,295 bytes, which ends past the detection window.
const GOES16: &[u8] = include_bytes!("fixtures/goes16_nm.bufr");
/// EUMETSAT Sentinel-3 altimetry from the eccodes test data: an FTP length
/// field, a starting line and the heading `ISZX02 EUMS 552121`, whose day 55
/// is out of range, then a BUFR message of 5,257 bytes.
const SRALS3: &[u8] = include_bytes!("fixtures/srals3_eumetsat.bufr");
/// NCEP's DX tables and upper-air data, as plain messages.
const NCEP_DX: &[u8] = include_bytes!("../../fieldglass-bufr/tests/fixtures/ncep_dx.bufr");
const GRIB1: &[u8] = include_bytes!("../../fieldglass-grib1/tests/fixtures/ecmwf_lfpw_msg0.grib1");
const GRIB2: &[u8] =
    include_bytes!("../../fieldglass-grib2/tests/fixtures/complex_regular_latlon.grib2");

/// The rule every repair here names.
const RULE: &str = "gts.message.start";

/// `bytes` opened both ways, each checked to be `format` with the one repair
/// `message` at `offset` covering `skipped` bytes, then any of the reader's
/// own findings.
fn opened(bytes: &[u8], format: SourceFormat, offset: u64, skipped: u64, message: &str) -> Session {
    let mut sessions = Vec::new();
    for session in [
        Session::open(bytes.to_vec()).expect("opens"),
        Session::open_source(bytes.to_vec()).expect("opens from a source"),
    ] {
        assert_eq!(session.format(), format);
        let found = session.findings();
        let repair: &Finding = found.first().expect("a repair is listed");
        assert_eq!(repair.rule(), RULE);
        assert_eq!(repair.action(), ReaderAction::Ignored);
        assert_eq!(repair.location().byte_offset, Some(offset));
        assert_eq!(repair.byte_length(), Some(skipped));
        assert_eq!(repair.message(), message);
        assert!(
            found[1..].iter().all(|f| f.rule() != RULE),
            "one repair: {found:#?}"
        );
        sessions.push(session);
    }
    sessions.pop().expect("two sessions")
}

/// The messages of a BUFR session as (offset, length, subsets, refused).
fn listed(session: &Session) -> Vec<(u64, Option<u64>, Option<u32>, bool)> {
    session
        .report_messages()
        .expect("BUFR lists its messages")
        .iter()
        .map(|m| {
            (
                m.offset_bytes,
                m.length_bytes,
                m.subset_count,
                m.refusal.is_some(),
            )
        })
        .collect()
}

/// `listed` of the bare `message` opened alone, moved to `at`.
fn listed_at(message: &[u8], at: u64) -> Vec<(u64, Option<u64>, Option<u32>, bool)> {
    let bare = Session::open(message.to_vec()).expect("the bare message opens");
    listed(&bare)
        .into_iter()
        .map(|(o, l, s, r)| (o + at, l, s, r))
        .collect()
}

/// The four octets the GOES-16 file has between its heading and the
/// message, and is read past.
#[test]
fn goes16_s_octets_after_the_heading_are_skipped() {
    assert_eq!(detect_from_bytes(GOES16), Format::Bufr);
    assert_eq!(&GOES16[31..35], b"\0\0\x43\x90");
    let session = opened(
        GOES16,
        SourceFormat::Bufr,
        31,
        4,
        "4 bytes from byte 31 to the BUFR message at byte 35 are not bulletin framing as \
         WMO-No. 386 gives it, and were skipped to read the message",
    );
    let length = 17_295;
    assert_eq!(listed(&session), listed_at(&GOES16[35..35 + length], 35));
    assert_eq!(listed(&session)[0].2, Some(461));
    let report = session.report(0, 0).expect("the first subset decodes");
    let bare = Session::open(GOES16[35..35 + length].to_vec()).unwrap();
    assert_eq!(
        format!("{report:?}"),
        format!("{:?}", bare.report(0, 0).unwrap())
    );
}

/// EUMETSAT's heading says day 55, which no month has, so the heading is
/// not framing; the message after it is found by its section 0.
#[test]
fn eumetsat_s_heading_with_day_55_is_skipped() {
    assert_eq!(&SRALS3[20..38], b"ISZX02 EUMS 552121");
    assert_eq!(detect_from_bytes(SRALS3), Format::Bufr);
    let session = opened(
        SRALS3,
        SourceFormat::Bufr,
        0,
        41,
        "the 41 bytes before the BUFR message at byte 41 are not bulletin framing as \
         WMO-No. 386 gives it, and were skipped to read the message",
    );
    assert_eq!(listed(&session), listed_at(&SRALS3[41..41 + 5257], 41));
    // Its one message names EUMETSAT's local table, which is not bundled.
    let messages = session.report_messages().unwrap();
    let refusal = messages[0].refusal.as_ref().expect("refused");
    let words = format!("{:?}", refusal.error);
    assert!(words.contains("local") && words.contains("254"), "{words}");
}

/// NCEP's files may be FORTRAN-blocked: each message between two four-octet
/// record lengths, so the file starts with one.
#[test]
fn a_fortran_blocked_file_opens_past_its_first_marker() {
    let plain = Session::open(NCEP_DX.to_vec()).unwrap();
    let mut blocked = Vec::new();
    let mut expected = Vec::new();
    for (offset, length, subsets, refused) in listed(&plain) {
        let (start, len) = (offset as usize, length.expect("a length") as usize);
        let marker = u32::try_from(len).unwrap().to_be_bytes();
        blocked.extend_from_slice(&marker);
        expected.push((blocked.len() as u64, length, subsets, refused));
        blocked.extend_from_slice(&NCEP_DX[start..start + len]);
        blocked.extend_from_slice(&marker);
    }
    assert_eq!(detect_from_bytes(&blocked), Format::Bufr);
    let session = opened(
        &blocked,
        SourceFormat::Bufr,
        0,
        4,
        "the 4 bytes before the BUFR message at byte 4 are not bulletin framing as WMO-No. 386 \
         gives it, and were skipped to read the message",
    );
    assert_eq!(listed(&session), expected);
}

/// GRIB in the same shapes: octets after a heading, a heading out of shape,
/// and a FORTRAN record marker. Each decodes as the bare file does.
#[test]
fn grib_with_the_same_leading_bytes_opens_as_the_bare_file() {
    let options = DecodeOptions::new(Dtype::Auto);
    for (bare, format, name) in [
        (GRIB1, SourceFormat::Grib1, "GRIB edition 1"),
        (GRIB2, SourceFormat::Grib2, "GRIB edition 2"),
    ] {
        let expected = Session::open(bare.to_vec()).unwrap();
        let want = format!("{:?}", expected.decode(0, &options).unwrap().values);
        let heading = b"\x01\r\r\n685\r\r\nHTXA50 KWBC 090846\r\r\n";
        let cases: [(Vec<u8>, u64, u64, String); 3] = [
            (
                [&heading[..], b"\0\0\x43\x90", bare].concat(),
                31,
                4,
                format!(
                    "4 bytes from byte 31 to the {name} message at byte 35 are not bulletin \
                     framing as WMO-No. 386 gives it, and were skipped to read the message"
                ),
            ),
            (
                [&b"HTXA50 KWBC 550000\r\r\n"[..], bare].concat(),
                0,
                21,
                format!(
                    "the 21 bytes before the {name} message at byte 21 are not bulletin framing \
                     as WMO-No. 386 gives it, and were skipped to read the message"
                ),
            ),
            (
                {
                    let marker = u32::try_from(bare.len()).unwrap().to_be_bytes();
                    [&marker[..], bare, &marker[..]].concat()
                },
                0,
                4,
                format!(
                    "the 4 bytes before the {name} message at byte 4 are not bulletin framing as \
                     WMO-No. 386 gives it, and were skipped to read the message"
                ),
            ),
        ];
        for (bytes, offset, skipped, message) in cases {
            let session = opened(&bytes, format.clone(), offset, skipped, &message);
            assert_eq!(session.count(), expected.count(), "{name}");
            let got = format!("{:?}", session.decode(0, &options).unwrap().values);
            assert_eq!(got, want, "{name}");
        }
    }
}

/// Bytes that hold the letters but not a message that ends where it says
/// stay unknown: a text bulletin that names BUFR or GRIB, or holds a whole
/// message in its text, and a marker whose length misses its `7777`.
#[test]
fn no_message_that_ends_on_7777_is_no_repair() {
    let bufr = &GOES16[35..35 + 17_295];
    let refused = |bytes: &[u8], why: &str| {
        assert_eq!(detect_from_bytes(bytes), Format::Unknown, "{why}");
        assert!(Session::open(bytes.to_vec()).is_err(), "{why}");
        assert!(Session::open_source(bytes.to_vec()).is_err(), "{why}");
    };
    let text = |words: &[u8]| {
        let mut out = b"\x01\r\r\n123\r\r\nSMDL01 EDZW 110000\r\r\n".to_vec();
        out.extend_from_slice(words);
        out.extend_from_slice(b"\r\r\n\x03");
        out
    };
    refused(
        &text(b"AAXX 11001 BUFR GRIB NIL"),
        "a text bulletin naming both",
    );
    refused(
        &text(&[&b"AAXX "[..], bufr].concat()),
        "a whole BUFR in a text bulletin",
    );
    refused(
        &text(&[&b"AAXX "[..], GRIB2].concat()),
        "a whole GRIB2 in a text bulletin",
    );
    refused(b"a note about BUFR and GRIB files\n", "plain text");
    // Leading octets that are not text, then a message whose length is one
    // short or one long of its `7777`, or with no `7777` at all.
    for (change, why) in [(-1i64, "one short"), (1, "one long")] {
        let mut wrong = bufr.to_vec();
        let length = 17_295i64 + change;
        wrong[4..7].copy_from_slice(&length.to_be_bytes()[5..]);
        refused(&[&b"\0\0\x43\x90"[..], &wrong].concat(), why);
    }
    let mut no_end = bufr.to_vec();
    no_end.truncate(no_end.len() - 4);
    no_end.extend_from_slice(b"7778");
    refused(&[&b"\0\0\x43\x90"[..], &no_end].concat(), "no 7777");
    // A GRIB2 whose eight-octet length misses its end, and a GRIB2 cut
    // before its end.
    let mut grib2 = GRIB2.to_vec();
    grib2[15] ^= 1;
    refused(
        &[&b"\0\0\x43\x90"[..], &grib2].concat(),
        "a GRIB2 length off by one",
    );
    refused(
        &[&b"\0\0\x43\x90"[..], &GRIB2[..GRIB2.len() - 1]].concat(),
        "a GRIB2 cut short",
    );
    // BUFR edition 1 states no length, so nothing says where it ends.
    let mut edition_1 = bufr.to_vec();
    edition_1[7] = 1;
    refused(
        &[&b"\0\0\x43\x90"[..], &edition_1].concat(),
        "BUFR edition 1",
    );
}

/// A coordinate file has no findings to show a repair in, so `attach_grid`
/// refuses one that needs it, in the repair's words.
#[test]
fn attach_grid_refuses_a_coordinate_file_that_needs_the_repair() {
    let mut session = Session::open(
        include_bytes!("../../fieldglass-grib2/tests/fixtures/icon_d2_t_2m.grib2").to_vec(),
    )
    .unwrap();
    let clat = include_bytes!("../../fieldglass-grib2/tests/fixtures/icon_d2_clat.grib2");
    let err = session
        .attach_grid([&b"\0\0\0\x10"[..], clat].concat())
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("the 4 bytes before the GRIB edition 2 message at byte 4"),
        "{err}"
    );
    // Bytes detection finds no container in are refused with its reason
    // (#2336).
    let err = session
        .attach_grid([&b"GRIB\0\0\0\x03"[..], clat].concat())
        .unwrap_err()
        .to_string();
    assert!(
        err.ends_with(
            "and the bytes match no container this build knows; the GRIB section 0 at byte 0 \
             states edition 3, which detection does not take, so it looks no further"
        ),
        "{err}"
    );
    session
        .attach_grid(clat.to_vec())
        .expect("the bare file attaches");
}

/// A section 0 of `edition` whose stated length is `length`: a `GRIB` or
/// `BUFR` marker with the length where that edition states it. GRIB2's is
/// 16 bytes, the others' 8.
fn decoy(marker: &[u8; 4], edition: u8, length: u64) -> Vec<u8> {
    let mut out = marker.to_vec();
    if edition == 2 && marker == b"GRIB" {
        out.extend_from_slice(&[0, 0, 0, 2]);
        out.extend_from_slice(&length.to_be_bytes());
    } else {
        out.extend_from_slice(&length.to_be_bytes()[5..]);
        out.push(edition);
    }
    out
}

/// A bare message, its format, what the repair calls it, and the marker
/// and edition of its section 0.
type DecoyCase = (
    &'static [u8],
    SourceFormat,
    &'static str,
    &'static [u8; 4],
    u8,
);

/// The three formats' bare messages, with a decoy section 0 of each, and
/// what the repair calls the message.
fn decoy_cases() -> [DecoyCase; 3] {
    [
        (GRIB1, SourceFormat::Grib1, "GRIB edition 1", b"GRIB", 1),
        (GRIB2, SourceFormat::Grib2, "GRIB edition 2", b"GRIB", 2),
        (
            &GOES16[35..35 + 17_295],
            SourceFormat::Bufr,
            "BUFR",
            b"BUFR",
            4,
        ),
    ]
}

/// `session` reads what the bare `message` reads, moved to `at`: the same
/// count and, for GRIB, the same values of the first field, and for BUFR the
/// same message list, with nothing refused. Past the repair, the findings
/// are those of a repaired file with no decoy: none, or for GRIB2 its
/// reader's own note that the bytes before the message were not read.
fn reads_as_bare(session: &Session, message: &[u8], format: &SourceFormat, at: u64) {
    let bare = Session::open(message.to_vec()).expect("the bare message opens");
    assert_eq!(session.count(), bare.count());
    let found = session.findings();
    let rest: Vec<_> = found[1..]
        .iter()
        .map(|f| (f.rule(), f.location().byte_offset, f.byte_length()))
        .collect();
    if *format == SourceFormat::Grib2 {
        assert_eq!(
            rest,
            [("fieldglass.grib2.outside-message", Some(0), Some(at))]
        );
    } else {
        assert!(rest.is_empty(), "{found:#?}");
    }
    if *format == SourceFormat::Bufr {
        assert_eq!(listed(session), listed_at(message, at));
        assert!(listed(session).iter().all(|m| !m.3), "nothing refused");
    } else {
        let options = DecodeOptions::new(Dtype::Auto);
        assert_eq!(
            format!("{:?}", session.decode(0, &options).unwrap().values),
            format!("{:?}", bare.decode(0, &options).unwrap().values),
        );
    }
}

/// The repair's words for `skipped` bytes from byte 0 before the message,
/// with `among`, the section 0s it names among them (#2336).
fn skipped_words(skipped: u64, name: &str, among: &str) -> String {
    format!(
        "the {skipped} bytes before the {name} message at byte {skipped} are not bulletin \
         framing as WMO-No. 386 gives it, and were skipped to read the message{among}"
    )
}

/// How the repair names the section 0 `decoy(marker, edition, length)`
/// builds, at `at` in a file of `size` bytes, which detection passed over
/// (#2336).
fn decoy_words(marker: &[u8; 4], edition: u8, length: u64, at: u64, size: u64) -> String {
    let marker = std::str::from_utf8(marker).expect("ASCII");
    let why = if marker == "GRIB" && edition == 1 && length & 0x80_0000 != 0 {
        " whose length is in the form for a message of 8 MiB or more, which states no end to check"
    } else if at + length > size {
        " whose stated length runs past the end of the bytes"
    } else {
        " whose stated length does not end on `7777`"
    };
    format!("a {marker} edition {edition} section 0 at byte {at}{why}")
}

/// The repro of #2265: junk, a section 0 whose length is wrong, then a
/// whole message of the same edition. Detection skips the decoy, and the
/// reader now starts where detection found the message, so the file opens
/// with the one repair, and reads as the bare message does.
#[test]
fn a_decoy_section_0_before_the_message_is_skipped_with_the_rest() {
    for (message, format, name, marker, edition) in decoy_cases() {
        // Lengths that miss: a few bytes, past the end of the file, and
        // into the real message.
        let into_message = 5 + 16 + 40;
        for length in [12, u64::from(u32::MAX >> 8), into_message] {
            let bad = decoy(marker, edition, length);
            let bytes = [&b"\0junk"[..], &bad, message].concat();
            let at = (5 + bad.len()) as u64;
            let among = format!(
                "; among them is {}",
                decoy_words(marker, edition, length, 5, bytes.len() as u64)
            );
            let session = opened(
                &bytes,
                format.clone(),
                0,
                at,
                &skipped_words(at, name, &among),
            );
            reads_as_bare(&session, message, &format, at);
        }
    }
}

/// Two decoys, of each edition, before the message: both are skipped. The
/// repair names the first three of the six section 0s (#2336).
#[test]
fn two_decoys_before_the_message_are_skipped_too() {
    for (message, format, name, _, _) in decoy_cases() {
        let decoys = [
            decoy(b"GRIB", 1, 9),
            decoy(b"GRIB", 2, 9),
            decoy(b"BUFR", 4, 9),
        ]
        .concat();
        let bytes = [&b"\0junk"[..], &decoys, &decoys, message].concat();
        let at = (5 + 2 * decoys.len()) as u64;
        let among = format!(
            "; among them are 6 section 0s, the first 3 of them: {}, {} and {}",
            decoy_words(b"GRIB", 1, 9, 5, u64::MAX),
            decoy_words(b"GRIB", 2, 9, 13, u64::MAX),
            decoy_words(b"BUFR", 4, 9, 29, u64::MAX),
        );
        let session = opened(
            &bytes,
            format.clone(),
            0,
            at,
            &skipped_words(at, name, &among),
        );
        reads_as_bare(&session, message, &format, at);
    }
}

/// A decoy behind a heading that is not framing, as in the GOES-16 file:
/// the repair counts from the heading's end, and the reader still starts at
/// the message.
#[test]
fn a_decoy_after_a_heading_is_skipped_from_the_heading_s_end() {
    let heading = b"\x01\r\r\n685\r\r\nHTXA50 KWBC 090846\r\r\n";
    for (message, format, name, marker, edition) in decoy_cases() {
        let bad = decoy(marker, edition, 12);
        let bytes = [&heading[..], b"\0\0", &bad, message].concat();
        let at = (31 + 2 + bad.len()) as u64;
        let skipped = at - 31;
        let words = format!(
            "{skipped} bytes from byte 31 to the {name} message at byte {at} are not bulletin \
             framing as WMO-No. 386 gives it, and were skipped to read the message; among them \
             is {}",
            decoy_words(marker, edition, 12, 33, u64::MAX)
        );
        let session = opened(&bytes, format.clone(), 31, skipped, &words);
        reads_as_bare(&session, message, &format, at);
    }
}

/// What the issue does not cover keeps its behavior. A decoy with no whole
/// message after it is no repair, so a cut download stays unknown and
/// waits for its bytes. A decoy between two whole messages is damage inside
/// a file that starts with a message: GRIB refuses the file at it, and BUFR
/// lists it as a refused message between the two.
#[test]
fn a_decoy_with_no_whole_message_after_it_or_inside_a_file_is_as_before() {
    for (message, format, _, marker, edition) in decoy_cases() {
        let bad = decoy(marker, edition, 12);
        let cut = [&b"\0junk"[..], &bad, &message[..message.len() - 1]].concat();
        assert_eq!(detect_from_bytes(&cut), Format::Unknown);
        assert!(Session::open(cut.clone()).is_err());
        assert!(Session::open_source(cut).is_err());

        let inside = [message, &bad, message].concat();
        for opened in [
            Session::open(inside.clone()),
            Session::open_source(inside.clone()),
        ] {
            if format == SourceFormat::Bufr {
                let session = opened.expect("BUFR lists the decoy");
                assert!(session.findings().is_empty());
                let list = listed(&session);
                assert_eq!(list.len(), 3, "{list:?}");
                assert_eq!(list[1].0, message.len() as u64);
                assert!(list[1].3, "the decoy is refused");
            } else {
                assert!(opened.is_err(), "{format:?}");
            }
        }
    }
}

/// What `validate_grib2` finds in `bytes`, checked to be what a session
/// opened over them finds once it has decoded every message: the same
/// findings in the same order, the repair first, and nothing `fatal`.
fn validates_as_opened(bytes: &[u8]) -> Vec<Finding> {
    let validated = fieldglass::validate_grib2(bytes.to_vec()).expect("in memory");
    let session = Session::open(bytes.to_vec()).expect("opens");
    let options = DecodeOptions::new(Dtype::Auto);
    for index in 0..session.count() {
        session.decode(index, &options).expect("decodes");
    }
    assert_eq!(validated, session.findings());
    assert!(
        validated
            .iter()
            .all(|f| f.severity() != fieldglass::Severity::Fatal),
        "{validated:#?}"
    );
    validated
}

/// `validate_grib2` starts where `open` starts (#2326): after a repair it
/// reads from the message detection found, so a decoy section 0 among the
/// skipped bytes is not refused, and the repair is listed first, as
/// `Session::findings` lists it. The issue's repro is the first file: junk,
/// a section 0 stating 12 bytes, and a whole message.
#[test]
fn validate_grib2_starts_where_detection_found_the_message() {
    let committed = include_bytes!("fixtures/decoy_then_grib2.grib2");
    let heading = b"\x01\r\r\n685\r\r\nHTXA50 KWBC 090846\r\r\n";
    let mut files: Vec<(Vec<u8>, u64)> = [12, u64::from(u32::MAX >> 8), 61]
        .iter()
        .map(|&length| {
            let bad = decoy(b"GRIB", 2, length);
            let at = (5 + bad.len()) as u64;
            ([&b"\0junk"[..], &bad, GRIB2].concat(), at)
        })
        .collect();
    let decoys = [decoy(b"GRIB", 1, 9), decoy(b"GRIB", 2, 9)].concat();
    files.push((
        [&b"\0junk"[..], &decoys, GRIB2].concat(),
        (5 + decoys.len()) as u64,
    ));
    files.push((
        [&heading[..], b"\0\0", &decoy(b"GRIB", 2, 12), GRIB2].concat(),
        31 + 2 + 16,
    ));
    files.push((committed.to_vec(), 21));
    // A repair with no decoy, which validated the same before.
    files.push(([&b"\0junk"[..], GRIB2].concat(), 5));
    for (bytes, at) in files {
        let found = validates_as_opened(&bytes);
        assert_eq!(found[0].rule(), RULE, "{found:#?}");
        assert!(found[1..].iter().all(|f| f.rule() != RULE), "{found:#?}");
        let outside: Vec<_> = found
            .iter()
            .filter(|f| f.rule() == "fieldglass.grib2.outside-message")
            .map(|f| (f.location().byte_offset, f.byte_length()))
            .collect();
        assert_eq!(outside, [(Some(0), Some(at))], "{found:#?}");
    }
    // The validator's own fixture for bytes outside any message: a heading
    // out of shape, which detection reads past as a repair, a message, and
    // three bytes after it. The repair is listed as `open` lists it.
    let outside =
        include_bytes!("../../fieldglass-grib2/tests/validator_fixtures/outside_message.grib2");
    let found = validates_as_opened(outside);
    let found: Vec<_> = found
        .iter()
        .map(|f| (f.rule(), f.location().byte_offset, f.byte_length()))
        .collect();
    assert_eq!(
        found,
        [
            (RULE, Some(0), Some(14)),
            ("fieldglass.grib2.outside-message", Some(0), Some(14)),
            ("fieldglass.grib2.outside-message", Some(205), Some(3)),
        ]
    );
}

/// Where detection made no repair, or found another format, `validate_grib2`
/// reads from byte 0 as before: a file starting with a message and a decoy
/// after it refuses the decoy, a bulletin's heading is a gap with no repair,
/// and a GRIB1 message after junk lists no repair, since the bytes it names
/// were read past to open GRIB1, and this reads GRIB2.
#[test]
fn validate_grib2_reads_from_byte_0_where_detection_repaired_nothing_of_grib2() {
    let inside = [GRIB2, &decoy(b"GRIB", 2, 12), GRIB2].concat();
    let found = fieldglass::validate_grib2(inside).expect("in memory");
    assert!(found.iter().all(|f| f.rule() != RULE), "{found:#?}");
    assert!(
        found
            .iter()
            .any(|f| f.severity() == fieldglass::Severity::Fatal),
        "{found:#?}"
    );

    let framed = [
        &b"\x01\r\r\n685\r\r\nHTXA50 KWBC 090846\r\r\n"[..],
        GRIB2,
        b"\r\r\n\x03",
    ]
    .concat();
    assert!(
        Session::open(framed.clone())
            .expect("opens")
            .findings()
            .iter()
            .all(|f| f.rule() != RULE)
    );
    let found = fieldglass::validate_grib2(framed).expect("in memory");
    assert!(found.iter().all(|f| f.rule() != RULE), "{found:#?}");

    let grib1 = [&b"\0junk"[..], &decoy(b"GRIB", 2, 12), GRIB1].concat();
    let opened = Session::open(grib1.clone()).expect("opens as GRIB1");
    assert_eq!(opened.findings()[0].rule(), RULE);
    let found = fieldglass::validate_grib2(grib1).expect("in memory");
    assert!(found.iter().all(|f| f.rule() != RULE), "{found:#?}");
    assert!(
        found.iter().any(|f| f.rule() == "grib2.message.length"),
        "the decoy is read from byte 0: {found:#?}"
    );
}

/// A file a session refuses because detection found no container, though
/// it holds an edition-2 `GRIB` after byte 0, is not clean to the
/// validator either (#2326): its first finding is a `fatal`
/// `gts.message.start` refusal of the bytes before that `GRIB`, with the
/// session's reason. That is a whole message past the first 16 KiB, and a
/// decoy followed by a message cut short. Bytes with no edition-2 `GRIB`
/// give no such refusal.
#[test]
fn validate_grib2_refuses_what_open_refuses_for_no_container() {
    let far = [&vec![0u8; 20_000][..], GRIB2].concat();
    let cut = [
        &b"\0junk"[..],
        &decoy(b"GRIB", 2, 12),
        &GRIB2[..GRIB2.len() - 1],
    ]
    .concat();
    // The far message is behind bytes that don't start like a bulletin and
    // hold no section 0 in the window, so the reason says no more (#2384).
    for (bytes, at, passed) in [(far, 20_000, false), (cut, 5, true)] {
        assert_eq!(detect_from_bytes(&bytes), Format::Unknown);
        let refusal = Session::open(bytes.clone()).expect_err("no container");
        assert!(
            refusal
                .to_string()
                .contains("the bytes match no container this build knows"),
            "{refusal}"
        );
        let found = fieldglass::validate_grib2(bytes).expect("in memory");
        let first = &found[0];
        assert_eq!(first.rule(), RULE, "{found:#?}");
        assert_eq!(first.severity(), fieldglass::Severity::Fatal);
        assert_eq!(first.action(), ReaderAction::Refused);
        assert_eq!(first.location().byte_offset, Some(0));
        assert_eq!(first.byte_length(), Some(at));
        let refused = "so a session refuses the file: the bytes match no container this build \
                       knows";
        if passed {
            assert!(
                first.message().contains(&format!("{refused}; ")),
                "{first:#?}"
            );
        } else {
            assert!(first.message().ends_with(refused), "{first:#?}");
        }
        assert!(found[1..].iter().all(|f| f.rule() != RULE), "{found:#?}");
    }
    for bytes in [
        b"plain text, and no message in it".to_vec(),
        [&b"\0junk"[..], GRIB1].concat(),
    ] {
        let found = fieldglass::validate_grib2(bytes).expect("in memory");
        assert!(found.iter().all(|f| f.rule() != RULE), "{found:#?}");
    }
}

/// The issue's example (#2336): a FORTRAN record marker, a message cut
/// before its `7777`, then a whole message. Detection starts at the whole
/// message, and its repair names the cut message's section 0 at byte 4.
/// `open`, `open_source` and, for GRIB2, `validate_grib2` give that one
/// repair, in the same words and at the same severity. Swept over a cut
/// GRIB1, GRIB2 and BUFR message, each small enough that the message after
/// it starts in the detection window, before a whole one of each format.
#[test]
fn a_section_0_detection_passed_over_is_named_by_open_and_validate() {
    let small: [(&[u8], &[u8; 4], u8); 3] = [
        (
            include_bytes!("../../fieldglass-grib1/tests/fixtures/j_consecutive_latlon.grib1"),
            b"GRIB",
            1,
        ),
        (GRIB2, b"GRIB", 2),
        (
            include_bytes!("../../fieldglass-bufr/tests/fixtures/edition3_structure.bufr"),
            b"BUFR",
            3,
        ),
    ];
    for (message, format, name, _, _) in decoy_cases() {
        for (whole, marker, edition) in small {
            assert_eq!(whole[7], edition);
            let cut = &whole[..whole.len() - 4];
            let record = u32::try_from(cut.len()).unwrap().to_be_bytes();
            let bytes = [&record[..], cut, message].concat();
            let at = 4 + cut.len() as u64;
            let among = format!(
                "; among them is a {} edition {edition} section 0 at byte 4 whose stated length \
                 does not end on `7777`",
                std::str::from_utf8(marker).unwrap()
            );
            let words = skipped_words(at, name, &among);
            let session = opened(&bytes, format.clone(), 0, at, &words);
            reads_as_bare(&session, message, &format, at);
            if format == SourceFormat::Grib2 {
                let validated = validates_as_opened(&bytes);
                assert_eq!(validated[0].rule(), RULE);
                assert_eq!(validated[0].action(), ReaderAction::Ignored);
                assert_eq!(validated[0].message(), words);
            }
        }
    }
}

/// A crafted file can hold thousands of section 0s in the bytes detection
/// skips. The repair names the first three and counts the rest, so its
/// message stays short (#2336).
#[test]
fn many_section_0s_passed_over_are_counted_past_the_first_three() {
    let decoys: Vec<u8> = (0..2000).flat_map(|_| decoy(b"BUFR", 4, 9)).collect();
    let bytes = [&b"\0junk"[..], &decoys, GRIB2].concat();
    let at = 5 + decoys.len() as u64;
    let among = format!(
        "; among them are 2000 section 0s, the first 3 of them: {}, {} and {}",
        decoy_words(b"BUFR", 4, 9, 5, u64::MAX),
        decoy_words(b"BUFR", 4, 9, 13, u64::MAX),
        decoy_words(b"BUFR", 4, 9, 21, u64::MAX),
    );
    let words = skipped_words(at, "GRIB edition 2", &among);
    assert!(words.len() < 600, "{words}");
    let session = opened(&bytes, SourceFormat::Grib2, 0, at, &words);
    reads_as_bare(&session, GRIB2, &SourceFormat::Grib2, at);
    assert_eq!(validates_as_opened(&bytes)[0].message(), words);
}

/// Where detection finds no container, `open` and `validate_grib2` say why
/// it stopped, in the same words (#2336), and the validator's refusal
/// quotes `open`'s. Before, both gave one reason whatever the cause: bytes
/// that are not framing with no whole message after them. These files hold
/// a whole GRIB2 message after something detection does not read past: a
/// GRIB section 0 of edition 3 at byte 0, a text bulletin, an edition-3
/// section 0 behind a heading, and, the old reason, a message past the
/// window and a decoy before a message cut short.
#[test]
fn open_and_validate_name_why_detection_found_no_container() {
    let heading = b"\x01\r\r\n685\r\r\nTTAA00 KWBC 090846\r\r\n";
    let not_framing = "the bytes are not bulletin framing as WMO-No. 386 gives it, and no GRIB or \
                       BUFR section 0 in the first 16 KiB was found to start a message \
                       that ends on `7777` where its length says";
    let cases: [(Vec<u8>, u64, String); 6] = [
        // A whole message whose section 0 starts ten bytes before the
        // detection window ends, so its length lies past the window.
        (
            [&vec![0u8; 16_382][..], GRIB2].concat(),
            16_382,
            format!(
                "{not_framing}; the search passed over a GRIB edition 2 section 0 at byte 16382 \
                 whose length lies past the first 16 KiB detection reads"
            ),
        ),
        (
            [&b"GRIB\0\0\0\x03"[..], GRIB2].concat(),
            8,
            "the GRIB section 0 at byte 0 states edition 3, which detection does not take, so \
             it looks no further"
                .to_string(),
        ),
        (
            [&heading[..], b"TTAA 12345=\r\r\n\x03", GRIB2].concat(),
            31 + 15,
            "the bulletin text at byte 31 is alphanumeric, not a GRIB or BUFR message, so \
             detection looks no further"
                .to_string(),
        ),
        (
            [&heading[..], b"GRIB\0\0\0\x03", GRIB2].concat(),
            31 + 8,
            "the GRIB section 0 at byte 31, right behind bulletin framing, states edition 3, \
             which detection does not take, so it looks no further"
                .to_string(),
        ),
        // A message past the window, behind bytes that don't start like a
        // bulletin: nothing to say but that no container matches (#2384).
        (
            [&vec![0u8; 20_000][..], GRIB2].concat(),
            20_000,
            String::new(),
        ),
        (
            [
                &b"\0junk"[..],
                &decoy(b"GRIB", 2, 12),
                &GRIB2[..GRIB2.len() - 1],
            ]
            .concat(),
            5,
            format!(
                "{not_framing}; the search passed over 2 section 0s: {} and {}",
                decoy_words(b"GRIB", 2, 12, 5, u64::MAX),
                decoy_words(
                    b"GRIB",
                    2,
                    GRIB2.len() as u64,
                    21,
                    5 + 16 + GRIB2.len() as u64 - 1
                ),
            ),
        ),
    ];
    for (bytes, at, why) in cases {
        assert_eq!(detect_from_bytes(&bytes), Format::Unknown, "{why}");
        let mut refused = "the bytes match no container this build knows".to_string();
        if !why.is_empty() {
            refused = format!("{refused}; {why}");
        }
        for opened in [
            Session::open(bytes.clone()),
            Session::open_source(bytes.clone()),
        ] {
            let error = opened.expect_err("no container");
            assert_eq!(error.code(), "unsupported_format");
            assert_eq!(
                error.to_string(),
                format!("not a container this build can open: {refused}")
            );
        }
        let found = fieldglass::validate_grib2(bytes).expect("in memory");
        let first = &found[0];
        assert_eq!(first.rule(), RULE, "{found:#?}");
        assert_eq!(first.severity(), fieldglass::Severity::Fatal);
        assert_eq!(first.location().byte_offset, Some(0));
        assert_eq!(first.byte_length(), Some(at), "{found:#?}");
        assert_eq!(
            first.message(),
            format!(
                "the {at} bytes before the GRIB edition 2 section 0 at byte {at} open no \
                 message, so a session refuses the file: {refused}"
            )
        );
    }
}

/// One stray byte before a message, and one before a section 0 that opens no
/// message: the noun and verb are singular (#2366).
#[test]
fn one_stray_byte_is_named_in_the_singular() {
    let bytes = [&b"x"[..], GRIB2].concat();
    opened(
        &bytes,
        SourceFormat::Grib2,
        0,
        1,
        "the 1 byte before the GRIB edition 2 message at byte 1 is not bulletin framing as \
         WMO-No. 386 gives it, and was skipped to read the message",
    );
    let cut = [&b"x"[..], &GRIB2[..GRIB2.len() - 1]].concat();
    let found = fieldglass::validate_grib2(cut).expect("in memory");
    assert!(
        found[0].message().starts_with(
            "the 1 byte before the GRIB edition 2 section 0 at byte 1 opens no message, so a \
             session refuses the file: "
        ),
        "{}",
        found[0].message()
    );
}

/// A refusal explains bulletin framing only for bytes that start like a
/// bulletin or hold a section 0 the search passed over, and names a classic
/// NetCDF version no reader has (#2384).
#[test]
fn a_refusal_says_only_what_the_bytes_show() {
    const REFUSED: &str = "the bytes match no container this build knows";
    let cases: [(&[u8], &str); 5] = [
        (b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR", ""),
        (b"PK\x07\x08\0\0\0\0", ""),
        (b"abc", ""),
        (
            b"CDF\x03\0\0\0\0",
            "; the `CDF` marker at byte 0 states version 3, which detection does not take: \
             classic NetCDF versions are 1, 2 and 5",
        ),
        (
            b"\x01\r\r\n685\r\r\nTTAA00 KWBC 090846\r\r\n\0\0\0",
            "; the bytes from byte 31 on are not bulletin framing as WMO-No. 386 gives it, and \
             no GRIB or BUFR section 0 in the first 16 KiB was found to start a message that \
             ends on `7777` where its length says",
        ),
    ];
    for (bytes, why) in cases {
        for opened in [
            Session::open(bytes.to_vec()),
            Session::open_source(bytes.to_vec()),
        ] {
            let error = opened.expect_err("no container");
            assert_eq!(error.code(), "unsupported_format");
            assert_eq!(
                error.to_string(),
                format!("not a container this build can open: {REFUSED}{why}")
            );
        }
    }
}

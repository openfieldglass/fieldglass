//! A GRIB or BUFR message found after bytes that are not bulletin framing
//! opens as a repair, and `Session::findings` names it (#2245): binary
//! octets between a heading and the message, a heading that is out of shape,
//! and FORTRAN record markers. The message must state a length that ends on
//! `7777`, so a text bulletin, or a marker with a wrong length, stays
//! unknown. Driven through `Session::open` and `Session::open_source` over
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
    session
        .attach_grid(clat.to_vec())
        .expect("the bare file attaches");
}

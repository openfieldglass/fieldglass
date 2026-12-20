//! A GRIB or BUFR file that starts with WMO bulletin framing, as a GTS
//! center or DWD's open data stores one, opens as it is (#1998), through
//! `Session::open` and `Session::open_source`. The framing is read by its
//! layout (WMO-No. 386, Part II, 2.3 and Attachment II-15), so a file of
//! another format that holds the letters `BUFR`, or a whole framed message,
//! stays that format. The fixtures are embedded, so this runs under wasm32
//! too.
#![cfg(all(
    feature = "bufr",
    feature = "grib1",
    feature = "grib2",
    feature = "netcdf"
))]

use fieldglass::{DecodeOptions, Dtype, Format, Session, SourceFormat, detect_from_bytes};

/// DWD's SYNOP bulletin file as committed: four `NIL` bulletins and seven
/// BUFR ones, each behind an FTP length field, a starting line and an
/// abbreviated heading. The first `BUFR` is at byte 233.
const DWD_SYNOP: &[u8] = include_bytes!("../../fieldglass-bufr/tests/fixtures/dwd_synop.bufr");
const GRIB1: &[u8] = include_bytes!("../../fieldglass-grib1/tests/fixtures/ecmwf_lfpw_msg0.grib1");
const GRIB2: &[u8] =
    include_bytes!("../../fieldglass-grib2/tests/fixtures/complex_regular_latlon.grib2");
const NETCDF_CLASSIC: &[u8] =
    include_bytes!("../../fieldglass-netcdf/tests/fixtures/record_single_short_cdf1.nc");
const NETCDF4: &[u8] = include_bytes!("../../fieldglass-netcdf/tests/fixtures/netcdf4_dimscale.nc");

/// `message` in one GTS bulletin with an FTP envelope (format `00`), after a
/// `NIL` bulletin, as DWD's files hold them.
fn framed(heading: &str, message: &[u8]) -> Vec<u8> {
    let mut out = b"0000003800\x01\r\r\n035\r\r\nISGD81 AMDN 110000\r\r\nNIL\r\r\n\x03".to_vec();
    let mut body = b"\x01\r\r\n036\r\r\n".to_vec();
    body.extend_from_slice(heading.as_bytes());
    body.extend_from_slice(b"\r\r\n");
    body.extend_from_slice(message);
    body.extend_from_slice(b"\r\r\n\x03");
    out.extend(format!("{:08}00", body.len()).into_bytes());
    out.extend(body);
    out
}

#[test]
fn dwd_s_synop_file_opens_as_committed() {
    assert_eq!(detect_from_bytes(DWD_SYNOP), Format::Bufr);
    let first = DWD_SYNOP.windows(4).position(|w| w == b"BUFR").unwrap();
    assert_eq!(first, 233);
    let from_first = Session::open(DWD_SYNOP[first..].to_vec()).unwrap();
    let expected = from_first.report_messages().unwrap();
    for session in [
        Session::open(DWD_SYNOP.to_vec()).unwrap(),
        Session::open_source(DWD_SYNOP.to_vec()).unwrap(),
    ] {
        assert_eq!(session.format(), SourceFormat::Bufr);
        let listed = session.report_messages().unwrap();
        assert_eq!(listed.len(), 7);
        assert_eq!(listed.len(), expected.len());
        for (whole, cut) in listed.iter().zip(&expected) {
            assert_eq!(whole.offset_bytes, cut.offset_bytes + first as u64);
            assert_eq!(whole.length_bytes, cut.length_bytes);
            assert_eq!(whole.subset_count, cut.subset_count);
        }
        assert_eq!(
            format!("{:?}", session.report(0, 0).unwrap()),
            format!("{:?}", from_first.report(0, 0).unwrap())
        );
    }
}

/// GRIB travels the GTS in the same bulletins, and both GRIB readers scan
/// for their marker, so a framed GRIB file decodes as the bare one does.
#[test]
fn a_framed_grib_file_decodes_as_the_bare_one() {
    for (bare, format, heading) in [
        (GRIB1, Format::Grib1, "HTXA50 KWBC 110000"),
        (GRIB2, Format::Grib2, "YTXA50 KWBC 110000 RRA"),
    ] {
        let bytes = framed(heading, bare);
        assert_eq!(detect_from_bytes(&bytes), format);
        let options = DecodeOptions::new(Dtype::Auto);
        let expected = Session::open(bare.to_vec()).unwrap();
        let want = format!("{:?}", expected.decode(0, &options).unwrap().values);
        for session in [
            Session::open(bytes.clone()).unwrap(),
            Session::open_source(bytes.clone()).unwrap(),
        ] {
            assert_eq!(session.count(), expected.count(), "{format:?}");
            let got = format!("{:?}", session.decode(0, &options).unwrap().values);
            assert_eq!(got, want, "{format:?}");
        }
    }
}

/// A file of another format holding the letters `BUFR`, or a whole framed
/// BUFR message, past its own signature is still that format.
#[test]
fn a_planted_bufr_does_not_change_another_format() {
    let bufr = &DWD_SYNOP[233..241];
    let plant = |file: &[u8], at: usize, what: &[u8]| {
        let mut bytes = file.to_vec();
        bytes.splice(at..at, what.iter().copied());
        bytes
    };
    let framed_bufr = framed("ISMD01 EDZW 110000", bufr);
    for (name, file, format) in [
        ("grib2", GRIB2, Format::Grib2),
        ("netcdf classic", NETCDF_CLASSIC, Format::NetCdf),
        ("netcdf-4", NETCDF4, Format::NetCdf),
    ] {
        assert_eq!(detect_from_bytes(file), format, "{name}");
        for at in [8, 16, 64] {
            for what in [bufr, &framed_bufr[..]] {
                let bytes = plant(file, at, what);
                assert_eq!(detect_from_bytes(&bytes), format, "{name} at {at}");
            }
        }
    }
}

/// Products stored from NOAAPORT carry one space after the three-digit
/// sequence number (#2221). A GRIB2 and a BUFR file open as they do without
/// it; two spaces, or a text bulletin that holds a message later, don't.
#[test]
fn noaaport_framing_opens_grib_and_bufr() {
    let noaaport = |heading: &str, message: &[u8]| {
        let mut out = format!("\x01\r\r\n123 \r\r\n{heading}\r\r\n").into_bytes();
        out.extend_from_slice(message);
        out.extend_from_slice(b"\r\r\n\x03");
        out
    };
    let options = DecodeOptions::new(Dtype::Auto);
    let bare = Session::open(GRIB2.to_vec()).unwrap();
    let want = format!("{:?}", bare.decode(0, &options).unwrap().values);
    let grib = noaaport("YTXA50 KWBC 110000", GRIB2);
    assert_eq!(detect_from_bytes(&grib), Format::Grib2);
    for session in [
        Session::open(grib.clone()).unwrap(),
        Session::open_source(grib.clone()).unwrap(),
    ] {
        assert_eq!(session.format(), SourceFormat::Grib2);
        assert_eq!(session.count(), bare.count());
        let got = format!("{:?}", session.decode(0, &options).unwrap().values);
        assert_eq!(got, want);
    }

    let first = DWD_SYNOP.windows(4).position(|w| w == b"BUFR").unwrap();
    let length = u32::from_be_bytes([
        0,
        DWD_SYNOP[first + 4],
        DWD_SYNOP[first + 5],
        DWD_SYNOP[first + 6],
    ]) as usize;
    let bufr_message = &DWD_SYNOP[first..first + length];
    let bufr = noaaport("ISMD01 EDZW 110000", bufr_message);
    assert_eq!(detect_from_bytes(&bufr), Format::Bufr);
    let bare = Session::open(bufr_message.to_vec()).unwrap();
    for session in [
        Session::open(bufr.clone()).unwrap(),
        Session::open_source(bufr.clone()).unwrap(),
    ] {
        assert_eq!(session.format(), SourceFormat::Bufr);
        assert_eq!(
            session.report_messages().unwrap().len(),
            bare.report_messages().unwrap().len()
        );
    }

    // Two spaces, and a space after a five-digit number, are not framing.
    // The whole GRIB2 message after them is still found, as a repair that
    // names the bytes skipped (#2245), where the one space has none.
    let repairs = |session: &Session| -> usize {
        session
            .findings()
            .iter()
            .filter(|f| f.rule() == "gts.message.start")
            .count()
    };
    assert_eq!(repairs(&Session::open(grib.clone()).unwrap()), 0);
    for number in ["123  ", "00123 "] {
        let mut bytes = grib.clone();
        let at = bytes.windows(5).position(|w| w == b"123 \r").unwrap();
        bytes.splice(at..at + 4, number.bytes());
        let session = Session::open(bytes).unwrap();
        assert_eq!(repairs(&session), 1, "{number:?}");
        let repair = &session.findings()[0];
        assert_eq!(repair.rule(), "gts.message.start", "{number:?}");
        assert_eq!(repair.location().byte_offset, Some(0), "{number:?}");
    }
    // A text bulletin with this framing and a GRIB message in its text.
    let text = noaaport(
        "SMDL01 EDZW 110000",
        &[b"AAXX 11001 ".as_slice(), GRIB2].concat(),
    );
    assert_eq!(detect_from_bytes(&text), Format::Unknown);
    assert!(Session::open(text).is_err());
}

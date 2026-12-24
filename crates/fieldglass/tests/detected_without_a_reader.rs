//! A container core detects and no reader here opens: BUFR in a build
//! without the `bufr` feature (#1974, #1997), TIFF in one without `geotiff`
//! (#1980), and a ZIP archive in one without `zarr` (#2066). Every way into
//! a `Session` refuses them as `unsupported_format` and names what the bytes
//! are, rather than calling them unknown. With `geotiff`, a TIFF is opened,
//! and eight bytes of one are a damaged file; with `bufr`, eight bytes of a
//! BUFR message are a message listed with why it can't be read.

use fieldglass::{Error, Format, Session, detect_from_bytes};

/// The first eight bytes of a little-endian classic TIFF.
const TIFF: &[u8] = b"II*\0\x08\0\0\0";
/// Section 0 of a 231-byte BUFR edition 4 message.
const BUFR: &[u8] = b"BUFR\0\0\xe7\x04";
/// An empty ZIP archive: its end of central directory record alone.
const ZIP: &[u8] = b"PK\x05\x06\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0";

/// The refusal's detail, which must be an `UnsupportedFormat`.
fn refusal(result: Result<Session, Error>) -> String {
    match result {
        Err(Error::UnsupportedFormat { detail }) => detail,
        Err(other) => panic!("expected unsupported_format, got {other:?}"),
        Ok(_) => panic!("expected unsupported_format, got a session"),
    }
}

#[test]
fn the_umbrella_detects_tiff_and_bufr() {
    assert_eq!(detect_from_bytes(TIFF), Format::GeoTiff);
    assert_eq!(detect_from_bytes(BUFR), Format::Bufr);
    assert_eq!(detect_from_bytes(ZIP), Format::Zip);
}

/// What a build refuses: BUFR without `bufr`, TIFF without `geotiff`, ZIP
/// without `zarr`.
fn refused() -> Vec<&'static [u8]> {
    let mut refused = Vec::new();
    if cfg!(not(feature = "bufr")) {
        refused.push(BUFR);
    }
    if cfg!(not(feature = "geotiff")) {
        refused.push(TIFF);
    }
    if cfg!(not(feature = "zarr")) {
        refused.push(ZIP);
    }
    refused
}

#[test]
fn opening_bytes_with_no_reader_names_the_format() {
    #[cfg(not(feature = "bufr"))]
    {
        let detail = refusal(Session::open(BUFR.to_vec()));
        assert!(detail.contains("BUFR"), "{detail}");
    }
    #[cfg(not(feature = "geotiff"))]
    {
        let detail = refusal(Session::open(TIFF.to_vec()));
        assert!(detail.contains("TIFF"), "{detail}");
    }
    #[cfg(not(feature = "zarr"))]
    {
        let detail = refusal(Session::open(ZIP.to_vec()));
        assert!(detail.contains("ZIP archive"), "{detail}");
    }
}

/// With a reader, BUFR is read, and a section 0 alone is a message listed
/// as damaged, from either way in.
#[cfg(feature = "bufr")]
#[test]
fn a_bufr_section_0_alone_is_a_message_listed_as_damaged() {
    for session in [
        Session::open(BUFR.to_vec()),
        Session::open_source(BUFR.to_vec()),
    ] {
        let listed = session.unwrap().report_messages().unwrap();
        assert_eq!(listed.len(), 1);
        let refusal = listed[0].refusal.as_ref().expect("a refusal");
        assert_eq!(refusal.error.code(), "decode", "{}", refusal.error);
    }
}

/// With a reader, a TIFF is read, and a header with no IFD is damage the
/// reader names, not a format this build does not know.
#[cfg(feature = "geotiff")]
#[test]
fn a_tiff_header_alone_is_damage_the_reader_names() {
    for result in [
        Session::open(TIFF.to_vec()),
        Session::open_source(TIFF.to_vec()),
    ] {
        match result {
            Err(err) => {
                assert_eq!(err.code(), "decode", "{err}");
                assert!(err.message().contains("TIFF"), "{err}");
            }
            Ok(_) => panic!("a header alone is not a file"),
        }
    }
}

#[cfg(any(
    feature = "grib1",
    feature = "grib2",
    feature = "netcdf",
    feature = "geotiff",
    feature = "bufr",
    feature = "zarr"
))]
#[test]
fn opening_from_a_source_refuses_them_in_the_same_words() {
    for bytes in refused() {
        assert_eq!(
            refusal(Session::open_source(bytes.to_vec())),
            refusal(Session::open(bytes.to_vec())),
        );
    }
}

#[cfg(any(feature = "grib1", feature = "grib2"))]
#[test]
fn a_message_at_an_offset_names_what_is_there_instead() {
    let mut file = vec![0u8; 16];
    file.extend_from_slice(BUFR);
    let detail = refusal(Session::open_message_at(file, 16));
    assert!(detail.contains("BUFR"), "{detail}");
    let detail = refusal(Session::open_message_at(TIFF.to_vec(), 0));
    assert!(detail.contains("TIFF"), "{detail}");
}

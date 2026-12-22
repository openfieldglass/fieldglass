//! A reader's failure reaches the API as a structured error: its code, where
//! in the file it happened, and the reader's error as its source, said once
//! (#1072). A read a store's source was not given everything for names the
//! keys as data, and succeeds once they are given (#1171).
//!
//! Driven through `Session` over committed fixtures, damaged in a way the
//! readers have to notice.

#![cfg(all(feature = "grib2", feature = "zarr"))]

use std::error::Error as _;
use std::path::Path;

use fieldglass::Selection;
use fieldglass::{DecodeOptions, Error, FieldglassError, PrefetchedObjects, Session};

const GRIB2: &str = "../fieldglass-grib2/tests/fixtures/regular_latlon_surface.grib2";
const STORE: &str = "../fieldglass-zarr/tests/fixtures/stores/cf_v3";

/// Each section of the GRIB2 message at `start`, as `(number, offset)`.
fn sections(bytes: &[u8], start: usize) -> Vec<(u8, usize)> {
    let total = u64::from_be_bytes(bytes[start + 8..start + 16].try_into().unwrap()) as usize;
    let end = start + total - 4;
    let mut at = start + 16;
    let mut out = Vec::new();
    while at < end {
        let len = u32::from_be_bytes(bytes[at..at + 4].try_into().unwrap()) as usize;
        out.push((bytes[at + 4], at));
        at += len;
    }
    out
}

/// Two copies of the fixture's message, the second with its §5 bits per value
/// raised so its §7 is too short for the field it states.
fn second_message_too_short() -> (Vec<u8>, usize) {
    let one = std::fs::read(GRIB2).expect("the fixture");
    let mut two = one.clone();
    two.extend_from_slice(&one);
    let second = one.len();
    let found = sections(&two, second);
    let &(_, drs) = found.iter().find(|(n, _)| *n == 5).expect("a §5");
    let template = u16::from_be_bytes([two[drs + 9], two[drs + 10]]);
    assert_eq!(template, 0, "the fixture is simple packing (5.0)");
    // Octet 20 of §5 template 5.0 is the number of bits per value.
    two[drs + 19] = 32;
    let &(_, ds) = found.iter().find(|(n, _)| *n == 7).expect("a §7");
    (two, ds)
}

/// The data section of message 1 is too short: `decode`, at message 1,
/// section 7, template 5.0 and §7's byte offset, with the reader's own error
/// behind it and not repeated in the error's text.
#[test]
fn a_damaged_data_section_says_where_and_keeps_the_reader_error() {
    let (bytes, ds) = second_message_too_short();
    let session = Session::open(bytes).expect("both messages are found");
    session
        .decode(0, &DecodeOptions::default())
        .expect("the first message is whole");
    let err = session
        .decode(1, &DecodeOptions::default())
        .expect_err("the second message's data is short");

    assert_eq!(err.code(), "decode", "{err:?}");
    let location = err.location().expect("a decode error says where");
    assert_eq!(location.message_index, Some(1));
    assert_eq!(location.section, Some(7));
    assert_eq!(location.template.as_deref(), Some("5.0"));
    assert_eq!(location.byte_offset, Some(ds as u64));
    assert_eq!(location.variable, None);

    let source = err.source().expect("the reader's error is the source");
    let reader = source
        .downcast_ref::<FieldglassError>()
        .expect("the typed reader error, not its text");
    assert!(
        matches!(reader, FieldglassError::Parse(_)),
        "the place is lifted out, so the source is the failure itself: {reader:?}"
    );
    assert!(source.source().is_none(), "{source}");

    let own = err.to_string();
    let reason = source.to_string();
    assert_eq!(
        own,
        format!("could not decode message 1, section 7, template 5.0, byte {ds}")
    );
    assert!(!own.contains(&reason), "Display repeats its source: {own}");
    assert_eq!(err.message(), format!("{reason} (at {location})"));

    // The wire form carries the place as data, `null` where unknown.
    let json = serde_json::to_value(&err).expect("serialize");
    assert_eq!(json["code"], "decode");
    assert_eq!(json["location"]["messageIndex"], 1);
    assert_eq!(json["location"]["section"], 7);
    assert_eq!(json["location"]["template"], "5.0");
    assert_eq!(json["location"]["byteOffset"], ds as u64);
    assert!(json["location"]["variable"].is_null());
    assert_eq!(json["detail"], reason);
}

/// A message whose §5 cannot be read is refused at open, naming the message
/// and the section the scan was in, at the byte where that section starts
/// (#2004: the place a `grib2.section.length` finding covers).
#[test]
fn a_damaged_section_at_open_names_the_message_and_section() {
    let one = std::fs::read(GRIB2).expect("the fixture");
    let mut two = one.clone();
    two.extend_from_slice(&one);
    let found = sections(&two, one.len());
    let &(_, drs) = found.iter().find(|(n, _)| *n == 5).expect("a §5");
    // A §5 length below its own header.
    two[drs..drs + 4].copy_from_slice(&3u32.to_be_bytes());
    let err = Session::open(two).expect_err("the second message's §5 is broken");
    assert_eq!(err.code(), "decode", "{err:?}");
    let location = err.location().expect("says where");
    assert_eq!(location.message_index, Some(1));
    assert_eq!(location.section, Some(5), "{location:?}");
    assert_eq!(location.byte_offset, Some(drs as u64), "{location:?}");
    assert_eq!(err.rule(), Some("grib2.section.length"));
}

/// A valid message in a template Fieldglass does not decode to a grid is
/// `unsupported`, not `decode` (#1061): bi-Fourier coefficients (5.53) have
/// no inverse transform here. The reason, the place and the reader's error
/// are the ones `decode` carried.
#[test]
fn a_template_fieldglass_does_not_read_is_unsupported() {
    let bytes = std::fs::read("../fieldglass-grib2/tests/fixtures/bifourier_ellipse_ieee32.grib2")
        .expect("the fixture");
    let session = Session::open(bytes).expect("opens");
    let err = session
        .decode(0, &DecodeOptions::default())
        .expect_err("bi-Fourier has no grid to decode onto");

    assert_eq!(err.code(), "unsupported", "{err:?}");
    assert!(matches!(err, Error::Unsupported { .. }), "{err:?}");
    let location = err.location().expect("a reader's refusal says where");
    assert_eq!(location.message_index, Some(0));
    let source = err.source().expect("the reader's error is the source");
    assert!(
        matches!(
            source.downcast_ref::<FieldglassError>(),
            Some(FieldglassError::UnsupportedSection(_))
        ),
        "{source:?}"
    );
    assert!(err.message().contains("bi-Fourier"), "{}", err.message());

    let json = serde_json::to_value(&err).expect("serialize");
    assert_eq!(json["code"], "unsupported");
    assert_eq!(json["location"]["messageIndex"], 0);
    assert_eq!(json["detail"], source.to_string());
}

/// The fixture at `path` with the payload of its first §7 overwritten by
/// `fill`, from the payload's first byte.
fn with_data_overwritten(path: &str, fill: &[u8]) -> Vec<u8> {
    let mut bytes = std::fs::read(path).expect("the fixture");
    let found = sections(&bytes, 0);
    let &(_, ds) = found.iter().find(|(n, _)| *n == 7).expect("a §7");
    let len = u32::from_be_bytes(bytes[ds..ds + 4].try_into().unwrap()) as usize;
    let payload = &mut bytes[ds + 5..ds + len];
    for (b, f) in payload.iter_mut().zip(fill.iter().cycle()) {
        *b = *f;
    }
    bytes
}

/// A damaged compressed data section is `decode`, not `unsupported`: no
/// build reads it, so the code must not say "not read yet" (#1061). A CCSDS
/// stream of zeros, and a JPEG 2000 §7 that is not a codestream, were both
/// `UnsupportedSection` before the audit.
#[test]
fn a_damaged_compressed_data_section_is_decode() {
    for (path, fill) in [
        (
            "../fieldglass-grib2/tests/fixtures/ccsds_regular_latlon.grib2",
            &[0u8][..],
        ),
        (
            "../fieldglass-grib2/tests/fixtures/jpeg2000_regular_latlon.grib2",
            &[0u8][..],
        ),
    ] {
        let session = Session::open(with_data_overwritten(path, fill)).expect("opens");
        let err = session
            .decode(0, &DecodeOptions::default())
            .expect_err("the data section is damaged");
        assert_eq!(err.code(), "decode", "{path}: {err:?}");
        let source = err.source().expect("the reader's error is the source");
        assert!(
            matches!(
                source.downcast_ref::<FieldglassError>(),
                Some(FieldglassError::Parse(_))
            ),
            "{path}: {source:?}"
        );
        assert_eq!(
            err.location().and_then(|l| l.section),
            Some(7),
            "{path}: {err:?}"
        );
    }
}

/// Every object of a store directory, keyed as a store names it.
fn objects(root: &Path) -> Vec<(String, Vec<u8>)> {
    fn walk(root: &Path, dir: &Path, out: &mut Vec<(String, Vec<u8>)>) {
        let mut entries: Vec<_> = std::fs::read_dir(dir)
            .expect("read dir")
            .map(|e| e.expect("entry").path())
            .collect();
        entries.sort();
        for path in entries {
            if path.is_dir() {
                walk(root, &path, out);
            } else {
                let key = path
                    .strip_prefix(root)
                    .expect("under the root")
                    .components()
                    .map(|c| c.as_os_str().to_string_lossy().into_owned())
                    .collect::<Vec<_>>()
                    .join("/");
                out.push((key, std::fs::read(&path).expect("read")));
            }
        }
    }
    let mut out = Vec::new();
    walk(root, root, &mut out);
    out
}

/// A slice over a store whose source was given the metadata and none of the
/// chunks is `not_fetched`, with the chunk keys as data and the variable it
/// was reading. Given exactly those keys, the same read succeeds.
#[test]
fn a_read_short_of_chunks_names_them_and_succeeds_once_given() {
    let all = objects(Path::new(STORE));
    let is_metadata = |key: &str| key.ends_with("zarr.json");
    let mut held = PrefetchedObjects::new();
    for (key, bytes) in &all {
        if is_metadata(key) {
            held.insert(key.clone(), bytes.clone());
        }
    }
    let session = Session::open_store(held).expect("the metadata is all an open needs");
    let vars = session.variables();
    let var = vars
        .iter()
        .find(|v| v.dims.len() >= 2)
        .expect("a 2-D variable");
    let (y, x) = (var.dims.len() - 2, var.dims.len() - 1);
    let fixed = Selection::from_indices(&var.dims, &[y as u32, x as u32], &vec![0; var.dims.len()])
        .expect("one index per axis");
    let decode = |s: &Session| {
        s.decode_slice(
            var.index,
            y as u32,
            x as u32,
            &fixed,
            &DecodeOptions::default(),
        )
    };

    let err = decode(&session).expect_err("no chunk was given");
    let Error::NotFetched { keys, location, .. } = &err else {
        panic!("expected not_fetched, got {err:?}");
    };
    assert!(!keys.is_empty());
    assert_eq!(location.variable.as_deref(), Some(var.name.as_str()));
    assert_eq!(err.code(), "not_fetched");
    assert!(err.help().is_some());
    let json = serde_json::to_value(&err).expect("serialize");
    assert_eq!(json["keys"], serde_json::json!(keys));

    // Fetch exactly what was named, and read again. The values' chunks are
    // named first and the coordinates' chunks, which place them, on the next
    // round, so a host loops until nothing is owed; each round names keys not
    // given before, so it ends.
    let mut given: Vec<String> = keys.clone();
    let mut rounds = 1;
    loop {
        let mut held = PrefetchedObjects::new();
        for (key, bytes) in &all {
            if is_metadata(key) || given.contains(key) {
                held.insert(key.clone(), bytes.clone());
            }
        }
        for key in &given {
            if !all.iter().any(|(k, _)| k == key) {
                held.insert_absent(key.clone());
            }
        }
        let session = Session::open_store(held).expect("opens");
        match decode(&session) {
            Ok(_) => break,
            Err(Error::NotFetched { keys, .. }) => {
                assert!(
                    keys.iter().all(|k| !given.contains(k)),
                    "a key already given is named again: {keys:?}"
                );
                given.extend(keys);
                rounds += 1;
                assert!(rounds <= 3, "the read does not converge: {given:?}");
            }
            Err(other) => panic!("only keys are owed, got {other:?}"),
        }
    }
    assert!(
        given.iter().all(|k| all.iter().any(|(key, _)| key == k)),
        "every key named is one the store holds: {given:?}"
    );
}

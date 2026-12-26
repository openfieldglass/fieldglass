//! A section the format does not allow is `decode`, and only a valid one this
//! build does not read is `unsupported` (#1061).
//!
//! Each case patches one value of a committed fixture in memory, to a value
//! its specification leaves undefined, and reads it through `Session`: a
//! reserved code-table value, an indicator with nothing to point at, a
//! compressor or method no codec defines, a datatype class the format does
//! not have. Where the same field also has a range for local use, or an entry
//! the reader does not decode, that value is read too and stays
//! `unsupported`.
//!
//! Paths are relative for the `wasm32-wasip1` run's sandbox, which preopens the
//! package directory and its parent.

#![cfg(all(
    feature = "grib1",
    feature = "grib2",
    feature = "netcdf",
    feature = "zarr"
))]

use std::error::Error as _;

use fieldglass::Selection;
use fieldglass::{DecodeOptions, Error, FieldglassError, LeftOutCause, MemoryObjects, Session};

const GRIB2: &str = "../fieldglass-grib2/tests/fixtures";

/// The byte offset of each section of the first GRIB2 message, by number.
fn grib2_section(bytes: &[u8], number: u8) -> usize {
    let mut at = 16;
    while bytes[at..at + 4] != *b"7777" {
        let len = u32::from_be_bytes(bytes[at..at + 4].try_into().unwrap()) as usize;
        if bytes[at + 4] == number {
            return at;
        }
        at += len;
    }
    panic!("no section {number}");
}

/// The error a decode of message 0 of `bytes` gives.
fn decode_error(bytes: Vec<u8>) -> Error {
    Session::open(bytes)
        .expect("opens")
        .decode(0, &DecodeOptions::default())
        .expect_err("the patched section is refused")
}

/// `err` has `code`, and the reader's error behind it is the kind that code
/// stands for.
fn assert_code(err: &Error, code: &str, what: &str) {
    assert_eq!(err.code(), code, "{what}: {err:?}");
    let source = err
        .source()
        .and_then(|s| s.downcast_ref::<FieldglassError>());
    let kind_matches = match code {
        "decode" => matches!(source, Some(FieldglassError::Parse(_))),
        "unsupported" => matches!(source, Some(FieldglassError::UnsupportedSection(_))),
        _ => false,
    };
    assert!(kind_matches, "{what}: {source:?}");
    let json = serde_json::to_value(err).expect("serialize");
    assert_eq!(json["code"], code, "{what}");
}

/// Template 5.3's order of spatial differencing, octet 48 of §5 (Code Table
/// 5.6): reserved and missing are damage, local use is not read here.
#[test]
fn a_reserved_spatial_differencing_order_is_decode() {
    let fixture = std::fs::read(format!("{GRIB2}/complex_spd2_regular_latlon.grib2")).unwrap();
    let at = grib2_section(&fixture, 5) + 47;
    assert_eq!(fixture[at], 2, "the fixture is second order");
    for (order, code) in [
        (0, "decode"),
        (3, "decode"),
        (255, "decode"),
        (192, "unsupported"),
    ] {
        let mut bytes = fixture.clone();
        bytes[at] = order;
        assert_code(&decode_error(bytes), code, &format!("order {order}"));
    }
}

/// Template 5.2's missing-value management, octet 23 of §5 (Code Table 5.5).
#[test]
fn a_reserved_missing_value_management_is_decode() {
    let fixture = std::fs::read(format!("{GRIB2}/complex_regular_latlon.grib2")).unwrap();
    let at = grib2_section(&fixture, 5) + 22;
    assert_eq!(fixture[at], 0, "the fixture has no missing values");
    for (mvm, code) in [(3, "decode"), (255, "decode"), (200, "unsupported")] {
        let mut bytes = fixture.clone();
        bytes[at] = mvm;
        assert_code(&decode_error(bytes), code, &format!("management {mvm}"));
    }
}

/// Template 5.4's precision, octet 12 of §5 (Code Table 5.7): 128-bit is
/// valid and not read here, everything else undefined is damage.
#[test]
fn a_reserved_ieee_precision_is_decode() {
    let fixture = std::fs::read(format!("{GRIB2}/ieee32_regular_latlon.grib2")).unwrap();
    let at = grib2_section(&fixture, 5) + 11;
    assert_eq!(fixture[at], 1, "the fixture is 32-bit");
    for (precision, code) in [(0, "decode"), (200, "decode"), (3, "unsupported")] {
        let mut bytes = fixture.clone();
        bytes[at] = precision;
        assert_code(
            &decode_error(bytes),
            code,
            &format!("precision {precision}"),
        );
    }
}

/// A bit-map indicator of 254 in the first field of a message: Code Table
/// 6.0 points it at a bitmap defined earlier in the message, and there is
/// none, so the message is damaged.
#[test]
fn a_bitmap_indicator_with_nothing_before_it_is_decode() {
    let mut bytes = std::fs::read(format!("{GRIB2}/regular_latlon_surface.grib2")).unwrap();
    let at = grib2_section(&bytes, 6) + 5;
    assert_eq!(bytes[at], 255, "the fixture has no bitmap");
    bytes[at] = 254;
    let err = decode_error(bytes);
    assert_code(&err, "decode", "indicator 254");
    assert!(
        err.message().contains("defined earlier"),
        "{}",
        err.message()
    );
}

/// GRIB1 `grid_ieee` precision, octet 12 of the BDS, in the table eccodes
/// gives it (`grib1/precision.table`: 1, 2, 3 and 255).
#[test]
fn an_undefined_grib1_ieee_precision_is_decode() {
    let fixture =
        std::fs::read("../fieldglass-grib1/tests/fixtures/ieee64_cmc_wind.grib1").unwrap();
    // Indicator (8), then the PDS, whose flag octet says a GDS follows.
    let pds_len = u32::from_be_bytes([0, fixture[8], fixture[9], fixture[10]]) as usize;
    assert_eq!(fixture[8 + 7] & 0xC0, 0x80, "a GDS and no bitmap");
    let gds = 8 + pds_len;
    let gds_len = u32::from_be_bytes([0, fixture[gds], fixture[gds + 1], fixture[gds + 2]]);
    let at = gds + gds_len as usize + 11;
    assert_eq!(fixture[at], 2, "the fixture is 64-bit");
    for (precision, code) in [(0, "decode"), (255, "decode"), (3, "unsupported")] {
        let mut bytes = fixture.clone();
        bytes[at] = precision;
        assert_code(
            &decode_error(bytes),
            code,
            &format!("precision {precision}"),
        );
    }
}

/// The objects of a Zarr array folder, with `patch` applied to each chunk.
fn zarr_array(dir: &str, patch: impl Fn(&mut Vec<u8>)) -> MemoryObjects {
    MemoryObjects::from_iter(std::fs::read_dir(dir).expect("the fixture").map(|entry| {
        let path = entry.expect("entry").path();
        let key = path.file_name().unwrap().to_string_lossy().into_owned();
        let mut bytes = std::fs::read(&path).expect("read");
        if !key.starts_with('.') {
            patch(&mut bytes);
        }
        (key, bytes)
    }))
}

/// The error reading the first chunk of a patched array gives.
fn slice_error(objects: MemoryObjects) -> Error {
    let session = Session::open_store(objects).expect("opens");
    let v = &session.variables()[0];
    session
        .decode_slice(v.index, 0, 1, &Selection::new(), &DecodeOptions::default())
        .expect_err("the patched chunks are refused")
}

/// A blosc buffer naming compressor format 5, which the version-2 container
/// does not define, and a gzip member with method 9, which RFC 1952 does not.
/// The blosc array is one whose chunk blosc compressed: a buffer it stored
/// verbatim never reads its compressor.
#[test]
fn an_undefined_zarr_compressor_is_decode() {
    let dir = "../fieldglass-zarr/tests/fixtures";
    let blosc = zarr_array(&format!("{dir}/blosc_multiblock"), |b| {
        assert_eq!(b[2] & 0x02, 0, "the chunk is compressed");
        b[2] = (b[2] & 0x1F) | (5 << 5);
    });
    assert_code(&slice_error(blosc), "decode", "blosc format 5");
    let gzip = zarr_array(&format!("{dir}/gzip"), |b| b[2] = 9);
    assert_code(&slice_error(gzip), "decode", "gzip method 9");
}

/// `hdf5_no_userblock_earliest.h5` with the version and class octet of its
/// float32 datatype message set to `version_and_class`. The fixture's
/// version-1 object headers carry no checksum, so the patched class is what
/// the reader meets.
fn hdf5_with_class(version_and_class: u8) -> Vec<u8> {
    let mut bytes =
        std::fs::read("../fieldglass-netcdf/tests/fixtures/hdf5_no_userblock_earliest.h5").unwrap();
    // A little-endian IEEE float32 datatype message, version 1.
    let float32 = [
        0x11, 0x20, 0x1F, 0x00, 0x04, 0x00, 0x00, 0x00, 0x00, 0x00, 0x20, 0x00, 0x17, 0x08, 0x00,
        0x17, 0x7F, 0x00, 0x00, 0x00,
    ];
    let at = bytes
        .windows(float32.len())
        .position(|w| w == float32)
        .expect("a float32 datatype");
    bytes[at] = version_and_class;
    bytes
}

/// The one dataset `session` left out as damaged, beside the left-out list
/// of the unpatched file, which has none.
fn damaged_dataset(session: &Session) -> fieldglass::LeftOutArray {
    let left_out = session.left_out();
    let damaged: Vec<_> = left_out
        .iter()
        .filter(|l| l.cause == LeftOutCause::UnreadableMetadata)
        .collect();
    assert_eq!(damaged.len(), 1, "{left_out:?}");
    damaged[0].clone()
}

/// An HDF5 datatype message of class 12, which the format does not define
/// (specification version 4.0 defines classes 0 to 11). The dataset is left
/// out as damaged, `unreadable_metadata` rather than `unsupported`, as for
/// any other damaged datatype message, and the rest of the file opens
/// (#2331).
#[test]
fn a_reserved_hdf5_datatype_class_is_decode() {
    let unpatched = Session::open(hdf5_with_class(0x11)).expect("the unpatched file opens");
    assert!(
        unpatched
            .left_out()
            .iter()
            .all(|l| l.cause != LeftOutCause::UnreadableMetadata)
    );
    let session = Session::open(hdf5_with_class(0x1C)).expect("the rest of the file opens");
    let damaged = damaged_dataset(&session);
    assert!(damaged.reason.contains("class 12"), "{}", damaged.reason);
}

/// Class 11, complex, is valid HDF5 2.0 (datatype message version 5) that
/// this build does not read: the file opens and the dataset is left out,
/// named as a type Fieldglass doesn't read.
#[test]
fn a_complex_hdf5_dataset_is_left_out_not_a_failed_open() {
    let unpatched = Session::open(hdf5_with_class(0x11)).expect("opens");
    let session = Session::open(hdf5_with_class(0x5B)).expect("a complex dataset opens");
    let left_out = session.left_out();
    assert_eq!(
        left_out.len(),
        unpatched.left_out().len() + 1,
        "{left_out:?}"
    );
    assert!(
        left_out
            .iter()
            .any(|l| l.reason.contains("class 11 (complex)")),
        "{left_out:?}"
    );
}

/// A reserved datatype message version is damage; a version above the highest
/// the format document defines may be a newer edition, so it is `unsupported`
/// (orchestrator decision, #1061). The specification (version 4.0, IV.A.3.d)
/// defines versions 1 to 5.
#[test]
fn an_hdf5_datatype_version_follows_the_specification() {
    Session::open(hdf5_with_class(0x11)).expect("the unpatched file opens");
    for version in 1u8..=5 {
        Session::open(hdf5_with_class(version << 4 | 1)).expect("a defined version opens");
    }
    // Version 0 is damage: the dataset is left out as such (#2331).
    let session = Session::open(hdf5_with_class(0x01)).expect("the rest of the file opens");
    let damaged = damaged_dataset(&session);
    assert!(damaged.reason.contains("version 0"), "{}", damaged.reason);
    for version in [6u8, 15] {
        // An unsupported type leaves its dataset out rather than failing the
        // open (see the complex-class test below).
        let session = Session::open(hdf5_with_class(version << 4 | 1)).expect("opens");
        let left_out = session.left_out();
        let newer: Vec<_> = left_out
            .iter()
            .filter(|l| l.reason.contains("newer edition"))
            .collect();
        assert!(!newer.is_empty(), "version {version}: {left_out:?}");
        // The version says nothing of the type, so no dtype is named for it.
        for l in newer {
            assert_eq!(
                l.cause,
                LeftOutCause::Unsupported,
                "version {version}: {l:?}"
            );
        }
    }
}

/// `hdf5_no_userblock_earliest.h5` with the version of every contiguous data
/// layout message set to `version`.
fn hdf5_with_layout_version(version: u8) -> Vec<u8> {
    // A version 1 or 2 message keeps its class in its third byte, where the
    // version 3 message has its address; make it contiguous there too.
    hdf5_with_layout(version, (version < 3).then_some((1, 1)))
}

/// `hdf5_no_userblock_earliest.h5` with the version of every contiguous data
/// layout message set to `version`, and, given `(dimensionality, class)`,
/// its second and third bytes, those of a version 1 or 2 message, set to
/// them. Each message is 24 bytes, long enough for every class with
/// dimensionality 1, and for contiguous with 0.
fn hdf5_with_layout(version: u8, v1_v2: Option<(u8, u8)>) -> Vec<u8> {
    let mut bytes =
        std::fs::read("../fieldglass-netcdf/tests/fixtures/hdf5_no_userblock_earliest.h5").unwrap();
    // Message type 8, size 24, then a version-3 contiguous layout.
    let head = [0x08, 0x00, 0x18, 0x00, 0, 0, 0, 0, 0x03, 0x01];
    let mut patched = 0;
    for at in 0..bytes.len() - head.len() {
        if bytes[at..at + head.len()] == head {
            bytes[at + 8] = version;
            if let Some((dimensionality, class)) = v1_v2 {
                bytes[at + 9] = dimensionality;
                bytes[at + 10] = class;
            }
            patched += 1;
        }
    }
    assert!(patched > 0, "a layout message");
    bytes
}

/// A data layout message version 0 is damage. Versions 1 and 2 are defined
/// and not read, and one above 5 may be a newer edition (specification 4.0,
/// IV.A.3.i, defines 1 to 5).
#[test]
fn an_hdf5_layout_version_follows_the_specification() {
    let outcome = |version: u8| layout_outcome(hdf5_with_layout_version(version));
    assert_eq!(outcome(3), None);
    assert_eq!(outcome(0), Some("decode"));
    for version in [1u8, 2, 6, 255] {
        assert_eq!(outcome(version), Some("unsupported"), "version {version}");
    }
}

/// A version 1 or 2 data layout message whose class is not one of the 0 to
/// 2 those versions define is damage, and its dataset is left out (#2578).
/// So is a chunked one of dimensionality 0, with no room for the element
/// size. Classes 0 to 2 are defined there and not read, and a compact or
/// contiguous one of dimensionality 0 is a scalar.
#[test]
fn an_hdf5_layout_class_follows_its_message_version() {
    for version in [1u8, 2] {
        for v1_v2 in [(1, 3u8), (1, 4), (1, 255), (0, 2)] {
            assert_eq!(
                layout_outcome(hdf5_with_layout(version, Some(v1_v2))),
                Some("decode"),
                "version {version} (dimensionality, class) {v1_v2:?}"
            );
        }
        // Compact with dimensionality 0 is left to the unit test: here its
        // data size would be bytes of the version 3 address, too large.
        for v1_v2 in [(1, 0u8), (1, 1), (1, 2), (0, 1)] {
            assert_eq!(
                layout_outcome(hdf5_with_layout(version, Some(v1_v2))),
                Some("unsupported"),
                "version {version} (dimensionality, class) {v1_v2:?}"
            );
        }
    }
}

/// How `file` fails: the error code of opening it or of the first read that
/// fails, `decode` when a dataset is left out as damaged, or `None`.
fn layout_outcome(file: Vec<u8>) -> Option<&'static str> {
    match Session::open(file) {
        Err(e) => Some(e.code()),
        // A layout that does not parse leaves its dataset out when the file
        // is listed, as libhdf5 refuses to open it (#2403).
        Ok(s)
            if s.left_out()
                .iter()
                .any(|l| l.cause == LeftOutCause::UnreadableMetadata) =>
        {
            Some("decode")
        }
        Ok(s) => s
            .variables()
            .iter()
            .find_map(|v| {
                let n = v.dims.len() as u32;
                let (y, x) = (n.saturating_sub(2), n.saturating_sub(1));
                let at = Selection::from_indices(&v.dims, &[y, x], &vec![0; v.dims.len()])
                    .expect("one index per axis");
                s.decode_slice(v.index, y, x, &at, &DecodeOptions::default())
                    .err()
            })
            .map(|e| e.code()),
    }
}

/// A superblock version above 3, the newest the format specification
/// defines (4.0, II.A), may be a newer edition, so the file is `unsupported`
/// rather than damaged (#1061).
#[test]
fn an_hdf5_superblock_version_above_the_newest_is_unsupported() {
    let fixture =
        std::fs::read("../fieldglass-netcdf/tests/fixtures/hdf5_no_userblock_earliest.h5").unwrap();
    assert_eq!(fixture[8], 0, "a version-0 superblock");
    for version in [4u8, 255] {
        let mut bytes = fixture.clone();
        bytes[8] = version;
        let err = Session::open(bytes).expect_err("refused");
        assert_code(&err, "unsupported", &format!("superblock {version}"));
    }
}

/// A Zarr v2 array whose dtype is `dtype`, beside a good array `ok`.
fn zarr_with_dtype(dtype: &str) -> MemoryObjects {
    let array = |dtype: &str| {
        format!(
            r#"{{"zarr_format":2,"shape":[2],"chunks":[2],"dtype":"{dtype}","compressor":null,"fill_value":null,"filters":null,"order":"C"}}"#
        )
        .into_bytes()
    };
    MemoryObjects::from_iter(vec![
        (".zgroup".to_string(), br#"{"zarr_format":2}"#.to_vec()),
        ("ok/.zarray".to_string(), array("<f8")),
        ("ok/0".to_string(), vec![0u8; 16]),
        ("bad/.zarray".to_string(), array(dtype)),
        ("bad/0".to_string(), vec![0u8; 16]),
    ])
}

/// A malformed datetime unit is damage in a store: the array is listed as
/// left out with the cause `unreadableDocument` naming its `.zarray` (#2389;
/// `unreadableMetadata` before), where a well-formed unit is
/// `unsupportedDtype` (#1061). As the store's root array it is left out the
/// same way: the store opens, and nothing throws `decode`.
#[test]
fn a_malformed_zarr_datetime_unit_is_unreadable_metadata_not_an_unsupported_dtype() {
    for dtype in ["<M8[]", "<M8[n]s]", "<M8[ns][x]"] {
        let session = Session::open_store(zarr_with_dtype(dtype)).expect("the store opens");
        let left_out = session.left_out();
        let bad: Vec<_> = left_out.iter().filter(|l| l.name == "bad").collect();
        assert_eq!(bad.len(), 1, "{dtype}: {left_out:?}");
        assert_eq!(
            bad[0].cause,
            LeftOutCause::unreadable_document(".zarray"),
            "{dtype}"
        );
    }
    let session = Session::open_store(zarr_with_dtype("<M8[ns]")).expect("the store opens");
    let left_out = session.left_out();
    assert!(
        matches!(
            left_out.iter().find(|l| l.name == "bad").map(|l| &l.cause),
            Some(LeftOutCause::UnsupportedDtype { .. })
        ),
        "{left_out:?}"
    );
    // The array alone, as the store's root.
    let alone = MemoryObjects::from_iter(vec![
        (
            ".zarray".to_string(),
            br#"{"zarr_format":2,"shape":[2],"chunks":[2],"dtype":"<M8[]","compressor":null,"fill_value":null,"filters":null,"order":"C"}"#.to_vec(),
        ),
        ("0".to_string(), vec![0u8; 16]),
    ]);
    let session = Session::open_store(alone).expect("the store opens");
    let left_out = session.left_out();
    assert_eq!(left_out.len(), 1, "{left_out:?}");
    assert_eq!(
        left_out[0].cause,
        LeftOutCause::unreadable_document(".zarray")
    );
}

/// `bytes` with `value` written at `at`.
fn patched(bytes: &[u8], at: usize, value: &[u8]) -> Vec<u8> {
    let mut bytes = bytes.to_vec();
    bytes[at..at + value.len()].copy_from_slice(value);
    bytes
}

/// `bytes` claiming GRIB2 master tables `version` in §1 (octet 10).
fn with_tables_version(bytes: &[u8], version: u8) -> Vec<u8> {
    patched(bytes, grib2_section(bytes, 1) + 9, &[version])
}

/// A template number is `unsupported` whether Code Table 5.0 or 3.1 defines
/// it, reserves it or codes it missing: a later edition can define a reserved
/// one, so the file may be valid and only not read here. GRIB1's data
/// representation type (ON388 Table 6) is the same field, and answers the
/// same.
#[test]
fn a_template_number_this_build_does_not_read_is_unsupported() {
    let fixture = std::fs::read(format!("{GRIB2}/regular_latlon_surface.grib2")).unwrap();
    // §5 octets 10-11: 5.5, 5.39 and 5.49 are reserved, 65535 is missing.
    let drs = grib2_section(&fixture, 5) + 9;
    for n in [5u16, 39, 49, 65_535] {
        let err = decode_error(patched(&fixture, drs, &n.to_be_bytes()));
        assert_code(&err, "unsupported", &format!("template 5.{n}"));
    }
    // §3 octets 13-14: 3.7 is reserved, 3.204 defined and not read, 65535
    // missing.
    let gds = grib2_section(&fixture, 3) + 12;
    for n in [7u16, 204, 65_535] {
        let err = decode_error(patched(&fixture, gds, &n.to_be_bytes()));
        assert_code(&err, "unsupported", &format!("template 3.{n}"));
        assert!(
            err.message()
                .contains(&format!("template 3.{n} is not one")),
            "{}",
            err.message()
        );
    }

    let fixture =
        std::fs::read("../fieldglass-grib1/tests/fixtures/ieee64_cmc_wind.grib1").unwrap();
    let pds_len = u32::from_be_bytes([0, fixture[8], fixture[9], fixture[10]]) as usize;
    // GDS octet 6. 13 (oblique Lambert) is defined and not read, 99 is not
    // defined.
    let at = 8 + pds_len + 5;
    for t in [13u8, 99] {
        let err = decode_error(patched(&fixture, at, &[t]));
        assert_code(&err, "unsupported", &format!("GRIB1 grid type {t}"));
    }
}

/// A modeled template with a count coded missing is still damage: the
/// template-number rule does not reach it.
#[test]
fn a_grid_with_its_size_coded_missing_is_still_decode() {
    let fixture = std::fs::read(format!("{GRIB2}/regular_latlon_surface.grib2")).unwrap();
    // Template 3.0 Nj, octets 35-38 of §3.
    let at = grib2_section(&fixture, 3) + 34;
    let err = decode_error(patched(&fixture, at, &u32::MAX.to_be_bytes()));
    assert_code(&err, "decode", "Nj missing");
}

/// §1 octet 10 names the edition of the WMO tables a message follows. A value
/// version 37 reserves is damage in a message that follows version 37 or an
/// earlier published one, and a valid value Fieldglass doesn't read in one
/// that follows a newer version, which may define it, the experimental tables
/// (0), whose entries are not published, or that states 255, only local
/// tables in use (GRIB2 §1 note 2). Missing and local use do not depend on
/// the edition.
#[test]
fn a_reserved_value_in_a_newer_tables_edition_is_unsupported() {
    let spd = std::fs::read(format!("{GRIB2}/complex_spd2_regular_latlon.grib2")).unwrap();
    let order = grib2_section(&spd, 5) + 47;
    let ieee = std::fs::read(format!("{GRIB2}/ieee32_regular_latlon.grib2")).unwrap();
    let precision = grib2_section(&ieee, 5) + 11;
    for (version, reserved) in [
        (1, "decode"),
        (35, "decode"),
        (36, "decode"),
        (37, "decode"),
        (0, "unsupported"),
        (255, "unsupported"),
        (38, "unsupported"),
        (254, "unsupported"),
    ] {
        let spd = with_tables_version(&spd, version);
        let ieee = with_tables_version(&ieee, version);
        let what = |s: &str| format!("{s} under version {version}");
        assert_code(
            &decode_error(patched(&spd, order, &[3])),
            reserved,
            &what("order 3"),
        );
        assert_code(
            &decode_error(patched(&ieee, precision, &[0])),
            reserved,
            &what("precision 0"),
        );
        assert_code(
            &decode_error(patched(&spd, order, &[255])),
            "decode",
            &what("order 255"),
        );
        assert_code(
            &decode_error(patched(&spd, order, &[192])),
            "unsupported",
            &what("order 192"),
        );
    }
    let err = decode_error(patched(&with_tables_version(&spd, 40), order, &[3]));
    assert!(
        err.message().contains("version 37") && err.message().contains("version 40"),
        "{}",
        err.message()
    );
    let err = decode_error(patched(&with_tables_version(&spd, 255), order, &[3]));
    assert!(
        err.message().contains("only local tables"),
        "{}",
        err.message()
    );
    let err = decode_error(patched(&with_tables_version(&spd, 0), order, &[3]));
    assert!(
        err.message().contains("experimental tables"),
        "{}",
        err.message()
    );
}

/// `healpix_n4_ring.grib2` with §3 octet `octet` set to `value` and §1
/// claiming tables `version`.
fn healpix(octet: usize, value: u8, version: u8) -> Vec<u8> {
    let bytes = std::fs::read(format!("{GRIB2}/healpix_n4_ring.grib2")).unwrap();
    let bytes = with_tables_version(&bytes, version);
    patched(&bytes, grib2_section(&bytes, 3) + octet - 1, &[value])
}

/// The HEALPix placement refusals follow the same rule: a grid point position
/// (Code Table 3.8) or scanning bits (Flag Table 3.13) reserved in version 37
/// are `refused` there and `unsupported` under a newer edition, the
/// experimental tables or local tables only. So is an ordering (Code Table
/// 3.12), which is refused where the grid is placed and not when the file is
/// opened (#2279): reserved is damage from version 1 to 37, and local use is
/// valid and not read. 255 is that table's own missing, damage under any
/// version.
#[test]
fn a_reserved_healpix_value_follows_the_tables_edition() {
    use fieldglass::Placement::{Refused, Unsupported};
    for (what, octet, value, version, want) in [
        ("position 6", 40, 6, 37, Refused),
        ("position 6", 40, 6, 38, Unsupported),
        ("position 6", 40, 6, 0, Unsupported),
        ("position 6", 40, 6, 255, Unsupported),
        ("position 255", 40, 255, 38, Refused),
        ("position 255", 40, 255, 255, Refused),
        ("scan bit 8", 42, 0x01, 37, Refused),
        ("scan bit 8", 42, 0x01, 38, Unsupported),
        ("scan bit 8", 42, 0x01, 0, Unsupported),
        ("scan bit 8", 42, 0x01, 255, Unsupported),
        ("ordering 7", 41, 7, 37, Refused),
        ("ordering 255", 41, 255, 38, Refused),
        ("ordering 255", 41, 255, 255, Refused),
        ("ordering 7", 41, 7, 38, Unsupported),
        ("ordering 7", 41, 7, 0, Unsupported),
        ("ordering 7", 41, 7, 255, Unsupported),
        ("ordering 200", 41, 200, 37, Unsupported),
    ] {
        let session = Session::open(healpix(octet, value, version)).expect("opens");
        let info = session.message(0).expect("listed");
        assert_eq!(info.placement, want, "{what} under version {version}");
        let err = session
            .decode(0, &DecodeOptions::default())
            .expect_err(what);
        let code = if want == Refused {
            "decode"
        } else {
            "unsupported"
        };
        assert_eq!(err.code(), code, "{what} under version {version}: {err}");
    }
}

/// A spectral truncation that is not triangular is valid (WMO also defines
/// rhomboidal and trapezoidal ones) and not decoded here, in both editions.
#[test]
fn a_truncation_that_is_not_triangular_is_unsupported() {
    // §3.50 M, octets 23-26.
    let simple = std::fs::read(format!("{GRIB2}/spectral_simple_t63.grib2")).unwrap();
    let complex = std::fs::read(format!("{GRIB2}/spectral_complex_t63.grib2")).unwrap();
    for (what, fixture) in [("5.50", simple), ("5.51", complex)] {
        let at = grib2_section(&fixture, 3) + 22;
        let err = decode_error(patched(&fixture, at, &62u32.to_be_bytes()));
        assert_code(&err, "unsupported", what);
        assert!(
            err.message().contains("only a triangular truncation"),
            "{what}: {}",
            err.message()
        );
    }
    // GRIB1 GDS octets 11-12 hold M.
    let fixture =
        std::fs::read("../fieldglass-grib1/tests/fixtures/spectral_simple_t63.grib1").unwrap();
    let pds_len = u32::from_be_bytes([0, fixture[8], fixture[9], fixture[10]]) as usize;
    let at = 8 + pds_len + 10;
    assert_eq!(fixture[at..at + 2], 63u16.to_be_bytes(), "M = 63");
    let err = decode_error(patched(&fixture, at, &62u16.to_be_bytes()));
    assert_code(&err, "unsupported", "GRIB1");
    assert!(
        err.message().contains("only a triangular truncation"),
        "{}",
        err.message()
    );
}

/// §3 octet 12 (Code Table 3.11) says what a reduced grid's list of numbers
/// holds. Latitudes (3) are valid and not read here. A value the table
/// reserves follows the edition rule, and missing (255) is damage. Numbers
/// of points (1 and 2), and 0 with a list present, which eccodes reads the
/// same way, decode.
#[test]
fn a_reduced_grid_list_is_read_only_as_numbers_of_points() {
    let fixture = std::fs::read(format!("{GRIB2}/reduced_gaussian_pressure_level.grib2")).unwrap();
    let at = grib2_section(&fixture, 3) + 11;
    assert!(
        matches!(fixture[at], 1 | 2),
        "the fixture's list counts points"
    );
    for value in [0u8, 1, 2] {
        let session = Session::open(patched(&fixture, at, &[value])).expect("opens");
        assert_eq!(
            session.message(0).expect("listed").placement,
            fieldglass::Placement::Placed,
            "3.11 code {value}"
        );
        session
            .decode(0, &DecodeOptions::default())
            .unwrap_or_else(|e| panic!("3.11 code {value}: {e}"));
    }
    for (value, version, code) in [
        (3u8, 37u8, "unsupported"),
        (3, 38, "unsupported"),
        (4, 37, "decode"),
        (200, 37, "decode"),
        (4, 38, "unsupported"),
        (4, 0, "unsupported"),
        (200, 255, "unsupported"),
        (255, 37, "decode"),
        (255, 38, "decode"),
    ] {
        let bytes = patched(&with_tables_version(&fixture, version), at, &[value]);
        // Listed with no grid size, and nothing to place, as the CHANGELOG
        // promises: the list is not read as numbers of points.
        let info = Session::open(bytes.clone())
            .expect("opens")
            .message(0)
            .expect("listed");
        let grid = info.grid.as_ref().expect("§3 declares a grid");
        assert_eq!(
            (grid.ni, grid.nj, info.placement),
            (None, None, fieldglass::Placement::NoRaster),
            "3.11 code {value} under version {version}"
        );
        let err = decode_error(bytes);
        assert_code(
            &err,
            code,
            &format!("3.11 code {value} under version {version}"),
        );
    }
}

/// A GRIB1 message with no grid description: the PDS grid number (octet 7)
/// names the grid. 255 says the grid is in the grid description, so a message
/// without one is damaged. Any other number is a predefined grid, and one
/// this build does not know is valid and not read. `decode` and `place` say
/// the same.
#[test]
fn a_grib1_message_with_no_grid_is_decode_only_at_grid_255() {
    for (number, code) in [(255u8, "decode"), (7, "unsupported")] {
        const BDS_LEN: usize = 12;
        let total_len = 8 + 28 + BDS_LEN + 4;
        let mut msg = b"GRIB".to_vec();
        msg.extend_from_slice(&[0, 0, total_len as u8, 1]);
        let mut pds = [0u8; 28];
        pds[2] = 28; // section length
        pds[6] = number; // octet 7: grid number
        msg.extend_from_slice(&pds);
        msg.extend_from_slice(&[0u8; BDS_LEN]);
        msg.extend_from_slice(b"7777");
        let session = Session::open(msg).expect("opens");
        let err = session
            .decode(0, &DecodeOptions::default())
            .expect_err("no grid to decode onto");
        assert_eq!(err.code(), code, "decode, grid {number}: {err}");
        let err = session.place_message(0).expect_err("no grid to place");
        assert_eq!(err.code(), code, "place, grid {number}: {err}");
    }
}

/// The edition of the WMO GRIB2 tables this build knows: `wmo-im/GRIB2` v37,
/// the release `tools/gen_wmo_code_table_snapshot.py` pins (#2156).
const KNOWN_TABLES_VERSION: u8 = 37;

/// What WMO says a value of a table is, as the snapshot's `refused` block
/// records it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WmoClass {
    Defined,
    Reserved,
    LocalUse,
    Missing,
}

/// The class of a row's meaning: the table's own words for reserved, local
/// use and missing, and anything else is an entry the table defines.
fn wmo_class(meaning: &str) -> WmoClass {
    match meaning {
        "Reserved" => WmoClass::Reserved,
        "Reserved for local use" => WmoClass::LocalUse,
        "Missing" => WmoClass::Missing,
        _ => WmoClass::Defined,
    }
}

/// Every value 0 to 255 of a code table, classed by the snapshot. A value
/// that is neither an entry nor in a span means the table changed shape.
fn code_table_classes(table: &str, block: &serde_json::Value) -> [WmoClass; 256] {
    let mut classes = [None; 256];
    for (code, meaning) in block["entries"].as_object().expect("entries") {
        let code: usize = code.parse().expect("a code");
        classes[code] = Some(wmo_class(meaning.as_str().expect("meaning")));
    }
    for (span, meaning) in block["ranges"].as_object().expect("ranges") {
        let (lo, hi) = span.split_once('-').expect("a span");
        let (lo, hi): (usize, usize) = (lo.parse().expect("lo"), hi.parse().expect("hi"));
        for class in &mut classes[lo..=hi] {
            assert!(class.is_none(), "{table}: {span} overlaps an entry");
            *class = Some(wmo_class(meaning.as_str().expect("meaning")));
        }
    }
    std::array::from_fn(|v| classes[v].unwrap_or_else(|| panic!("{table}: {v} has no row")))
}

/// Every octet value of a flag table, classed by the snapshot: reserved when
/// it sets a bit the table reserves (bit 1 is the most significant), defined
/// otherwise.
fn flag_table_classes(table: &str, block: &serde_json::Value) -> [WmoClass; 256] {
    let mut reserved_bits = 0u8;
    let mut named_bits = 0u8;
    for (span, meaning) in block["ranges"].as_object().expect("ranges") {
        assert_eq!(meaning, "Reserved", "{table}: {span}");
        let (lo, hi) = span.split_once('-').expect("a span");
        for bit in lo.parse::<u32>().expect("lo")..=hi.parse::<u32>().expect("hi") {
            reserved_bits |= 0x80 >> (bit - 1);
        }
    }
    for bit in block["entries"].as_object().expect("entries").keys() {
        named_bits |= 0x80 >> (bit.parse::<u32>().expect("a bit") - 1);
    }
    assert_eq!(
        reserved_bits | named_bits,
        0xFF,
        "{table}: every bit is named or reserved"
    );
    assert_eq!(reserved_bits & named_bits, 0, "{table}: no bit is both");
    std::array::from_fn(|v| {
        if v as u8 & reserved_bits != 0 {
            WmoClass::Reserved
        } else {
            WmoClass::Defined
        }
    })
}

/// One octet a table codes, in one committed fixture.
struct Probe {
    table: &'static str,
    fixture: &'static str,
    section: u8,
    /// The octet's 0-based offset from the start of its section.
    offset: usize,
    /// What a decode gives when the octet is coded missing: `decode` where
    /// the decode needs the value, `ok` where it does not.
    missing: &'static str,
    /// How the message is read.
    read: fn(Vec<u8>) -> &'static str,
    /// Defined values that leave this fixture damaged for a reason of its
    /// own, such as a data section sized for another value.
    damaged_when: &'static [u8],
}

/// What opening and decoding message 0 of `bytes` through `Session` gives:
/// `ok`, or the code of the first error.
fn session_outcome(bytes: Vec<u8>) -> &'static str {
    match Session::open(bytes) {
        Err(err) => err.code(),
        Ok(session) => match session.decode(0, &DecodeOptions::default()) {
            Ok(_) => "ok",
            Err(err) => err.code(),
        },
    }
}

/// The same for a bi-Fourier message, which `Session` declines before its
/// coefficients are read (there is no inverse transform to draw them): the
/// GRIB2 reader's own decode of them, by the code its error maps to.
fn bifourier_outcome(bytes: Vec<u8>) -> &'static str {
    let reader = fieldglass_grib2::Grib2Reader::from_bytes(bytes).expect("opens");
    let Err(err) = reader.decode_bifourier_message(0) else {
        return "ok";
    };
    match err.kind() {
        FieldglassError::Parse(_) => "decode",
        FieldglassError::UnsupportedSection(_) => "unsupported",
        _ => panic!("neither damage nor unread: {err:?}"),
    }
}

/// Every value of each of the ten code and flag tables whose reserved values
/// the decoder refuses, read through `Session` under several tables editions
/// and held to WMO's class for it in the snapshot (#2156). A value reserved
/// in the known edition is `decode` in a message that follows it or an
/// earlier one, and `unsupported` in one that follows a newer edition (38 and
/// 254 here), the experimental tables (0), or local tables only (255). Local
/// use is `unsupported` and missing is damage, whatever the edition. A value
/// the table defines reads the same under every edition, and is not damage
/// unless the fixture cannot take it for a reason of its own, listed per
/// probe. So a reserved range WMO changes in a new release fails here once
/// the snapshot is regenerated.
#[test]
fn every_reserved_value_follows_the_wmo_snapshot() {
    let snapshot: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(format!("{GRIB2}/wmo_code_tables.ref.json")).unwrap(),
    )
    .expect("the snapshot parses");
    assert_eq!(
        snapshot["source"],
        format!("wmo-im/GRIB2 release v{KNOWN_TABLES_VERSION}"),
        "the snapshot and the known edition are the same release"
    );
    let refused = snapshot["refused"].as_object().expect("a refused block");
    let session: fn(Vec<u8>) -> &'static str = session_outcome;
    let bifourier: fn(Vec<u8>) -> &'static str = bifourier_outcome;
    // The last column lists the defined values that make this fixture
    // damaged for a reason of its own, and why. Every other defined value
    // must not read as damage.
    let probes: [(_, _, _, _, _, _, &[u8]); 16] = [
        ("3.8", "healpix_n4_ring", 3, 39, "decode", session, &[]),
        (
            "3.11",
            "reduced_gaussian_pressure_level",
            3,
            11,
            "decode",
            session,
            &[],
        ),
        ("3.12", "healpix_n4_ring", 3, 40, "decode", session, &[]),
        ("3.13", "healpix_n4_ring", 3, 41, "decode", session, &[]),
        (
            "3.25",
            "bifourier_ellipse_ieee32",
            3,
            23,
            "decode",
            bifourier,
            // A rectangle or diamond holds another count of coefficients
            // than the ellipse §5 states.
            &[77, 99],
        ),
        // Group splitting coded missing decodes: the decode does not use it.
        ("5.4", "complex_regular_latlon", 5, 21, "ok", session, &[]),
        (
            "5.5",
            "complex_regular_latlon",
            5,
            22,
            "decode",
            session,
            &[],
        ),
        (
            "5.6",
            "complex_spd2_regular_latlon",
            5,
            47,
            "decode",
            session,
            // First order reads §7 at other offsets, whose group lengths then
            // do not sum to the field.
            &[1],
        ),
        // Template 5.4's precision, and the unpacked subset's in 5.51 and
        // 5.53.
        (
            "5.7",
            "ieee32_regular_latlon",
            5,
            11,
            "decode",
            session,
            // 64-bit floats: §7 holds half the values.
            &[2],
        ),
        ("5.7", "spectral_complex_t63", 5, 34, "decode", session, &[]),
        (
            "5.7",
            "ieee64_regular_latlon",
            5,
            11,
            "decode",
            session,
            &[],
        ),
        (
            "5.7",
            "bifourier_ellipse_keepaxes",
            5,
            34,
            "decode",
            bifourier,
            &[],
        ),
        (
            "3.25",
            "bifourier_rectangle_keepaxes",
            3,
            23,
            "decode",
            bifourier,
            // The other shapes' counts, as for the ellipse.
            &[88, 99],
        ),
        (
            "3.25",
            "bifourier_diamond_no_axes",
            3,
            23,
            "decode",
            bifourier,
            // The other shapes' counts, as for the ellipse.
            &[77, 88],
        ),
        (
            "5.7",
            "bifourier_ellipse_ieee32",
            5,
            34,
            "decode",
            bifourier,
            // 64-bit floats overrun the 32-bit unpacked subset §7 holds.
            &[2],
        ),
        (
            "5.25",
            "bifourier_ellipse_ieee32",
            5,
            20,
            "decode",
            bifourier,
            &[],
        ),
    ];
    let probes = probes.map(
        |(table, fixture, section, offset, missing, read, damaged_when)| Probe {
            table,
            fixture,
            section,
            offset,
            missing,
            read,
            damaged_when,
        },
    );
    let mut probed: Vec<&str> = probes.iter().map(|p| p.table).collect();
    probed.sort_unstable();
    probed.dedup();
    let mut in_snapshot: Vec<&str> = refused.keys().map(String::as_str).collect();
    in_snapshot.sort_unstable();
    assert_eq!(probed, in_snapshot, "every refused table is probed");

    let versions = [
        0,
        1,
        KNOWN_TABLES_VERSION,
        KNOWN_TABLES_VERSION + 1,
        254,
        255,
    ];
    let mut reserved_seen = 0;
    let mut wrong = Vec::new();
    // Each defined value some probe reads without damage, so a defined value
    // misread as damage cannot hide behind a fixture that cannot take it.
    let mut read_clean = std::collections::BTreeSet::new();
    let mut defined = std::collections::BTreeSet::new();
    for probe in &probes {
        let block = &refused[probe.table];
        let classes = if block["kind"] == "flag" {
            flag_table_classes(probe.table, block)
        } else {
            code_table_classes(probe.table, block)
        };
        let fixture = std::fs::read(format!("{GRIB2}/{}.grib2", probe.fixture)).unwrap();
        let at = grib2_section(&fixture, probe.section) + probe.offset;
        assert_eq!(
            classes[usize::from(fixture[at])],
            WmoClass::Defined,
            "{} in {}: the fixture codes a defined value",
            probe.table,
            probe.fixture
        );
        for (value, class) in (0..=255u8).zip(classes) {
            let got = versions.map(|version| {
                (probe.read)(patched(
                    &with_tables_version(&fixture, version),
                    at,
                    &[value],
                ))
            });
            let want = versions.map(|version| match class {
                WmoClass::Reserved if (1..=KNOWN_TABLES_VERSION).contains(&version) => "decode",
                WmoClass::Reserved | WmoClass::LocalUse => "unsupported",
                WmoClass::Missing => probe.missing,
                // Whatever it is, it is the same in every edition.
                WmoClass::Defined => got[0],
            });
            reserved_seen += usize::from(class == WmoClass::Reserved);
            if class == WmoClass::Defined {
                defined.insert((probe.table, value));
                if got[0] != "decode" {
                    read_clean.insert((probe.table, value));
                }
            }
            // A value the table defines is not damage, unless this fixture
            // cannot take it.
            let damaged = class == WmoClass::Defined
                && (got[0] == "decode") != probe.damaged_when.contains(&value);
            if got != want || damaged {
                wrong.push(format!(
                    "Code Table {} value {value} ({class:?}) in {}: {got:?}, want {want:?}",
                    probe.table, probe.fixture
                ));
            }
        }
    }
    assert!(
        wrong.is_empty(),
        "under tables versions {versions:?}:\n{}",
        wrong.join("\n")
    );
    // No committed fixture is first-order spatially differenced, so order 1
    // is read only in the second-order fixture, which cannot take it.
    let unread: Vec<_> = defined.difference(&read_clean).copied().collect();
    assert_eq!(
        unread,
        [("5.6", 1)],
        "defined values no probe reads without damage"
    );
    // A floor, so a sweep that lined nothing up cannot pass.
    assert!(reserved_seen > 2000, "only {reserved_seen} reserved values");
}

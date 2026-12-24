//! A GRIB2 message that carries several fields, through the session and the
//! fetch planner (#1840).
//!
//! The reader's own tests (`fieldglass-grib2/tests/multi_field.rs`) hold the
//! section walk to the spec and to eccodes. These hold what a host sees: one
//! entry per field, `fieldInMessage` matching a real wgrib2 sidecar's `N.k`,
//! and a vector pair drawn from the two fields of one message.
//!
//! The RAP message is the issue's reproduction, committed as
//! `rap_multi_field_uv_925mb.grib2` (provenance in that crate's
//! `tests/fixtures/NOTICE.md`): bytes 9148301-9230055 of NOAA's
//! `rap.20261106/rap.t12z.awp130pgrbf06.grib2`. [`RAP_SIDECAR`] is the
//! published sidecar's lines around it, verbatim.

#[cfg(feature = "fetchplan")]
use fieldglass::fetchplan::{Expectation, Manifest, PlanRange, Wgrib2Idx, verify_message};
use fieldglass::{DecodeOptions, Session, VectorPairing};
#[cfg(feature = "fetchplan")]
use fieldglass_core::FieldglassError;
#[cfg(feature = "fetchplan")]
use fieldglass_core::bytes::{ByteRange, ByteSource};
#[cfg(feature = "fetchplan")]
use std::borrow::Cow;

/// Relative, not built from `CARGO_MANIFEST_DIR`: this suite also runs under
/// wasmtime, which cannot open an absolute host path.
const RAP: &str = "../fieldglass-grib2/tests/fixtures/rap_multi_field_uv_925mb.grib2";
const SYNTHETIC: &str = "../fieldglass-grib2/tests/fixtures/multi_field_repeat_4_7.grib2";

#[cfg(feature = "fetchplan")]
/// Lines 209 to 212 of `rap.t12z.awp130pgrbf06.grib2.idx` as NOAA publishes
/// it in the `noaa-rap-pds` bucket for 2026-11-06, unedited.
const RAP_SIDECAR: &str = "\
176:9035817:d=2026110612:RH:925 mb:6 hour fcst:
177:9107756:d=2026110612:VVEL:925 mb:6 hour fcst:
178.1:9148301:d=2026110612:UGRD:925 mb:6 hour fcst:
178.2:9148301:d=2026110612:VGRD:925 mb:6 hour fcst:
179:9230056:d=2026110612:HGT:950 mb:6 hour fcst:
";

#[cfg(feature = "fetchplan")]
/// Where message 178 starts in the object the sidecar describes.
const RAP_OFFSET: u64 = 9_148_301;

fn read(path: &str) -> Vec<u8> {
    std::fs::read(path).unwrap_or_else(|e| panic!("reading {path}: {e}"))
}

#[cfg(feature = "fetchplan")]
/// What a host holds after fetching one planned range of a large object: the
/// object's size, and the bytes of that range at their place in it. A read
/// anywhere else fails, so a reader that strays outside the range is caught.
struct HeldRange {
    size: u64,
    at: u64,
    bytes: Vec<u8>,
}

#[cfg(feature = "fetchplan")]
impl ByteSource for HeldRange {
    fn size(&self) -> u64 {
        self.size
    }

    fn read(&self, range: ByteRange) -> Result<Cow<'_, [u8]>, FieldglassError> {
        let start = range
            .start
            .checked_sub(self.at)
            .filter(|s| s + range.len <= self.bytes.len() as u64)
            .ok_or_else(|| {
                FieldglassError::Parse(format!("{range:?} is outside the held range"))
            })?;
        Ok(Cow::Borrowed(
            &self.bytes[start as usize..(start + range.len) as usize],
        ))
    }
}

/// The RAP message is two entries: U then V at 925 hPa, sharing one offset
/// and one length, numbered 1 and 2 within it.
#[test]
fn each_field_of_a_message_is_an_entry() {
    let bytes = read(RAP);
    let session = Session::open(bytes.clone()).expect("opens");
    assert_eq!(session.count(), 2, "one message, two fields");
    let u = session.message(0).expect("U");
    let v = session.message(1).expect("V");
    assert_eq!((u.index, v.index), (0, 1));
    assert_eq!((u.field_in_message, v.field_in_message), (Some(1), Some(2)));
    assert_eq!(u.offset_bytes, v.offset_bytes);
    assert_eq!(u.total_length_bytes, bytes.len() as u64);
    assert_eq!(v.total_length_bytes, bytes.len() as u64);
    assert_eq!(u.abbreviation.as_deref(), Some("UGRD"));
    assert_eq!(v.abbreviation.as_deref(), Some("VGRD"));
    // The level as 0.6.2 states it: §4's value, in the unit the level type
    // names (the issue's "92500 with no unit" note).
    assert_eq!(u.level.as_deref(), Some("92500"));
    assert_eq!(u.level_type.as_deref(), Some("Isobaric surface (Pa)"));

    // The listing says the same.
    let listed = session.message_listing(1).expect("listing");
    assert_eq!(listed.field_in_message, Some(2));

    // A single-field message is field 1.
    let single = Session::open(read(
        "../fieldglass-grib2/tests/fixtures/regular_latlon_surface.grib2",
    ))
    .unwrap();
    assert_eq!(single.message(0).unwrap().field_in_message, Some(1));
}

/// U and V of one message are a vector pair at one level and time, and decode
/// and probe as two fields.
#[test]
fn the_two_fields_of_a_message_pair_decode_and_probe() {
    let session = Session::open(read(RAP)).expect("opens");
    assert_eq!(
        session.vector_pairing(0, 1).unwrap(),
        VectorPairing::Recognized
    );
    assert_eq!(
        session.vector_pairing(1, 0).unwrap(),
        VectorPairing::Swapped
    );
    let mismatch = session.vector_mismatch(0, 1).unwrap();
    assert_eq!(
        (mismatch.level, mismatch.time, mismatch.run),
        (None, None, None)
    );

    let options = DecodeOptions::default();
    let u = session.decode(0, &options).expect("U decodes");
    let v = session.decode(1, &options).expect("V decodes");
    assert_eq!((u.ni, u.nj), (451, 337));
    assert_eq!((v.ni, v.nj), (451, 337));
    assert_ne!(u.values, v.values, "V is its own field, not U again");
    // Kansas, inside the CONUS domain.
    let pu = session.probe(&u, 38.0, -98.0).expect("U on the grid");
    let pv = session.probe(&v, 38.0, -98.0).expect("V on the grid");
    assert_eq!((pu.i, pu.j), (pv.i, pv.j), "one grid");
    assert_ne!(pu.value, pv.value);
}

#[cfg(feature = "fetchplan")]
/// The fetch path end to end, on the real sidecar: each `N.k` line plans the
/// message's range, the host opens just those bytes at their offset, and
/// entry `k - 1` is the field the line promised, with `fieldInMessage` equal
/// to its `k`. The other field of the message is not what that line promised.
#[test]
fn a_sidecar_line_n_k_is_entry_k_minus_one_of_its_message() {
    let message = read(RAP);
    let idx = Wgrib2Idx::parse("rap.t12z.awp130pgrbf06.grib2", RAP_SIDECAR).expect("parses");
    let items: Vec<_> = idx
        .items()
        .into_iter()
        .filter(|i| i.range.offset() == RAP_OFFSET)
        .collect();
    assert_eq!(items.len(), 2, "178.1 and 178.2");

    for item in &items {
        let PlanRange::Exact { offset, length } = item.range else {
            panic!("an interior message has both ends: {:?}", item.range);
        };
        assert_eq!((offset, length), (RAP_OFFSET, message.len() as u64));
        item.expectation
            .verify_envelope(&message, &item.range)
            .expect("the envelope is the message's");
        let source = HeldRange {
            // The object runs on past this message; how far does not matter.
            size: 20_000_000,
            at: offset,
            bytes: message.clone(),
        };
        let session = Session::open_message_at(source, offset).expect("opens at its offset");
        assert_eq!(session.count(), 2);

        let k = item.sub_index().expect("a sub-message line");
        let info = session.message(k - 1).expect("entry k - 1");
        assert_eq!(
            info.field_in_message,
            Some(k),
            "fieldInMessage is the sidecar's k"
        );
        assert_eq!(info.offset_bytes, RAP_OFFSET);
        verify_message(&item.expectation, &info)
            .unwrap_or_else(|e| panic!("178.{k} is not what the sidecar promised: {e}"));
        // The sibling is the other component, which this line did not promise.
        let other = session.message(2 - k).unwrap();
        assert!(
            verify_message(&item.expectation, &other).is_err(),
            "178.{k}"
        );
    }
}

#[cfg(feature = "fetchplan")]
/// Two fields of one message on the same parameter, level and forecast are
/// told apart by the `k` of the sidecar line, which nothing else on the line
/// can do.
#[test]
fn a_sidecar_line_names_one_of_two_alike_fields_by_k() {
    // The 4-to-7 fixture with its first field's sections 4 to 7 written twice:
    // two U winds at 925 hPa, alike in everything but their place.
    let base = read(SYNTHETIC);
    let mut pos = 16;
    let mut fours = Vec::new();
    while &base[pos..pos + 4] != b"7777" {
        let len = u32::from_be_bytes(base[pos..pos + 4].try_into().unwrap()) as usize;
        if base[pos + 4] == 4 {
            fours.push(pos);
        }
        pos += len;
    }
    let first = &base[fours[0]..fours[1]];
    let mut bytes = base[..fours[0]].to_vec();
    bytes.extend_from_slice(first);
    bytes.extend_from_slice(first);
    bytes.extend_from_slice(b"7777");
    let total = bytes.len() as u64;
    bytes[8..16].copy_from_slice(&total.to_be_bytes());

    let session = Session::open(bytes).expect("opens");
    assert_eq!(session.count(), 2);
    let infos = [session.message(0).unwrap(), session.message(1).unwrap()];
    let abbreviation = infos[0].abbreviation.clone().expect("named");
    assert_eq!(
        infos[1].abbreviation.as_deref(),
        Some(abbreviation.as_str())
    );
    assert_eq!(infos[0].level, infos[1].level);

    let line = Expectation::new()
        .with_abbreviation(abbreviation)
        .with_level("925 mb");
    // Without `k` the line holds for either field.
    for info in &infos {
        verify_message(&line, info).expect("the same parameter and level");
    }
    for k in 1..=2u32 {
        let line = line.clone().with_field_in_message(k);
        let (mine, other) = if k == 1 { (0, 1) } else { (1, 0) };
        verify_message(&line, &infos[mine]).expect("field k");
        let e = verify_message(&line, &infos[other]).expect_err("the other field");
        assert!(e.to_string().contains("fieldInMessage"), "{e}");
    }
}

/// A host that holds one message's bytes and nothing else, as the browser host
/// does after a range fetch, opens them as a file and gets every field.
#[test]
fn bytes_of_one_message_open_as_all_its_fields() {
    let session = Session::open(read(SYNTHETIC)).expect("opens");
    assert_eq!(session.count(), 2);
    let numbers: Vec<_> = (0..2)
        .map(|i| session.message(i).unwrap().field_in_message)
        .collect();
    assert_eq!(numbers, [Some(1), Some(2)]);
    assert_eq!(
        session.vector_pairing(0, 1).unwrap(),
        VectorPairing::Recognized
    );
}

/// An error in a field after the first says which field, through the session
/// as it does from the reader.
#[test]
fn an_error_in_a_later_field_names_it() {
    let mut bytes = read(SYNTHETIC);
    // The second field's §7 is the message's last section: cut its data by
    // two bytes and shorten its declared length, so the scan still walks but
    // the packing has too little to unpack.
    let end = bytes.len() - 4;
    let mut pos = 16;
    let mut last = 0;
    while pos < end {
        last = pos;
        pos += u32::from_be_bytes(bytes[pos..pos + 4].try_into().unwrap()) as usize;
    }
    assert_eq!(bytes[last + 4], 7);
    let len = u32::from_be_bytes(bytes[last..last + 4].try_into().unwrap()) - 2;
    bytes[last..last + 4].copy_from_slice(&len.to_be_bytes());
    bytes.drain(end - 2..end);
    let total = bytes.len() as u64;
    bytes[8..16].copy_from_slice(&total.to_be_bytes());

    let session = Session::open(bytes).expect("the scan reads both fields");
    let e = session
        .decode(1, &DecodeOptions::default())
        .expect_err("too little data");
    let at = e.location().expect("located");
    assert_eq!(at.message_index, Some(1));
    assert_eq!(at.field_in_message, Some(2));
    assert!(
        e.to_string().contains("entry 1 (field 2 of its message)"),
        "{e}"
    );
}

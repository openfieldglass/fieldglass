//! A GRIB2 message that carries several fields (#1840).
//!
//! WMO FM 92 code form, Note 4: sections 2 to 7, 3 to 7 or 4 to 7 may repeat
//! before the end section, each repeat a further field, and a section a repeat
//! leaves out stays in effect. The reader lists one entry per field. The
//! fixtures are built by `tools/build_grib2_multi_field_fixtures.py` (provenance
//! in `tests/fixtures/NOTICE.md`), and their `*_expected.json` values are the
//! pinned eccodes 2.34.1 CLI's, field by field. `eccodes_reference.rs` also
//! holds every field's metadata and value block to its snapshot.

use fieldglass_core::testing::OneRange;
use fieldglass_grib2::{ByteRange, Grib2Reader, MessagePrefix, RasterOptions};

fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(format!("tests/fixtures/{name}")).expect("fixture")
}

/// Every field's values as the oracle states them.
fn oracle(name: &str) -> Vec<Vec<Option<f64>>> {
    let text = std::fs::read_to_string(format!("tests/fixtures/{name}")).expect("oracle");
    let json: serde_json::Value = serde_json::from_str(&text).expect("oracle parses");
    json["fields"]
        .as_array()
        .expect("fields")
        .iter()
        .map(|f| {
            f.as_array()
                .expect("a field's values")
                .iter()
                .map(serde_json::Value::as_f64)
                .collect()
        })
        .collect()
}

/// `got` and `want` mask the same points and agree on the rest to the
/// precision `grib_get_data` prints.
fn assert_values(what: &str, got: &[Option<f64>], want: &[Option<f64>]) {
    assert_eq!(got.len(), want.len(), "{what}: value count");
    for (i, (g, w)) in got.iter().zip(want).enumerate() {
        match (g, w) {
            (Some(g), Some(w)) => assert!(
                (g - w).abs() <= 1e-6 * w.abs().max(1.0),
                "{what}[{i}]: {g} against eccodes' {w}"
            ),
            (None, None) => {}
            _ => panic!("{what}[{i}]: {g:?} against eccodes' {w:?}"),
        }
    }
}

/// `(discipline, category, number)` of entry `i`.
fn parameter(reader: &Grib2Reader, i: usize) -> (u8, u8, u8) {
    let m = &reader.messages()[i];
    let c = m.pds().common().expect("template 4.0");
    (m.is().discipline, c.parameter_category, c.parameter_number)
}

/// The sections of the message at the start of `bytes`: `(offset, number,
/// length)`, up to the end section.
fn sections(bytes: &[u8]) -> Vec<(usize, u8, usize)> {
    let mut out = Vec::new();
    let mut pos = 16;
    while &bytes[pos..pos + 4] != b"7777" {
        let len = u32::from_be_bytes(bytes[pos..pos + 4].try_into().unwrap()) as usize;
        out.push((pos, bytes[pos + 4], len));
        pos += len;
    }
    out
}

/// `bytes` with the §0 total length set to what they hold.
fn with_total_length(mut bytes: Vec<u8>) -> Vec<u8> {
    let total = bytes.len() as u64;
    bytes[8..16].copy_from_slice(&total.to_be_bytes());
    bytes
}

/// Repeated sections 4 to 7: two entries, U then V, sharing one offset, one
/// §0 and one grid, each decoding to eccodes' values for that field.
#[test]
fn a_repeat_of_sections_4_to_7_is_a_second_entry() {
    let bytes = fixture("multi_field_repeat_4_7.grib2");
    let reader = Grib2Reader::from_bytes(bytes.clone()).expect("scan");
    assert_eq!(reader.message_count(), 2);
    let fields: Vec<_> = reader
        .messages()
        .iter()
        .map(|m| (m.message_index(), m.field_in_message(), m.byte_offset()))
        .collect();
    assert_eq!(fields, [(0, 1, 0), (1, 2, 0)]);
    // One message: §0 states its whole length, and both fields share it.
    for m in reader.messages() {
        assert_eq!(m.is().total_length, bytes.len() as u64);
        assert_eq!(m.gds().dimensions(), Some((4, 3)));
    }
    assert_eq!(parameter(&reader, 0), (0, 2, 2), "U first");
    assert_eq!(parameter(&reader, 1), (0, 2, 3), "V second");
    // The second field's sections, not the first's again.
    assert!(reader.messages()[1].ds_range().start > reader.messages()[0].ds_range().start);
    let want = oracle("multi_field_repeat_4_7_expected.json");
    for (i, want) in want.iter().enumerate() {
        let got = reader.decode_message_values(i).expect("decode");
        assert_values(&format!("field {}", i + 1), &got, want);
    }
}

/// Repeated sections 3 to 7 change the grid for the field after them, and a
/// repeat of 2 to 7 brings a local use section and a grid of its own. What a
/// repeat leaves out is the last one seen.
#[test]
fn a_repeat_from_section_3_or_2_brings_its_own_grid_and_local_use() {
    let reader = Grib2Reader::from_bytes(fixture("multi_field_repeat_3_7.grib2")).expect("scan");
    assert_eq!(reader.message_count(), 3);
    let dims: Vec<_> = reader
        .messages()
        .iter()
        .map(|m| m.gds().dimensions())
        .collect();
    assert_eq!(dims, [Some((4, 3)), Some((5, 2)), Some((4, 3))]);
    let lus: Vec<_> = reader
        .messages()
        .iter()
        .map(|m| m.lus_range().is_some())
        .collect();
    assert_eq!(lus, [false, false, true], "§2 arrives with the third field");
    let numbers: Vec<_> = reader
        .messages()
        .iter()
        .map(|m| m.field_in_message())
        .collect();
    assert_eq!(numbers, [1, 2, 3]);
    assert_eq!(parameter(&reader, 1), (0, 1, 1));
    let want = oracle("multi_field_repeat_3_7_expected.json");
    for (i, want) in want.iter().enumerate() {
        let got = reader.decode_message_values(i).expect("decode");
        assert_values(&format!("field {}", i + 1), &got, want);
        // The raster agrees with the grid the field inherited.
        let raster = reader.decode_message_raster(i).expect("raster");
        assert_eq!(raster.len(), want.len());
    }
}

/// §6 indicator 254 applies the bitmap defined earlier in the message, and a
/// 255 after it applies none: eccodes agrees on both.
#[test]
fn a_bitmap_of_254_reuses_the_one_defined_before_it() {
    let reader = Grib2Reader::from_bytes(fixture("multi_field_bitmap_254.grib2")).expect("scan");
    assert_eq!(reader.message_count(), 3);
    // The reuse points at the first field's §6, which is what carries it.
    assert_eq!(
        reader.messages()[1].bms_range(),
        reader.messages()[0].bms_range()
    );
    assert_ne!(
        reader.messages()[2].bms_range(),
        reader.messages()[0].bms_range()
    );
    let want = oracle("multi_field_bitmap_254_expected.json");
    for (i, want) in want.iter().enumerate() {
        let got = reader.decode_message_values(i).expect("decode");
        assert_values(&format!("field {}", i + 1), &got, want);
    }
    let masked = |i: usize| {
        reader
            .decode_message_values(i)
            .unwrap()
            .iter()
            .filter(|v| v.is_none())
            .count()
    };
    assert_eq!((masked(0), masked(1), masked(2)), (3, 3, 0));
}

/// A 255 defines no bitmap, so a 254 after it reaches past it to the last one
/// that did (Code Table 6.0: "a bit map previously defined in the same GRIB
/// message"). eccodes 2.34.1 applies the 255 and fails, so the oracle is its
/// decode of each field's standalone message, recorded in NOTICE.md.
#[test]
fn a_bitmap_of_254_after_a_255_reaches_the_last_defined_bitmap() {
    let reader =
        Grib2Reader::from_bytes(fixture("multi_field_bitmap_254_after_none.grib2")).expect("scan");
    assert_eq!(reader.message_count(), 3);
    assert_eq!(
        reader.messages()[2].bms_range(),
        reader.messages()[0].bms_range()
    );
    let want = oracle("multi_field_bitmap_254_after_none_expected.json");
    for (i, want) in want.iter().enumerate() {
        let got = reader.decode_message_values(i).expect("decode");
        assert_values(&format!("field {}", i + 1), &got, want);
    }
}

/// A 254 in a message's first field names a bitmap nothing defined: it keeps
/// its own §6, and the decode refuses it rather than guessing.
#[test]
fn a_bitmap_of_254_with_nothing_before_it_is_refused() {
    let bytes = fixture("multi_field_bitmap_254.grib2");
    let secs = sections(&bytes);
    // The second field alone, with the first field's §1 and §3: its §6 is 254.
    let pick = |n: usize| &bytes[secs[n].0..secs[n].0 + secs[n].2];
    let mut one = bytes[..16].to_vec();
    for n in [0, 1, 6, 7, 8, 9] {
        one.extend_from_slice(pick(n));
    }
    one.extend_from_slice(b"7777");
    let one = with_total_length(one);
    let reader = Grib2Reader::from_bytes(one).expect("a 254 is scanned, not refused");
    assert_eq!(reader.message_count(), 1);
    let e = reader
        .decode_message_values(0)
        .expect_err("nothing to reuse");
    assert!(e.to_string().contains("254"), "{e}");
}

/// A bitmap applies only to a grid of its own size: a 254 after a repeat of
/// §3 that changes the point count has no earlier bitmap it can mean, so it
/// keeps its own §6 and the decode refuses it, rather than masking ten points
/// with a twelve-point bitmap.
#[test]
fn a_bitmap_of_254_on_a_grid_of_another_size_is_refused() {
    let bitmap = fixture("multi_field_bitmap_254.grib2");
    let grids = fixture("multi_field_repeat_3_7.grib2");
    let (bs, gs) = (sections(&bitmap), sections(&grids));
    let pick = |bytes: &[u8], s: (usize, u8, usize)| bytes[s.0..s.0 + s.2].to_vec();
    // The bitmap fixture's first field (4×3, with a bitmap), then the grid
    // fixture's second (5×2) as a 3-to-7 repeat whose §6 says 254.
    let mut message = bitmap[..16].to_vec();
    for &s in &bs[..6] {
        message.extend(pick(&bitmap, s));
    }
    assert_eq!(bs[4].1, 6);
    for n in [6, 7, 8] {
        message.extend(pick(&grids, gs[n]));
    }
    message.extend([0, 0, 0, 6, 6, 254]);
    message.extend(pick(&grids, gs[10]));
    message.extend(b"7777");
    let reader = Grib2Reader::from_bytes(with_total_length(message)).expect("scan");
    assert_eq!(reader.message_count(), 2);
    assert_eq!(reader.messages()[1].gds().dimensions(), Some((5, 2)));
    assert_ne!(
        reader.messages()[1].bms_range(),
        reader.messages()[0].bms_range()
    );
    let e = reader
        .decode_message_values(1)
        .expect_err("no bitmap of this size");
    assert!(e.to_string().contains("254"), "{e}");
    assert_eq!(e.location().and_then(|l| l.field_in_message), Some(2));
}

/// A repeat cut short by the end section is refused, not half-read: the
/// message is the first field of `multi_field_repeat_4_7.grib2`, then the
/// second field's §4 and §5, then `7777`. eccodes 2.34.1 refuses the same
/// bytes ("No final 7777 in message"), which the fixture builder prints.
#[test]
fn a_repeat_cut_short_before_the_end_section_is_refused() {
    let bytes = fixture("multi_field_repeat_4_7.grib2");
    let secs = sections(&bytes);
    let numbers: Vec<u8> = secs.iter().map(|s| s.1).collect();
    assert_eq!(numbers, [1, 3, 4, 5, 6, 7, 4, 5, 6, 7]);
    // Through the second field's §5, then the end section.
    let cut = secs[7].0 + secs[7].2;
    let mut short = bytes[..cut].to_vec();
    short.extend_from_slice(b"7777");
    let short = with_total_length(short);

    let e = Grib2Reader::from_bytes(short.clone()).expect_err("cut short");
    let text = e.to_string();
    assert!(text.contains("cut short"), "{text}");
    let at = e.location().expect("located");
    assert_eq!(at.message_index, Some(1), "the second field's entry");
    assert_eq!(at.field_in_message, Some(2), "{at}");
    assert!(
        at.to_string().contains("entry 1 (field 2 of its message)"),
        "{at}"
    );

    // Read straight from its offset, as a sidecar's range is, it is refused
    // the same way.
    assert!(Grib2Reader::from_message_at(short.clone(), 0).is_err());

    // Cut inside a repeat's sections rather than between them: still refused.
    for cut in [secs[6].0 + 10, secs[8].0, secs[9].0 + 3] {
        let mut short = bytes[..cut].to_vec();
        short.extend_from_slice(b"7777");
        assert!(
            Grib2Reader::from_bytes(with_total_length(short)).is_err(),
            "cut at {cut}"
        );
    }
}

/// After a field's §7 only §2, §3, §4 or the end section may follow. Anything
/// else is refused, naming the field it would have begun.
#[test]
fn a_repeat_that_begins_at_another_section_is_refused() {
    let mut bytes = fixture("multi_field_repeat_4_7.grib2");
    let secs = sections(&bytes);
    // The second field's §4 renumbered 5.
    bytes[secs[6].0 + 4] = 5;
    let e = Grib2Reader::from_bytes(bytes).expect_err("§5 cannot begin a field");
    assert!(e.to_string().contains("begin field 2"), "{e}");
    assert_eq!(e.location().and_then(|l| l.field_in_message), Some(2));
}

/// A decode error in a field of a multi-field message names that field: its
/// entry, and which field of the message it is (#1072, #1840).
#[test]
fn a_decode_error_in_a_later_field_names_the_field() {
    let mut bytes = fixture("multi_field_repeat_4_7.grib2");
    let secs = sections(&bytes);
    // The second field's §7, the message's last section, loses its last two
    // bytes and declares the shorter length, so the scan still walks both
    // fields but the packing has too little data to unpack.
    let (ds, _, len) = secs[9];
    let short = (len - 2) as u32;
    bytes[ds..ds + 4].copy_from_slice(&short.to_be_bytes());
    bytes.remove(ds + len - 1);
    bytes.remove(ds + len - 2);
    let bytes = with_total_length(bytes);
    let reader = Grib2Reader::from_bytes(bytes).expect("scan");
    reader
        .decode_message_values(0)
        .expect("the first field is whole");
    let e = reader.decode_message_values(1).expect_err("short data");
    let at = e.location().expect("located");
    assert_eq!(at.message_index, Some(1));
    assert_eq!(at.field_in_message, Some(2));
    assert_eq!(at.section, Some(7));

    // A message of one field names no field.
    let single = Grib2Reader::from_bytes(fixture("regular_latlon_surface.grib2")).unwrap();
    assert_eq!(single.messages()[0].field_in_message(), 1);
}

/// A host holding one message's bytes picks field k: `from_message_at` lists
/// every field of it, entry `k - 1` is wgrib2's `N.k`, and each decodes to
/// what the whole-file reader decodes.
#[test]
fn a_host_holding_one_message_picks_its_field() {
    let mut file = fixture("regular_latlon_surface.grib2");
    let at = file.len() as u64;
    let message = fixture("multi_field_repeat_4_7.grib2");
    file.extend_from_slice(&message);
    let whole = Grib2Reader::from_bytes(file.clone()).expect("scan");
    assert_eq!(
        whole.message_count(),
        3,
        "one single-field message, then two fields"
    );
    assert_eq!(
        whole
            .messages()
            .iter()
            .map(|m| m.field_in_message())
            .collect::<Vec<_>>(),
        [1, 1, 2]
    );

    // Any read outside the message's range fails.
    let source = OneRange::new(&file, ByteRange::new(at, message.len() as u64));
    let one = Grib2Reader::from_message_at(&source, at).expect("one message");
    assert_eq!(one.message_count(), 2);
    for (k, m) in one.messages().iter().enumerate() {
        assert_eq!(m.message_index(), k);
        assert_eq!(m.field_in_message() as usize, k + 1);
        assert_eq!(
            m.byte_offset(),
            at,
            "the file's offset, as the sidecar gave it"
        );
        assert_eq!(
            one.decode_message_values(k).unwrap(),
            whole.decode_message_values(k + 1).unwrap()
        );
    }
}

/// The issue's reproduction, on the committed copy of it: RAP `awp130pgrb`
/// f06, sidecar lines `178.1` UGRD and `178.2` VGRD at 925 mb, one message.
/// Two entries, U then V; eccodes' values for both are in the fixture's
/// snapshot, which `eccodes_reference.rs` compares.
#[test]
fn a_real_rap_wind_message_is_two_entries() {
    let reader = Grib2Reader::from_bytes(fixture("rap_multi_field_uv_925mb.grib2")).expect("scan");
    assert_eq!(reader.message_count(), 2);
    assert_eq!(parameter(&reader, 0), (0, 2, 2), "178.1 UGRD");
    assert_eq!(parameter(&reader, 1), (0, 2, 3), "178.2 VGRD");
    for (i, m) in reader.messages().iter().enumerate() {
        assert_eq!(m.field_in_message() as usize, i + 1);
        let surface = &m.pds().common().unwrap().first_surface;
        assert_eq!(
            (surface.surface_type, surface.scaled_value),
            (100, Some(92_500)),
            "925 hPa, stated in Pa"
        );
        assert_eq!(reader.decode_message_values(i).unwrap().len(), 451 * 337);
    }
    // Two distinct fields, not the first decoded twice.
    assert_ne!(
        reader.decode_message_values(0).unwrap(),
        reader.decode_message_values(1).unwrap()
    );
}

/// A prefix of a multi-field message is its first field, and a whole one
/// draws its first field as `decode_message_raster_with` does.
#[test]
fn a_prefix_of_a_multi_field_message_is_its_first_field() {
    let bytes = fixture("rap_multi_field_uv_925mb.grib2");
    let whole = MessagePrefix::parse(bytes.clone()).expect("whole");
    assert_eq!(whole.message().field_in_message(), 1);
    let reader = Grib2Reader::from_bytes(bytes.clone()).unwrap();
    let options = RasterOptions::new(2);
    assert_eq!(
        whole.decode_display(options).unwrap().display_values(),
        reader
            .decode_message_raster_with(0, options)
            .unwrap()
            .display_values()
    );
    // Cut inside the first field's §7: still that field, coarse.
    let ds = reader.messages()[0].ds_range();
    let part =
        MessagePrefix::parse(bytes[..(ds.start + ds.len / 2) as usize].to_vec()).expect("prefix");
    assert_eq!(part.message().field_in_message(), 1);
    assert!(part.decode_display(options).is_ok());
}

//! Smoke tests for malformed / out-of-spec inputs. The reader must surface
//! a structured `FieldglassError::Parse` (or return zero messages) for
//! these — never panic and never silently misinterpret garbage as valid
//! data.
//!
//! These cover the failure modes most likely to arrive over the VS Code
//! `workspace.fs.readFile` API in the wild: truncated downloads, files of
//! the wrong format, files with `GRIB` substrings inside binary payloads,
//! empty buffers, and length-field mismatches.

use fieldglass_core::FieldglassError;
use fieldglass_grib1::Grib1Reader;

const FIXTURE: &[u8] = include_bytes!("fixtures/cmc_wind_300_2010052400_p012.grib");

#[test]
fn empty_buffer_yields_zero_messages() {
    let reader = Grib1Reader::from_bytes(Vec::new()).expect("empty buffer parses");
    assert_eq!(reader.message_count(), 0);
}

#[test]
fn buffer_too_short_for_indicator_yields_zero_messages() {
    // Anything under 8 bytes can't be a complete IS — the scanner should
    // return cleanly with no messages rather than out-of-bounds-indexing.
    let reader = Grib1Reader::from_bytes(b"GR".to_vec()).expect("short buffer parses");
    assert_eq!(reader.message_count(), 0);

    let reader = Grib1Reader::from_bytes(b"GRIB".to_vec()).expect("4-byte buffer parses");
    assert_eq!(reader.message_count(), 0);
}

#[test]
fn buffer_with_no_grib_marker_yields_zero_messages() {
    let buf = b"this is just some random bytes, not GRIB at all".to_vec();
    let reader = Grib1Reader::from_bytes(buf).expect("non-grib bytes parse");
    assert_eq!(reader.message_count(), 0);
}

#[test]
fn grib_substring_inside_payload_does_not_misparse() {
    // A buffer that contains the literal "GRIB" substring but not as a real
    // message header. The scanner must skip past it without crashing or
    // claiming a phantom message.
    let mut buf = Vec::new();
    buf.extend_from_slice(b"some prefix GRIB but not a real message header padding");
    let reader = Grib1Reader::from_bytes(buf).expect("buffer with GRIB substring parses");
    assert_eq!(reader.message_count(), 0);
}

#[test]
fn truncated_message_returns_parse_error() {
    // Take a real message and lop off the trailing half so the IS-declared
    // total length runs past the end of the buffer.
    let mut buf = FIXTURE.to_vec();
    buf.truncate(FIXTURE.len() / 2);

    let Err(err) = Grib1Reader::from_bytes(buf) else {
        panic!("truncated buffer must error");
    };
    assert!(
        matches!(err.kind(), FieldglassError::Parse(_)),
        "expected FieldglassError::Parse, got {err:?}"
    );
}

#[test]
fn missing_7777_trailer_returns_parse_error() {
    // Replace the last 4 bytes of a real message with garbage so the End
    // Section validator trips.
    let mut buf = FIXTURE.to_vec();
    let len = buf.len();
    buf[len - 4..].copy_from_slice(b"AAAA");

    let Err(err) = Grib1Reader::from_bytes(buf) else {
        panic!("trailer-corrupt buffer must error");
    };
    let FieldglassError::Parse(msg) = err.kind() else {
        panic!("expected Parse error");
    };
    assert!(
        msg.contains("7777"),
        "error should mention the 7777 marker, got: {msg}"
    );
}

#[test]
fn wrong_grib_edition_byte_skips_message() {
    // The fixture is GRIB edition 1. Patch byte 7 (the edition octet) to a
    // value the GRIB1 reader doesn't handle. The scanner is supposed to
    // skip non-edition-1 messages forward by one byte rather than panic.
    let mut buf = FIXTURE.to_vec();
    buf[7] = 2; // pretend it's GRIB2
    let reader = Grib1Reader::from_bytes(buf).expect("non-edition-1 buffer parses cleanly");
    assert_eq!(
        reader.message_count(),
        0,
        "GRIB1 reader should ignore edition-2 messages"
    );
}

/// Out-of-spec GDS regression: a header that declares `ni = nj = 65535`
/// (~4.3B points) must be rejected by `decode_message_values` before the
/// allocation runs.
#[test]
fn oversized_grid_dimensions_rejected_by_cap() {
    let mut buf = FIXTURE.to_vec();
    // GDS starts at IS (8 bytes) + PDS section_len (3-byte big-endian at PDS
    // offset 0). ni and nj are u16-BE at GDS offsets 6 and 8 (lat/lon and
    // gaussian grids share this layout — see gds::parse_latlon).
    let pds_len = u32::from_be_bytes([0, buf[8], buf[9], buf[10]]) as usize;
    let gds_off = 8 + pds_len;
    buf[gds_off + 6..gds_off + 8].copy_from_slice(&0xFFFFu16.to_be_bytes());
    buf[gds_off + 8..gds_off + 10].copy_from_slice(&0xFFFFu16.to_be_bytes());

    let reader = Grib1Reader::from_bytes(buf.clone()).expect("scan still succeeds");
    let err = reader
        .decode_message_values(0)
        .expect_err("oversized dimensions must error");
    // The fixture's BDS holds 12,825 16-bit values, far fewer than the grid
    // now states, so it is damaged, which is found before the cap (#2556).
    let FieldglassError::Parse(msg) = err.kind() else {
        panic!("expected Parse error, got {err:?}");
    };
    assert_eq!(msg, "BDS holds 12825 values but 4294836225 are required");

    // As a constant field, nothing in it disagrees with the grid, which is
    // then past the cap: the reader's limit.
    let bds_off = gds_off
        + u32::from_be_bytes([0, buf[gds_off], buf[gds_off + 1], buf[gds_off + 2]]) as usize;
    buf[bds_off + 10] = 0;
    let err = Grib1Reader::from_bytes(buf)
        .expect("scan still succeeds")
        .decode_message_values(0)
        .expect_err("past the cap");
    let FieldglassError::UnsupportedSection(msg) = err.kind() else {
        panic!("expected the reader's limit, got {err:?}");
    };
    assert!(
        msg.contains("the grid 65535×65535 has 4294836225 points, more than the 67108864"),
        "error should mention the grid-points cap, got: {msg}"
    );
}

/// Scanner regression (found by the `decode` fuzz target): an Indicator
/// Section that declares a total length shorter than its own 8 bytes
/// previously underflowed `msg_end - 4` in the trailing-`7777` check.
#[test]
fn implausible_total_length_returns_parse_error() {
    // total_length = 0 (octets 5–7), edition 1 (octet 8).
    let buf = b"GRIB\x00\x00\x00\x01".to_vec();
    let Err(err) = Grib1Reader::from_bytes(buf) else {
        panic!("implausible total length must error, not panic");
    };
    assert!(
        matches!(err.kind(), FieldglassError::Parse(_)),
        "expected Parse error, got {err:?}"
    );
}

/// Build a minimal 38-byte GRIB1 message whose PDS sets `flag` (the GDS/BMS
/// present bits) but whose declared length leaves only 2 bytes after the PDS
/// — fewer than the 3-byte length field a following GDS or BMS opens with.
fn message_with_truncated_trailing_section(flag: u8) -> Vec<u8> {
    let total_length = 38u8;
    let mut buf = vec![0u8; total_length as usize];
    buf[0..4].copy_from_slice(b"GRIB");
    buf[4..7].copy_from_slice(&[0, 0, total_length]); // IS total length
    buf[7] = 1; // GRIB edition 1
    buf[8..11].copy_from_slice(&[0, 0, 28]); // PDS section_len = WMO minimum 28
    buf[15] = flag; // PDS flag octet (GDS/BMS present bits)
    buf[34..38].copy_from_slice(b"7777"); // End Section at msg_end - 4
    buf
}

/// Scanner regression (found by the `decode` fuzz target): when the GDS-present
/// flag is set but the message ends mid-length-field, reading the 3-byte GDS
/// length previously indexed out of bounds.
#[test]
fn truncated_gds_length_field_returns_parse_error() {
    let buf = message_with_truncated_trailing_section(0x80); // has_gds
    let Err(err) = Grib1Reader::from_bytes(buf) else {
        panic!("truncated GDS length field must error, not panic");
    };
    assert!(
        matches!(err.kind(), FieldglassError::Parse(_)),
        "expected Parse error, got {err:?}"
    );
}

/// Same regression for the Bit Map Section, whose length field is read the
/// same way immediately after the GDS.
#[test]
fn truncated_bms_length_field_returns_parse_error() {
    let buf = message_with_truncated_trailing_section(0x40); // has_bms
    let Err(err) = Grib1Reader::from_bytes(buf) else {
        panic!("truncated BMS length field must error, not panic");
    };
    assert!(
        matches!(err.kind(), FieldglassError::Parse(_)),
        "expected Parse error, got {err:?}"
    );
}

#[test]
fn decode_grid_for_out_of_range_index_returns_error() {
    let reader = Grib1Reader::from_bytes(FIXTURE.to_vec()).expect("fixture parses");
    let err = reader
        .decode_message_values(99)
        .expect_err("out-of-range index must error");
    // The context, not just the variant (#554): a host reporting "message 99
    // of 1" needs both numbers, and reading them out of the Display string was
    // the thing this variant exists to stop.
    let FieldglassError::OutOfRange { index, bound } = err else {
        panic!("expected FieldglassError::OutOfRange, got {err:?}");
    };
    assert_eq!(index, 99, "the index the caller asked for");
    assert_eq!(
        bound,
        reader.messages().len(),
        "the bound is what the file actually holds"
    );
}

/// The grid cap is core's field cap, to the point.
///
/// This reader's 64 Mi was the *right* number and GRIB2's `200_000_000` claimed
/// in a doc comment to match it, so a field between 67 M and 200 M points was
/// accepted by one edition and refused by the other (#707). Both now name
/// `fieldglass_core::MAX_FIELD_POINTS`, and what is checked is both the constant
/// and the number the refusal prints, since a caller reads the message.
///
/// A field of exactly the cap is not refused, and one of a point more is:
/// `crates/fieldglass/tests/grid_point_limit.rs` runs both through a session,
/// on a field whose 40-bit packing is refused before a value is filled in
/// (#2556). Here a reduced grid of uniform rows, but for one a point wider,
/// stores one point over the cap from a 4 KB `PL` list. Its rows widen to the
/// widest, and that raster is what the cap measures and the refusal names.
#[test]
fn the_grid_cap_is_the_core_field_cap_to_the_point() {
    const CAP: usize = fieldglass_core::MAX_FIELD_POINTS;
    assert_eq!(
        fieldglass_grib1::MAX_GRID_POINTS,
        CAP,
        "this crate's public cap must be core's, not a second copy of the number"
    );
    // 32768 × 2048 = 67,108,864 = the cap exactly; one more point is one over.
    const WIDTH: u16 = 32_768;
    const ROWS: usize = 2_048;
    assert_eq!(
        WIDTH as usize * ROWS,
        CAP,
        "the fixture must sit on the cap"
    );

    let mut widths = vec![WIDTH; ROWS - 1];
    widths.push(WIDTH + 1);
    let reader = Grib1Reader::from_bytes(splice_reduced_gds(REDUCED_GG, &widths))
        .expect("the framing is well-formed");
    let err = reader
        .decode_message_values(0)
        .expect_err("past the cap must be refused, not allocated");
    let msg = err.to_string();
    // The widest row, one point wider, widens every row: 32,769 × 2,048.
    assert!(
        msg.contains(&(32_769 * ROWS).to_string()) && msg.contains(&CAP.to_string()),
        "the refusal must name the count and the cap: {msg}"
    );
}

/// A reduced grid's stored field and the raster it expands into are two
/// different sizes, and it is the raster a consumer allocates (#503).
///
/// The cap in front of the decode has always measured `sum(PL)`, which stays
/// small here: 4,000 rows of one point each plus one row of 65,535, a
/// 69,535-point field. But every row widens to the widest one, so the raster is
/// 65,535 × 4,001 ≈ 262 million points — past the cap — from a file of 8 KB.
/// Without the raster check the reader would hand that field to
/// `expand_reduced_to_regular`, which would ask for ~4 GiB.
///
/// GRIB2 carries the same guard and the same test; this is the older of the two
/// paths, and the one that had gone without it since reduced grids landed (#47).
#[test]
fn a_reduced_grid_whose_raster_exceeds_the_cap_is_refused_before_expansion() {
    const ROWS: u32 = 4001;
    const WIDEST: u16 = 65_535;

    let widths: Vec<u16> = std::iter::repeat_n(1u16, ROWS as usize - 1)
        .chain(std::iter::once(WIDEST))
        .collect();
    let stored: usize = widths.iter().map(|&w| w as usize).sum();
    assert!(
        stored < fieldglass_grib1::MAX_GRID_POINTS,
        "the stored field must pass the sum(PL) cap, or this proves nothing"
    );

    let reader = Grib1Reader::from_bytes(splice_reduced_gds(REDUCED_GG, &widths))
        .expect("the framing is well-formed");
    let gds = reader.messages()[0].gds().expect("a GDS");
    assert_eq!(
        gds.points_per_row().map(<[u32]>::len),
        Some(ROWS as usize),
        "the hostile PL list is read as a PL list",
    );
    assert_eq!(gds.dimensions(), Some((WIDEST as u32, ROWS)));

    let err = reader
        .decode_message_values(0)
        .expect_err("an over-cap raster must error, not allocate");
    // A limit of this reader, not damage (#2556).
    let FieldglassError::UnsupportedSection(msg) = err.kind() else {
        panic!("expected the reader's limit, got {err:?}");
    };
    assert!(
        msg.contains(
            "the raster a reduced grid of 4001 rows expands to, 65535×4001, has \
             262205535 points"
        ),
        "the error should name the raster, got: {msg}"
    );
}

const REDUCED_GG: &[u8] = include_bytes!("fixtures/reduced_gg_n32.grib1");

/// Rewrite `message`'s GDS `Nj` and `PL` list in place, keeping every other
/// section, so the result scans like the fixture it came from. GRIB1 sections
/// are `<length: u24><body>`; the GDS is the one after the PDS when the PDS's
/// section-2 flag is set, which it is for this fixture.
fn splice_reduced_gds(message: &[u8], widths: &[u16]) -> Vec<u8> {
    let u24 = |v: usize| [(v >> 16) as u8, (v >> 8) as u8, v as u8];
    let len_at = |b: &[u8], at: usize| {
        ((b[at] as usize) << 16) | ((b[at + 1] as usize) << 8) | b[at + 2] as usize
    };

    // §0 "GRIB" + total length (3) + edition (1); §1 PDS follows.
    let pds_start = 8;
    let pds_len = len_at(message, pds_start);
    let gds_start = pds_start + pds_len;
    let gds_len = len_at(message, gds_start);
    let gds = &message[gds_start..gds_start + gds_len];

    // The `PL` list sits at `pvlLocation` (octet 5, 1-based) past `NV` vertical
    // coordinate words; the fixture has none, so the list simply starts there.
    let pl_start = (gds[4] as usize).saturating_sub(1) + (gds[3] as usize) * 4;
    let mut new_gds = gds[..pl_start].to_vec();
    // Nj lives at GDS octets 9-10 (0-based 8..10) for a Gaussian grid.
    new_gds[8..10].copy_from_slice(&(widths.len() as u16).to_be_bytes());
    for &w in widths {
        new_gds.extend_from_slice(&w.to_be_bytes());
    }
    let new_len = new_gds.len();
    new_gds[0..3].copy_from_slice(&u24(new_len));

    let mut out = message[..gds_start].to_vec();
    out.extend_from_slice(&new_gds);
    out.extend_from_slice(&message[gds_start + gds_len..]);
    let total = out.len();
    out[4..7].copy_from_slice(&u24(total));
    out
}

const SPECTRAL: &[u8] = include_bytes!("fixtures/spectral_simple_t63.grib1");

/// Rebuild the T63 spectral fixture with a declared truncation of `t` and a
/// zero bit-width, with the BDS cut down to its own headers.
///
/// The zero bit-width is the point. `spectral_simple` reads every coefficient
/// but `(0, 0)` out of the BDS, so a declared truncation is normally bounded by
/// the bits actually present — except at width zero, which is the legal
/// constant-field encoding and needs no bits at all. The declared `J` is then
/// the only thing sizing the output array (#631).
fn hostile_spectral(t: u16) -> Vec<u8> {
    spectral_message(SPECTRAL, t, 0, 1)
}

const SPECTRAL_COMPLEX: &[u8] = include_bytes!("fixtures/spectral_complex_t63.grib1");

/// `fixture`, a spectral message, with a declared truncation of `t`, its BDS
/// packing at `bits` bits a value and cut to its own headers and then `data`
/// octets of zeros. [`hostile_spectral`] is the simple fixture at zero bits
/// with the one pad octet it carries.
fn spectral_message(fixture: &[u8], t: u16, bits: u8, data: usize) -> Vec<u8> {
    let u24 = |v: usize| [(v >> 16) as u8, (v >> 8) as u8, v as u8];
    let len_at = |b: &[u8], at: usize| {
        ((b[at] as usize) << 16) | ((b[at + 1] as usize) << 8) | b[at + 2] as usize
    };

    // §0 "GRIB" + total length (3) + edition (1); §1 PDS, then the GDS (this
    // fixture sets the section-2 flag and carries no bitmap), then the BDS.
    let pds_start = 8;
    let gds_start = pds_start + len_at(fixture, pds_start);
    let bds_start = gds_start + len_at(fixture, gds_start);

    // BDS octets 1-11 plus the 4-byte IBM float holding the real part of
    // (0, 0) (simple), or the Laplacian P and JS, KS, MS (complex), then
    // the data.
    let complex = fixture[bds_start + 3] & 0x40 != 0;
    let header = if complex { 18 } else { 15 };
    let bds_len = header + data;
    let mut out = fixture[..bds_start].to_vec();
    let mut bds = fixture[bds_start..bds_start + header].to_vec();
    bds.resize(bds_len, 0);
    bds[0..3].copy_from_slice(&u24(bds_len));
    bds[10] = bits; // bitsPerValue; 0 is the constant-field path
    out.extend_from_slice(&bds);
    out.extend_from_slice(b"7777");

    // GDS octets 7-8, 9-10, 11-12 are J, K and M for representation type 50.
    for at in [gds_start + 6, gds_start + 8, gds_start + 10] {
        out[at..at + 2].copy_from_slice(&t.to_be_bytes());
    }
    let total = out.len();
    out[4..7].copy_from_slice(&u24(total));
    out
}

#[test]
fn a_spectral_truncation_past_the_cap_is_refused_rather_than_allocated() {
    // 10000 was inside the old ceiling. At eight bytes a value this sized a
    // 763 MB `Vec` from a 112-byte message — a 7,145,000× amplification, and
    // at `J = 65535` it was 34 GB, which aborts a 32-bit host outright.
    let bytes = hostile_spectral(10_000);
    assert!(
        bytes.len() < 200,
        "the hostile message is {} bytes",
        bytes.len()
    );

    let reader = Grib1Reader::from_bytes(bytes).expect("the message still scans");
    let Err(err) = reader.decode_spectral_message(0) else {
        panic!("a truncation past the cap must be refused");
    };
    // A limit of this reader, not damage: GRIB1 states `J` in 16 bits, and
    // the BDS holds what this one states (#2607).
    assert!(
        matches!(err.kind(), FieldglassError::UnsupportedSection(m)
            if m == "spectral truncation T10000 has 100030002 coefficient values, more \
                     than the 67133442 of T8192, the finest this reader decodes. The file \
                     may be fine, or it may be damaged."),
        "{err:?}"
    );
}

/// The refusal of the first spectral message of `bytes`, and whether it is
/// damage (`Parse`) rather than the reader's limit (`UnsupportedSection`).
fn spectral_refusal(bytes: Vec<u8>) -> (bool, String) {
    let reader = Grib1Reader::from_bytes(bytes).expect("the message still scans");
    let err = reader.decode_spectral_message(0).expect_err("refused");
    match err.kind() {
        FieldglassError::Parse(m) => (true, m.clone()),
        FieldglassError::UnsupportedSection(m) => (false, m.clone()),
        other => panic!("neither damage nor a limit: {other:?}"),
    }
}

/// Past T8192, a spectral message whose BDS holds the coefficients its
/// truncation states is the reader's limit, and one whose BDS does not is
/// damage, found first (#2607). T10000 states 100,030,002 values; packed one
/// bit each after the (0, 0) real part, they take 100,030,001 bits, 12,503,751
/// octets. In complex packing the fixture's KS = 20 block of 462 IBM floats,
/// 1,848 octets, comes first.
#[test]
fn a_spectral_truncation_past_the_cap_is_a_limit_unless_its_bds_is_short() {
    let held = 100_030_001_usize.div_ceil(8);
    for (case, bytes, damage) in [
        (
            "simple, one bit each, held",
            spectral_message(SPECTRAL, 10_000, 1, held),
            false,
        ),
        (
            "simple, one bit each, an octet short",
            spectral_message(SPECTRAL, 10_000, 1, held - 1),
            true,
        ),
        (
            "simple, the largest J, short",
            spectral_message(SPECTRAL, u16::MAX, 8, 2),
            true,
        ),
        (
            "complex, unpacked block held",
            spectral_message(SPECTRAL_COMPLEX, 10_000, 0, 1_848),
            false,
        ),
        (
            "complex, unpacked block an octet short",
            spectral_message(SPECTRAL_COMPLEX, 10_000, 0, 1_847),
            true,
        ),
        (
            "complex, packed bits short",
            spectral_message(SPECTRAL_COMPLEX, 10_000, 1, 1_848),
            true,
        ),
    ] {
        let (is_damage, words) = spectral_refusal(bytes);
        assert_eq!(is_damage, damage, "{case}: {words}");
        if damage {
            assert!(words.contains("needs"), "{case}: {words}");
        } else {
            assert!(
                words.ends_with("The file may be fine, or it may be damaged."),
                "{case}: {words}"
            );
        }
    }
    // Counted in full, not saturated: 65,536 · 65,537 − 1 values of 8 bits.
    let (_, words) = spectral_refusal(spectral_message(SPECTRAL, u16::MAX, 8, 2));
    assert!(
        words.contains(&format!("needs {} bits", (65_536_u64 * 65_537 - 1) * 8)),
        "{words}"
    );
}

/// The truncation cap is inclusive: a constant T8192 field passes it and
/// decodes all 67,133,442 values (537 MB); T8193 is the reader's limit.
#[test]
fn the_spectral_truncation_cap_is_inclusive() {
    let reader = Grib1Reader::from_bytes(hostile_spectral(8_192)).expect("scans");
    let coeffs = reader.decode_spectral_message(0).expect("at the cap");
    assert_eq!(
        coeffs.coefficients.len(),
        fieldglass_core::sht::MAX_COEFFICIENTS
    );
    drop(coeffs);
    let (damage, words) = spectral_refusal(hostile_spectral(8_193));
    assert!(!damage, "{words}");
    assert!(
        words.starts_with("spectral truncation T8193 has"),
        "{words}"
    );
}

#[test]
fn a_spectral_truncation_inside_the_cap_still_decodes_at_zero_bit_width() {
    // The control for the test above: the refusal must come from the ceiling,
    // not from the surgery. A constant-field spectral message is legal, and
    // T63 is what the fixture declares.
    let reader = Grib1Reader::from_bytes(hostile_spectral(63)).expect("scans");
    let coeffs = reader
        .decode_spectral_message(0)
        .expect("a constant-field spectral message decodes");
    assert_eq!(coeffs.coefficients.len(), 64 * 65);
}

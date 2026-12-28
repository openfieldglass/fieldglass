//! GRIB2 matrix-of-values packing (DRT 5.1, `grid_simple_matrix`), cross-checked
//! against eccodes.
//!
//! Template 5.1 is experimental; eccodes only handles the
//! `matrixBitmapsPresent = 0` case, where §7 is one simple-packed value per grid
//! point (NR/NC are descriptive §5 metadata) and the field decodes exactly like
//! template 5.0. That flat case is what this fixture pins, value-for-value
//! against eccodes' `grib_get_data`. The true per-point matrix
//! (`matrixBitmapsPresent = 1`, secondary bitmaps) is the eccodes-unsupported
//! variant and is rejected rather than mis-decoded. See
//! `tools/build_grib2_matrix_fixtures.py` and `tests/fixtures/NOTICE.md`.
//!
//! `MATRIX_FLAT` is laid out as WMO defines template 5.1, with the type of
//! original field values at octet 21; `MATRIX_ECCODES` is the same message as
//! eccodes writes it, without that octet (#2611, ADR-0025).

use fieldglass_core::ReaderAction;
use fieldglass_grib2::Grib2Reader;

const MATRIX_FLAT: &[u8] = include_bytes!("fixtures/matrix_simple_regular_latlon.grib2");
const MATRIX_ECCODES: &[u8] = include_bytes!("fixtures/matrix_simple_eccodes_layout.grib2");
const MATRIX_FLAT_REF: &str = include_str!("fixtures/matrix_simple_regular_latlon.eccodes.ref.txt");

fn eccodes_values() -> Vec<f64> {
    MATRIX_FLAT_REF
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| l.trim().parse().expect("reference value parses"))
        .collect()
}

#[test]
fn matrix_simple_section5_metadata() {
    let reader = Grib2Reader::from_bytes(MATRIX_FLAT.to_vec()).expect("parse");
    let msg = &reader.messages()[0];
    assert_eq!(msg.drs().template_number, 1, "§5 template 5.1");
    assert_eq!(msg.drs().template_name(), "grid_simple_matrix");
    let t = msg
        .drs()
        .matrix_simple()
        .expect("5.1 carries the matrix template");
    assert_eq!(t.original_field_type, Some(0), "octet 21, floating point");
    assert_eq!(t.matrix_bitmaps_present, 0);
    assert_eq!((t.nr, t.nc), (2, 3));
    assert_eq!(t.number_of_coded_values, 496);
    assert_eq!(t.bits_per_value, 12);
    assert!(reader.findings().is_empty(), "{:#?}", reader.findings());
}

/// The fixture is laid out as WMO's table gives template 5.1: a 36-octet §5,
/// octet 21 the type of original field values and octet 22 the matrix bit
/// map indicator, then the coded-value count at 23-26 and NR, NC at 27-30.
#[test]
fn matrix_simple_fixture_is_wmo_layout() {
    let s5 = 143;
    assert_eq!(MATRIX_FLAT[s5 + 4], 5);
    assert_eq!(&MATRIX_FLAT[s5..s5 + 4], &36u32.to_be_bytes());
    assert_eq!(MATRIX_FLAT[s5 + 20], 0, "octet 21: floating point");
    assert_eq!(MATRIX_FLAT[s5 + 21], 0, "octet 22: no matrix bit maps");
    assert_eq!(&MATRIX_FLAT[s5 + 22..s5 + 26], &496u32.to_be_bytes());
    assert_eq!(&MATRIX_FLAT[s5 + 26..s5 + 30], &[0, 2, 0, 3]);
}

/// A 35-octet §5, as eccodes writes template 5.1 without octet 21, fits
/// eccodes' layout and not WMO's, so it is read that way: the same template
/// as the WMO-layout file but for the type octet it lacks, the same values,
/// and one repair saying so.
#[test]
fn eccodes_layout_reads_as_eccodes_wrote_it_and_says_so() {
    let wmo = Grib2Reader::from_bytes(MATRIX_FLAT.to_vec()).expect("parse");
    let reader = Grib2Reader::from_bytes(MATRIX_ECCODES.to_vec()).expect("parse");
    let t = reader.messages()[0].drs().matrix_simple().expect("5.1");
    let want = wmo.messages()[0].drs().matrix_simple().expect("5.1");
    assert_eq!(t.original_field_type, None);
    assert_eq!(
        (
            t.matrix_bitmaps_present,
            t.number_of_coded_values,
            t.nr,
            t.nc
        ),
        (
            want.matrix_bitmaps_present,
            want.number_of_coded_values,
            want.nr,
            want.nc
        )
    );
    assert_eq!(
        reader.decode_message_values(0).expect("decodes"),
        wmo.decode_message_values(0).expect("decodes")
    );
    let found = reader.findings();
    let [f] = found.as_slice() else {
        panic!("{found:#?}");
    };
    assert_eq!(f.rule().id(), "grib2.section.length");
    assert_eq!(f.action(), ReaderAction::Repaired);
    assert_eq!(f.location().section, Some(5));
    assert_eq!(f.location().byte_offset, Some(143));
    assert_eq!(f.found(), Some("35 octets"));
    assert_eq!(f.expected(), Some("36 octets"));
    assert_eq!(f.used(), Some("eccodes' layout"));
    assert!(
        f.message().contains("this section of 35 octets"),
        "{}",
        f.message()
    );
}

/// The eccodes-layout file is one octet short of WMO's layout: a 35-octet §5
/// for NC1 = NC2 = 0, where WMO's needs 36, with the bit map indicator at
/// octet 21 and the count at 22-25.
#[test]
fn eccodes_layout_is_one_octet_short_of_wmo() {
    let s5 = 143;
    assert_eq!(&MATRIX_ECCODES[s5..s5 + 4], &35u32.to_be_bytes());
    assert_eq!(
        MATRIX_ECCODES[s5 + 20],
        0,
        "octet 21: eccodes' bit map indicator"
    );
    assert_eq!(&MATRIX_ECCODES[s5 + 21..s5 + 25], &496u32.to_be_bytes());
}

#[test]
fn matrix_simple_flat_decodes_matching_eccodes() {
    let reader = Grib2Reader::from_bytes(MATRIX_FLAT.to_vec()).expect("parse");
    // matrixBitmapsPresent = 0 → one value per grid point, so it decodes through
    // the ordinary scalar path and renders like any simple-packed field.
    let values = reader
        .decode_message_values(0)
        .expect("flat matrix decodes");
    let expected = eccodes_values();
    assert_eq!(values.len(), expected.len(), "one value per grid point");
    for (i, (got, want)) in values.iter().zip(&expected).enumerate() {
        let got = got.expect("no bitmap, so every point is present");
        assert!(
            (got - want).abs() <= 1e-4 * want.abs().max(1.0),
            "value {i}: got {got}, expected {want}",
        );
    }
}

/// `bytes` with its §5 (at 143, `old` octets long) replaced by `s5`, and the
/// §0 length fixed.
fn with_section_5(bytes: &[u8], old: usize, s5: &[u8]) -> Vec<u8> {
    let mut out = bytes[..143].to_vec();
    out.extend_from_slice(s5);
    out.extend_from_slice(&bytes[143 + old..]);
    let total = out.len() as u64;
    out[8..16].copy_from_slice(&total.to_be_bytes());
    out
}

/// A WMO §5 padded by three octets, whose first coordinate definition
/// (octet 31) is 1, is exactly as long as eccodes' layout of the same
/// octets says. Read that way its count is 1 coded value for 496 points, so
/// it is read as WMO's: no repair, the same values, with type 0 and type 1
/// (#2611 review).
#[test]
fn a_padded_wmo_section_is_not_taken_for_eccodes_layout() {
    let wmo = Grib2Reader::from_bytes(MATRIX_FLAT.to_vec()).expect("parse");
    for type_octet in [0u8, 1] {
        let mut s5 = MATRIX_FLAT[143..143 + 36].to_vec();
        s5[20] = type_octet;
        s5[30] = 1; // octet 31
        s5.extend_from_slice(&[0, 0, 0]);
        s5[0..4].copy_from_slice(&39u32.to_be_bytes());
        let bytes = with_section_5(MATRIX_FLAT, 36, &s5);
        let reader = Grib2Reader::from_bytes(bytes).expect("parse");
        let t = reader.messages()[0].drs().matrix_simple().expect("5.1");
        assert_eq!(t.original_field_type, Some(type_octet));
        assert_eq!((t.number_of_coded_values, t.nr, t.nc), (496, 2, 3));
        assert!(reader.findings().is_empty(), "{:#?}", reader.findings());
        assert_eq!(
            reader.decode_message_values(0).expect("decodes"),
            wmo.decode_message_values(0).expect("decodes")
        );
    }
}

/// The eccodes 2.48 wheel asked for NC1 = 2 and NC2 = 1 writes a 43-octet
/// §5 holding only the first array (its §5 as written, coefficients 1.5).
/// Neither layout fits it, so the message is refused as it was before
/// #2611, rather than opened with NR, NC and a count read one octet off.
#[test]
fn the_wheels_section_without_its_second_array_is_refused() {
    let wheel: [u8; 43] = [
        0, 0, 0, 0x2b, 5, 0, 0, 1, 0xf0, 0, 1, 0, 0, 0, 0, 0x80, 0x15, 0, 0, 0x18, 0, 0, 0, 1,
        0xf0, 0, 2, 0, 3, 0, 2, 0, 1, 0, 0, 0x3f, 0xc0, 0, 0, 0x3f, 0xc0, 0, 0,
    ];
    let err =
        Grib2Reader::from_bytes(with_section_5(MATRIX_ECCODES, 35, &wheel)).expect_err("refused");
    assert!(err.to_string().contains("fits neither layout"), "{err}");
    assert!(
        err.to_string().contains(
            "126976 coded values, which do not agree with the 496 data points Section 5 \
             states or the 496 Section 3 states"
        ),
        "{err}"
    );
    let at = err.location().expect("placed");
    assert_eq!((at.section, at.byte_offset), (Some(5), Some(143)));
}

/// A flat field whose number of coded values is neither the points its bit
/// map sets nor every point is refused when decoded: here 495.
#[test]
fn a_flat_field_of_the_wrong_count_is_refused() {
    let mut bytes = MATRIX_FLAT.to_vec();
    bytes[143 + 5..143 + 9].copy_from_slice(&495u32.to_be_bytes());
    bytes[143 + 22..143 + 26].copy_from_slice(&495u32.to_be_bytes());
    let reader = Grib2Reader::from_bytes(bytes).expect("opens: §5 agrees with itself");
    let err = reader.decode_message_values(0).expect_err("refused");
    assert_eq!(
        err.rule().map(|r| r.id()),
        Some("grib2.data.count"),
        "{err}"
    );
    assert!(
        err.to_string()
            .contains("template 5.1 octets 23-26, its number of coded values, state 495"),
        "{err}"
    );
}

/// eccodes writes a flat field with a bit map with §3's number of points as
/// its count of coded values, not §5's count of values (#2611): here the
/// eccodes-layout fixture with §5 counting 495 values and a §6 setting all
/// but the last point, its count left at 496. It opens in eccodes' layout,
/// as only §3's count makes it agree, and decodes with the last point
/// masked.
#[test]
fn eccodes_counts_a_bit_mapped_field_at_its_points() {
    let s6 = 143 + 35;
    assert_eq!(&MATRIX_ECCODES[s6..s6 + 6], &[0, 0, 0, 6, 6, 255]);
    let mut bytes = MATRIX_ECCODES[..s6].to_vec();
    bytes[143 + 5..143 + 9].copy_from_slice(&495u32.to_be_bytes());
    bytes.extend_from_slice(&68u32.to_be_bytes());
    bytes.extend_from_slice(&[6, 0]);
    bytes.extend_from_slice(&[0xFF; 61]);
    bytes.push(0xFE); // the last of 496 points has no value
    bytes.extend_from_slice(&MATRIX_ECCODES[s6 + 6..]);
    let total = bytes.len() as u64;
    bytes[8..16].copy_from_slice(&total.to_be_bytes());
    let reader = Grib2Reader::from_bytes(bytes).expect("opens");
    let t = reader.messages()[0].drs().matrix_simple().expect("5.1");
    assert_eq!(
        (t.original_field_type, t.number_of_coded_values),
        (None, 496)
    );
    let values = reader.decode_message_values(0).expect("decodes");
    assert_eq!(values.len(), 496);
    assert_eq!(values[495], None);
    let all = Grib2Reader::from_bytes(MATRIX_ECCODES.to_vec()).expect("parse");
    let want = all.decode_message_values(0).expect("decodes");
    assert_eq!(values[..495], want[..495]);
}

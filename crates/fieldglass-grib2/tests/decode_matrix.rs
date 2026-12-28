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
        f.message().contains("is 36 octets; this one is 35"),
        "{}",
        f.message()
    );
}

/// The eccodes-layout file is refused by a WMO-only reading: WMO's 5.1 needs
/// 36 octets where it has 35. Reading it by its length is what opens it.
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

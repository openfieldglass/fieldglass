//! GRIB2 matrix-of-values reshape (template 5.1, `matrixBitmapsPresent = 1`):
//! end-to-end decode of a true per-point `NR × NC` matrix.
//!
//! eccodes has no oracle for this variant: it crashes on a true matrix in its
//! own layout (`matrixBitmapsPresent = 1` at octet 21), and it misreads this
//! fixture, laid out as WMO defines it, as a flat field, taking octet 21 (the
//! type of original field values, 0) for the bit map indicator (#2611). The
//! fixture is hand-assembled by `tools/build_grib2_matrix_reshape_fixture.py`
//! (an eccodes `matrixBitmapsPresent = 0` skeleton with §5 and §7 written whole
//! in WMO's layout, independently of the Rust decoder) to encode the SAME logical field as the GRIB1
//! `hand_matrix_of_values.grib1` fixture: a 16×31 grid, NR=1/NC=2, all cells
//! present, 8-bit, coded byte k = k % 256. So the decoded matrix value at flat
//! index k is k % 256 — the exact hand-computable oracle the independently
//! validated GRIB1 matrix decoder is checked against, giving a cross-edition
//! check on the shared `expand_matrix` reshape. See `tests/fixtures/NOTICE.md`.

use fieldglass_grib2::Grib2Reader;

const FIXTURE: &[u8] = include_bytes!("fixtures/matrix_reshape_16x31.grib2");

#[test]
fn matrix_reshape_section5_metadata() {
    let reader = Grib2Reader::from_bytes(FIXTURE.to_vec()).expect("parse");
    let msg = &reader.messages()[0];
    assert_eq!(msg.drs().template_number, 1, "§5 template 5.1");
    let t = msg.drs().matrix_simple().expect("5.1 matrix template");
    assert_eq!(t.original_field_type, Some(0), "WMO's octet 21");
    assert_eq!(t.matrix_bitmaps_present, 1, "true-matrix variant");
    assert_eq!((t.nr, t.nc), (1, 2));
    assert_eq!(t.number_of_coded_values, 992);
}

#[test]
fn scalar_path_rejects_the_true_matrix() {
    let reader = Grib2Reader::from_bytes(FIXTURE.to_vec()).expect("parse");
    let err = reader
        .decode_message_values(0)
        .expect_err("scalar path must refuse");
    let msg = format!("{err:?}");
    assert!(msg.contains("matrixBitmapsPresent=1"), "{msg}");
    assert!(
        msg.contains("decode_matrix_message"),
        "points at the API: {msg}"
    );
}

#[test]
fn matrix_reshape_matches_hand_computed_oracle() {
    let reader = Grib2Reader::from_bytes(FIXTURE.to_vec()).expect("parse");
    let field = reader
        .decode_matrix_message(0)
        .expect("matrix decode succeeds");

    assert_eq!((field.ni, field.nj), (16, 31));
    assert_eq!((field.nr, field.nc), (1, 2));
    let total = field.ni * field.nj * field.nr * field.nc;
    assert_eq!(field.values.len(), total, "flattened Ni·Nj·NR·NC");
    assert_eq!(total, 992);

    // Same oracle as the GRIB1 hand fixture: every cell present, value at flat
    // index k == coded byte == k % 256.
    for (k, v) in field.values.iter().enumerate() {
        let got = v.expect("no masked cells in the all-present fixture");
        let want = (k % 256) as f64;
        assert!(
            (got - want).abs() < 1e-9,
            "values[{k}] = {got}, expected {want}"
        );
    }
}

/// #802, the GRIB2 twin of GRIB1's hostile matrix: an inline §6 bitmap that
/// marks every point absent, an empty §7, `numberOfCodedValues = 0`, a §5
/// count of 0 points with values, and NR = NC = 0xFFFF. Every length check on
/// the payload passes, so only the cell cap stands between this and a
/// multi-terabyte allocation. The sections hold
/// all they state, so it is the reader's limit, as it is for GRIB1 (#2572),
/// and the validator reports it as that rule's finding at §5, in the same
/// words.
#[test]
fn an_all_absent_bitmap_with_a_huge_matrix_is_refused_before_allocating() {
    // Walk the sections rather than hard-code their offsets.
    let mut sections = std::collections::HashMap::new();
    let mut at = 16;
    while &FIXTURE[at..at + 4] != b"7777" {
        let len = u32::from_be_bytes(FIXTURE[at..at + 4].try_into().unwrap()) as usize;
        sections.insert(FIXTURE[at + 4], at..at + len);
        at += len;
    }
    let (s5, s6, s7) = (&sections[&5], &sections[&6], &sections[&7]);
    let points = 16 * 31;

    let mut hostile = FIXTURE[..s6.start].to_vec();
    hostile[s5.start + 5..s5.start + 9].copy_from_slice(&0u32.to_be_bytes()); // no point has values
    hostile[s5.start + 22..s5.start + 26].copy_from_slice(&0u32.to_be_bytes()); // coded values
    hostile[s5.start + 26..s5.start + 30].fill(0xFF); // NR, NC
    let bitmap_len = 6 + points / 8;
    hostile.extend_from_slice(&(bitmap_len as u32).to_be_bytes());
    hostile.extend_from_slice(&[6, 0]); // §6, a bitmap follows
    hostile.resize(hostile.len() + points / 8, 0); // every point absent
    hostile.extend_from_slice(&[0, 0, 0, 5, 7]); // an empty §7
    hostile.extend_from_slice(&FIXTURE[s7.end..]); // 7777
    let total = hostile.len() as u64;
    hostile[8..16].copy_from_slice(&total.to_be_bytes());

    let reader = Grib2Reader::from_bytes(hostile.clone()).expect("the edit keeps the framing");
    let err = reader
        .decode_matrix_message(0)
        .expect_err("a field past the cell cap must be refused");
    let fieldglass_grib2::FieldglassError::UnsupportedSection(words) = err.kind() else {
        panic!("a limit, not damage: {err:?}");
    };
    assert_eq!(
        words,
        "matrix-of-values: 496 grid points of 4294836225 cells (NR·NC) each is \
         2130238767600 cells, more than the 67108864 this reader decodes in one field. \
         The file may be fine, or it may be damaged."
    );
    assert_eq!(
        err.rule().map(fieldglass_grib2::Rule::id),
        Some("fieldglass.grib2.matrix-cell-limit")
    );
    let at = err.location().expect("placed");
    assert_eq!(
        (at.section, at.byte_offset),
        (Some(5), Some(s5.start as u64))
    );

    let found = Grib2Reader::validate(hostile).expect("in memory");
    let [f] = found.as_slice() else {
        panic!("{found:#?}");
    };
    assert_eq!(f.rule().id(), "fieldglass.grib2.matrix-cell-limit");
    assert_eq!(f.severity(), fieldglass_core::Severity::Fatal);
    assert_eq!(f.message(), words);
    assert_eq!(f.location().section, Some(5));
}

/// A matrix field on a grid whose Ni is coded missing is refused at §3, as
/// the scalar path places it (#2004).
#[test]
fn a_matrix_on_a_grid_with_no_size_is_refused_at_section_3() {
    let mut bytes = FIXTURE.to_vec();
    let mut at = 16;
    while bytes[at + 4] != 3 {
        at += u32::from_be_bytes(bytes[at..at + 4].try_into().expect("4")) as usize;
    }
    bytes[at + 30..at + 34].fill(0xFF); // Ni, §3.0 octets 31-34
    let reader = Grib2Reader::from_bytes(bytes).expect("opens");
    let err = reader.decode_matrix_message(0).expect_err("refused");
    assert_eq!(err.location().and_then(|l| l.section), Some(3), "{err:?}");
}

/// The matrix decode holds its grid to the point cap as the scalar decode
/// does (#2556): past it, a grid whose sections agree with it is the
/// reader's limit, and one whose sections are too short for it is damage,
/// found first. §3 is at byte 37 and §6, of no bit map, at 179.
#[test]
fn a_matrix_grid_past_the_cap_is_a_limit_unless_its_sections_are_short() {
    use fieldglass_grib2::{FieldglassError, Rule};
    let grid = |count: u32, indicator: u8| {
        let mut b = FIXTURE.to_vec();
        b[43..47].copy_from_slice(&count.to_be_bytes());
        b[67..71].copy_from_slice(&10_000u32.to_be_bytes());
        b[71..75].copy_from_slice(&10_000u32.to_be_bytes());
        assert_eq!(
            &b[179..184],
            [0, 0, 0, 6, 6],
            "§6 is where the fixture has it"
        );
        b[184] = indicator;
        Grib2Reader::from_bytes(b)
            .expect("the framing is whole")
            .decode_matrix_message(0)
            .expect_err("past the cap")
    };
    let limit = grid(100_000_000, 255);
    assert!(
        matches!(limit.kind(), FieldglassError::UnsupportedSection(_)),
        "{limit}"
    );
    assert_eq!(
        limit.rule().map(Rule::id),
        Some("fieldglass.grib2.point-limit")
    );
    assert!(
        limit
            .to_string()
            .contains("the grid 10000×10000 has 100000000 points"),
        "{limit}"
    );
    for (err, rule) in [
        (grid(99_999_999, 255), "grib2.grid.point-count"),
        (grid(100_000_000, 0), "grib2.bitmap.length"),
    ] {
        assert!(matches!(err.kind(), FieldglassError::Parse(_)), "{err}");
        assert_eq!(err.rule().map(Rule::id), Some(rule), "{err}");
    }
}

/// Which points a §6 bit map sets.
type Present = dyn Fn(usize) -> bool;
/// The two secondary bits of a point with data.
type Cells = dyn Fn(usize) -> [bool; 2];

/// The fixture with octet 21, the type of original field values, set to
/// `type_octet`; a §6 bit map setting the points `present` gives, or none
/// for `None`; and its §7 rebuilt from `cells(point)`, the two secondary bits
/// of each point with data. §5 octets 6-9 count the points with data, and
/// template 5.1's count of coded values (octets 23-26) the cells set. Coded
/// value k is k % 256, as in the fixture.
fn with_matrix(
    type_octet: u8,
    present: Option<&Present>,
    cells: impl Fn(usize) -> [bool; 2],
) -> (Vec<u8>, usize) {
    let s6 = 143 + 36;
    let s7 = s6 + 6;
    assert_eq!(FIXTURE[s6..s7], [0, 0, 0, 6, 6, 255], "no bit map");
    assert_eq!(FIXTURE[s7 + 4], 7, "§7 follows §5 and §6");
    let with_data: Vec<usize> = (0..496).filter(|&p| present.is_none_or(|f| f(p))).collect();
    let mut secondary = vec![0u8; (2 * with_data.len()).div_ceil(8)];
    let mut coded = 0usize;
    for (i, &point) in with_data.iter().enumerate() {
        for (cell, set) in cells(point).into_iter().enumerate() {
            if set {
                let bit = 2 * i + cell;
                secondary[bit / 8] |= 0x80 >> (bit % 8);
                coded += 1;
            }
        }
    }
    let mut bytes = FIXTURE[..s6].to_vec();
    bytes[143 + 20] = type_octet;
    let points = u32::try_from(with_data.len()).expect("small");
    bytes[143 + 5..143 + 9].copy_from_slice(&points.to_be_bytes());
    let count = u32::try_from(coded).expect("small");
    bytes[143 + 22..143 + 26].copy_from_slice(&count.to_be_bytes());
    match present {
        None => bytes.extend_from_slice(&FIXTURE[s6..s7]),
        Some(f) => {
            let mut map = [0u8; 62];
            for point in (0..496).filter(|&p| f(p)) {
                map[point / 8] |= 0x80 >> (point % 8);
            }
            bytes.extend_from_slice(&68u32.to_be_bytes());
            bytes.extend_from_slice(&[6, 0]);
            bytes.extend_from_slice(&map);
        }
    }
    let body_len = u32::try_from(5 + secondary.len() + coded).expect("small");
    bytes.extend_from_slice(&body_len.to_be_bytes());
    bytes.push(7);
    bytes.extend_from_slice(&secondary);
    bytes.extend((0..coded).map(|k| (k % 256) as u8));
    bytes.extend_from_slice(b"7777");
    let total = bytes.len() as u64;
    bytes[8..16].copy_from_slice(&total.to_be_bytes());
    (bytes, coded)
}

/// WMO's note 3 gives every point with data a matrix bit map; it does not
/// require one to set anything. A true matrix with fewer coded values than
/// points opens in WMO's layout and decodes, the empty points' cells missing
/// (#2611 review), whatever its type of original field values: here every
/// point sets one cell but point 7, which sets none (495 coded values); 300
/// points that set none (392); and a §6 bit map setting 100 points, 65 of
/// which set both cells and 35 one (165). With type 1 (integers), eccodes'
/// layout reads the type as a matrix bit map indicator of 1 and a count of
/// over 16 million, which the section's exact WMO length outranks.
#[test]
fn a_true_matrix_with_points_that_set_no_cell_decodes() {
    let one_empty = |point: usize| [point != 7, false];
    let many_empty = |point: usize| [point >= 300, point >= 300];
    let first_hundred = |point: usize| point < 100;
    let mostly_both = |point: usize| [true, point < 65];
    let cases: [(Option<&Present>, &Cells, usize); 3] = [
        (None, &one_empty, 495),
        (None, &many_empty, 392),
        (Some(&first_hundred), &mostly_both, 165),
    ];
    for (present, cells, want) in cases {
        let mut decoded = Vec::new();
        for type_octet in [0u8, 1] {
            let (bytes, coded) = with_matrix(type_octet, present, cells);
            assert_eq!(coded, want);
            let reader = Grib2Reader::from_bytes(bytes.clone()).expect("opens as WMO's");
            let t = reader.messages()[0].drs().matrix_simple().expect("5.1");
            assert_eq!(t.original_field_type, Some(type_octet), "{want}");
            assert_eq!(t.number_of_coded_values as usize, coded);
            assert!(reader.findings().is_empty(), "{:#?}", reader.findings());
            let field = reader.decode_matrix_message(0).expect("decodes");
            assert_eq!(field.values.len(), 992);
            let values: Vec<f64> = field.values.iter().flatten().copied().collect();
            assert_eq!(values.len(), coded);
            for (k, v) in values.iter().enumerate() {
                assert_eq!(*v, (k % 256) as f64, "coded value {k}");
            }
            let findings = Grib2Reader::validate(bytes).expect("in memory");
            assert!(
                findings.is_empty(),
                "{want}, type {type_octet}: {findings:#?}"
            );
            decoded.push(field.values);
        }
        assert_eq!(
            decoded[0], decoded[1],
            "{want}: the type octet changes no value"
        );
    }
    let (bytes, _) = with_matrix(0, None, one_empty);
    let field = Grib2Reader::from_bytes(bytes)
        .expect("opens")
        .decode_matrix_message(0)
        .expect("decodes");
    assert_eq!(field.values[14..16], [None, None], "point 7 sets nothing");
}

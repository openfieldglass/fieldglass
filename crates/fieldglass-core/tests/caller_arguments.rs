//! A caller's argument that does not fit is refused as the kind its sibling
//! calls use, not as `Parse`, which says the file is damaged (#2697): an axis
//! past the rank is `OutOfRange`, a held-index vector of the wrong length
//! `WrongRank`, a held index past its axis `PointOutOfRange`, and one axis
//! named twice or a complex-packing expansion of no groups `InvalidRequest`,
//! and an array the container does not hold `NoSuchArray`. Each is reached
//! through the public entry point a caller uses.

use std::ops::Range;

use fieldglass_core::FieldglassError;
use fieldglass_core::array::{
    ArrayDescription, ArrayError, ArraySource, Dimension, ElementType, Group, LeftOut, LeftOutCause,
};
use fieldglass_core::bits::BitReader;
use fieldglass_core::cf::{
    coordinate_plane, curvilinear_lookup, extract_plane, read_plane, slice_axes_refusal,
    slice_placement,
};
use fieldglass_core::packing_groups::{ComplexGroupLayout, expand_complex_groups};

/// `err` is `InvalidRequest` saying `said`, and not a failure of the source.
fn refused(err: &FieldglassError, said: &str) {
    match err.kind() {
        FieldglassError::InvalidRequest { detail, .. } => {
            assert!(detail.contains(said), "{detail}");
        }
        other => panic!("not InvalidRequest: {other:?}"),
    }
    assert!(!err.is_source_failure(), "{err}");
}

/// `err` is `NoSuchArray` for `name`, and not a failure of the source.
fn no_such(err: &FieldglassError, name: &str) {
    match err.kind() {
        FieldglassError::NoSuchArray { name: asked, .. } => assert_eq!(asked, name),
        other => panic!("not NoSuchArray: {other:?}"),
    }
    assert!(!err.is_source_failure(), "{err}");
}

/// One `(time, lat, lon)` array of 2 x 2 x 3 and nothing else. Its region
/// read answers every name, so a refusal of an unknown one is the caller's
/// code, not this source's.
struct Source {
    group: Group,
}

impl Source {
    fn new() -> Self {
        let dim = |name: &str, length| Dimension {
            name: name.into(),
            length,
        };
        Self {
            group: Group {
                name: String::new(),
                attributes: Vec::new(),
                dimensions: vec![dim("time", 2), dim("lat", 2), dim("lon", 3)],
                arrays: vec![ArrayDescription {
                    name: "data".into(),
                    element_type: ElementType::Float(64),
                    dimensions: vec!["time".into(), "lat".into(), "lon".into()],
                    attributes: Vec::new(),
                    chunk_grid: None,
                }],
                groups: Vec::new(),
            },
        }
    }
}

impl ArraySource for Source {
    fn group(&self) -> &Group {
        &self.group
    }

    fn read_region(
        &self,
        _array: &str,
        region: &[Range<u64>],
    ) -> Result<Vec<Option<f64>>, FieldglassError> {
        let count = region
            .iter()
            .map(|r| r.end.saturating_sub(r.start))
            .product::<u64>();
        Ok(vec![Some(0.0); count as usize])
    }

    /// `damaged` was unreadable, and `wide` of a type this build does not
    /// read.
    fn left_out(&self) -> Vec<LeftOut> {
        vec![
            LeftOut {
                name: "damaged".into(),
                reason: "parse error: its header is cut short".into(),
                cause: LeftOutCause::UnreadableMetadata,
            },
            LeftOut {
                name: "wide".into(),
                reason: "unsupported: a 128-bit float".into(),
                cause: LeftOutCause::Unsupported,
            },
        ]
    }
}

const SHAPE: [u64; 3] = [2, 2, 3];

/// Both plane calls, `extract_plane` over the whole array and `read_plane`
/// through a region read, with the same arguments.
fn both(
    y_dim: usize,
    x_dim: usize,
    fixed: &[usize],
) -> [Result<Vec<Option<f64>>, FieldglassError>; 2] {
    let values = vec![Some(0.0); 12];
    [
        extract_plane(&values, &SHAPE, y_dim, x_dim, fixed),
        read_plane(&SHAPE, y_dim, x_dim, fixed, |region| {
            let count = region.iter().map(|r| r.end - r.start).product::<u64>();
            Ok(vec![Some(0.0); count as usize])
        }),
    ]
}

#[test]
fn a_plane_on_an_axis_past_the_rank_is_out_of_range() {
    for (y, x) in [(3, 2), (1, 5), (4, 4)] {
        for got in both(y, x, &[0, 0, 0]) {
            match got {
                Err(FieldglassError::OutOfRange { index, bound }) => {
                    assert_eq!((index, bound), (y.max(x), 3), "({y}, {x})");
                }
                other => panic!("({y}, {x}): {other:?}"),
            }
        }
    }
}

#[test]
fn a_plane_on_one_axis_twice_is_the_callers() {
    for got in both(1, 1, &[0, 0, 0]) {
        refused(&got.unwrap_err(), "both dimension 1");
    }
}

#[test]
fn a_held_index_vector_of_the_wrong_length_is_the_wrong_rank() {
    for fixed in [&[0usize, 0][..], &[0, 0, 0, 0]] {
        for got in both(1, 2, fixed) {
            match got {
                Err(FieldglassError::Array(ArrayError::WrongRank { expected, found })) => {
                    assert_eq!((expected, found), (3, fixed.len()));
                }
                other => panic!("{fixed:?}: {other:?}"),
            }
        }
    }
}

#[test]
fn a_held_index_past_its_axis_is_out_of_range() {
    for got in both(1, 2, &[2, 0, 0]) {
        match got {
            Err(FieldglassError::Array(ArrayError::PointOutOfRange {
                axis,
                index,
                extent,
            })) => assert_eq!((axis, index, extent), (0, 2, 2)),
            other => panic!("{other:?}"),
        }
    }
    // The axes drawn are not held, so their entries are not checked.
    for got in both(1, 2, &[1, 9, 9]) {
        assert_eq!(got.expect("in range").len(), 6);
    }
}

/// `slice_placement` refuses one axis twice as the plane calls do, in the
/// one wording every slice check uses (#1804).
#[test]
fn a_slice_placed_on_one_axis_twice_is_the_callers() {
    let source = Source::new();
    let err = slice_placement(&source, "data", 2, 2).unwrap_err();
    let want = slice_axes_refusal("data", 3, 2, 2).expect("refused");
    refused(&err, &want);
    // Past the rank, even twice, is `OutOfRange`, as one past it alone is.
    for (y, x) in [(3, 3), (1, 3)] {
        match slice_placement(&source, "data", y, x) {
            Err(FieldglassError::OutOfRange { index, bound }) => {
                assert_eq!((index, bound), (3, 3));
            }
            other => panic!("({y}, {x}): {other:?}"),
        }
    }
}

/// Every call that takes an array by name refuses one the container does
/// not hold as the caller's, in the same words.
#[test]
fn an_array_the_container_does_not_hold_is_the_callers() {
    let source = Source::new();
    let said = "nothing";
    no_such(
        &slice_placement(&source, "nothing", 1, 2).unwrap_err(),
        said,
    );
    no_such(
        &curvilinear_lookup(&source, "nothing", 1, 2).unwrap_err(),
        said,
    );
    no_such(&coordinate_plane(&source, "nothing").unwrap_err(), said);
    // The provided `read_region_physical`, past a `read_region` that read it.
    let err = source
        .read_region_physical("nothing", &[0..1, 0..1])
        .unwrap_err();
    no_such(&err, said);
    assert!(
        source
            .read_region_physical("data", &[0..1, 0..1, 0..1])
            .is_ok()
    );
}

/// `NG` 0 is the constant field, which a caller answers before it expands
/// any group (ECC-2095).
#[test]
fn expanding_no_complex_groups_is_the_callers() {
    let layout = ComplexGroupLayout {
        num_groups: 0,
        reference_bits: 8,
        width_bits: 8,
        width_reference: 0,
        length_bits: 8,
        length_reference: 1,
        length_increment: 1,
        length_last: 1,
        missing_value_management: 0,
    };
    let err = expand_complex_groups(&mut BitReader::new(&[0; 8]), &layout, 1).unwrap_err();
    refused(&err, "0 groups");
}

/// An array the container left out is the file's, refused for its own
/// reason, in the words `LeftOut::refusal` gives.
#[test]
fn an_array_the_container_left_out_is_refused_for_its_reason() {
    let source = Source::new();
    for (name, damaged) in [("damaged", true), ("wide", false)] {
        for err in [
            slice_placement(&source, name, 1, 2).unwrap_err(),
            curvilinear_lookup(&source, name, 1, 2).unwrap_err(),
            coordinate_plane(&source, name).unwrap_err(),
        ] {
            let text = err.to_string();
            if damaged {
                assert!(matches!(err, FieldglassError::Parse(_)), "{err:?}");
                assert_eq!(
                    text,
                    "parse error: \"damaged\" was left out: its header is cut short"
                );
            } else {
                assert!(
                    matches!(err, FieldglassError::UnsupportedSection(_)),
                    "{err:?}"
                );
                assert_eq!(text, "unsupported: \"wide\" was left out: a 128-bit float");
            }
        }
    }
}

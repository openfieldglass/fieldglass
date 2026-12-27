//! Placement masks a coordinate's sentinel stated as the unsigned value of a
//! stored one only when the container's own rule takes it so (#2596).
//!
//! The coordinate is a 2-D `_Unsigned` short latitude holding the stored
//! -1, -2, 1000 and 2000, with `scale_factor` 0.001 and a `missing_value`
//! of 65534 and 65535, the unsigned values of -2 and -1. Its source reads
//! it raw with nothing masked, as a decode that masked only the first
//! entry, or none, would leave it. A netCDF reader's rule repairs both
//! entries to -2 and -1; the default rule, which a Zarr store uses, keeps
//! them as stated and masks neither, so placement masks neither either.

use std::ops::Range;

use fieldglass_core::FieldglassError;
use fieldglass_core::array::{
    ArrayDescription, ArraySource, Attribute, CfUnpacking, Dimension, ElementType, Group,
};
use fieldglass_core::cf::coordinate_plane;

struct Source {
    group: Group,
    /// Whether the rule takes the stated sentinels as the stored values they
    /// stand for, as a netCDF reader's does.
    repairs: bool,
}

fn latitude(missing: Vec<f64>) -> Vec<Attribute> {
    vec![
        Attribute::text("units", "degrees_north"),
        Attribute::text("_Unsigned", "true"),
        Attribute::number("scale_factor", 0.001),
        Attribute::numbers("missing_value", missing),
    ]
}

impl Source {
    fn new(repairs: bool) -> Self {
        Self {
            group: Group {
                name: String::new(),
                attributes: Vec::new(),
                dimensions: ["y", "x"]
                    .iter()
                    .map(|d| Dimension {
                        name: (*d).into(),
                        length: 2,
                    })
                    .collect(),
                arrays: vec![ArrayDescription {
                    name: "lat".into(),
                    element_type: ElementType::Int(16),
                    dimensions: vec!["y".into(), "x".into()],
                    attributes: latitude(vec![65534.0, 65535.0]),
                    chunk_grid: None,
                }],
                groups: Vec::new(),
            },
            repairs,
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
        _region: &[Range<u64>],
    ) -> Result<Vec<Option<f64>>, FieldglassError> {
        Ok([-1.0, -2.0, 1000.0, 2000.0].map(Some).to_vec())
    }

    fn unpacking(&self, array: &str, _region: &[Range<u64>]) -> Option<CfUnpacking> {
        let description = self.array(array)?;
        let attributes = if self.repairs {
            latitude(vec![-2.0, -1.0])
        } else {
            description.attributes.clone()
        };
        Some(CfUnpacking::from_typed_attributes(
            &description.element_type,
            &attributes,
        ))
    }
}

#[test]
fn a_repaired_unsigned_sentinel_masks_its_stored_value_in_placement() {
    let placed = coordinate_plane(&Source::new(true), "lat").expect("placed");
    assert!(placed[0].is_nan() && placed[1].is_nan(), "{placed:?}");
    assert_eq!(placed[2..], [1.0, 2.0]);
}

#[test]
fn an_unsigned_sentinel_the_rule_keeps_as_stated_masks_nothing() {
    let placed = coordinate_plane(&Source::new(false), "lat").expect("placed");
    assert_eq!(placed, [65.535, 65.534, 1.0, 2.0]);
}

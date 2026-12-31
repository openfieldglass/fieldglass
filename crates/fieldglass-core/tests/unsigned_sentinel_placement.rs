//! Placement masks a coordinate's sentinel stated as the unsigned value of a
//! stored one as the container's rule reads it (#2596): as the stored value
//! it stands for, which core's rule reads it as in every container (#2718).
//!
//! The coordinates are a 2-D `_Unsigned` short latitude and longitude, each
//! holding the stored -1, -2, 1000 and 2000, with `scale_factor` 0.001 and
//! a `missing_value` of 65534 and 65535, the unsigned values of -2 and -1.
//! The source reads them raw with nothing masked, as a decode that masked
//! only the first entry, or none, would leave them. A rule given the entries
//! repaired to -2 and -1, as a netCDF reader's was before the repair moved
//! to core, masks both; so does `ArraySource`'s default rule, which a Zarr
//! store uses, from the entries as stated. A latitude is masked through the
//! rule of its stated attributes, and a longitude through the container's.

use std::ops::Range;

use fieldglass_core::FieldglassError;
use fieldglass_core::array::{
    ArrayDescription, ArraySource, Attribute, CfUnpacking, Dimension, ElementType, Group,
};
use fieldglass_core::cf::coordinate_plane;

struct Source {
    group: Group,
    /// Whether the rule is given the entries repaired by hand, rather than
    /// as stated.
    repaired: bool,
}

fn coordinate(units: &str, missing: Vec<f64>) -> Vec<Attribute> {
    vec![
        Attribute::text("units", units),
        Attribute::text("_Unsigned", "true"),
        Attribute::number("scale_factor", 0.001),
        Attribute::numbers("missing_value", missing),
    ]
}

fn units(name: &str) -> &'static str {
    if name == "lat" {
        "degrees_north"
    } else {
        "degrees_east"
    }
}

impl Source {
    fn new(repaired: bool) -> Self {
        let array = |name: &str| ArrayDescription {
            name: name.into(),
            element_type: ElementType::Int(16),
            dimensions: vec!["y".into(), "x".into()],
            attributes: coordinate(units(name), vec![65534.0, 65535.0]),
            chunk_grid: None,
        };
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
                arrays: vec![array("lat"), array("lon")],
                groups: Vec::new(),
            },
            repaired,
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
        let attributes = if self.repaired {
            coordinate(units(array), vec![-2.0, -1.0])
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
fn an_unsigned_sentinel_masks_its_stored_value_in_placement() {
    for repaired in [true, false] {
        for array in ["lat", "lon"] {
            let placed = coordinate_plane(&Source::new(repaired), array).expect("placed");
            assert!(
                placed[0].is_nan() && placed[1].is_nan(),
                "{array} {repaired}: {placed:?}"
            );
            assert_eq!(placed[2..], [1.0, 2.0], "{array} {repaired}");
        }
    }
}

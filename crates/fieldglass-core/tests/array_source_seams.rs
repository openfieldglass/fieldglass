//! The two provided `ArraySource` methods #1980 adds for containers that
//! state what CF attributes state elsewhere: a placement of their own, and a
//! scale and offset that depends on where in the array a read is.
//!
//! The source here is in memory: one `(band, lat, lon)` array whose 1-D
//! `lat` and `lon` coordinates would place it by CF alone, so a test can see
//! which of the two answers placement took.

use std::ops::Range;

use fieldglass_core::FieldglassError;
use fieldglass_core::array::{
    ArrayDescription, ArraySource, Attribute, CfUnpacking, Dimension, ElementType, Group,
};
use fieldglass_core::cf::{SlicePlacement, slice_placement, slice_placement_with_absent};
use fieldglass_core::projection::GridGeometry;

/// `data` is `(band, lat, lon)` of 2 x 2 x 3, every value its flat index.
/// With `stated`, the source states a placement of its own for `(1, 2)`;
/// with `per_band`, band 1 scales by 10 where band 0 is as stored.
struct Source {
    group: Group,
    stated: Option<Result<GridGeometry, String>>,
    per_band: bool,
}

fn dim(name: &str, length: u64) -> Dimension {
    Dimension {
        name: name.into(),
        length,
    }
}

fn array(name: &str, dims: &[&str], attributes: Vec<Attribute>) -> ArrayDescription {
    ArrayDescription {
        name: name.into(),
        element_type: ElementType::Float(64),
        dimensions: dims.iter().map(|d| (*d).to_string()).collect(),
        attributes,
        chunk_grid: None,
    }
}

impl Source {
    fn new(stated: Option<Result<GridGeometry, String>>, per_band: bool) -> Self {
        let group = Group {
            name: String::new(),
            attributes: Vec::new(),
            dimensions: vec![dim("band", 2), dim("lat", 2), dim("lon", 3)],
            arrays: vec![
                array(
                    "data",
                    &["band", "lat", "lon"],
                    vec![
                        Attribute::number("_FillValue", 5.0),
                        Attribute::number("add_offset", 0.5),
                    ],
                ),
                array(
                    "lat",
                    &["lat"],
                    vec![Attribute::text("units", "degrees_north")],
                ),
                array(
                    "lon",
                    &["lon"],
                    vec![Attribute::text("units", "degrees_east")],
                ),
            ],
            groups: Vec::new(),
        };
        Self {
            group,
            stated,
            per_band,
        }
    }
}

impl ArraySource for Source {
    fn group(&self) -> &Group {
        &self.group
    }

    fn read_region(
        &self,
        array: &str,
        region: &[Range<u64>],
    ) -> Result<Vec<Option<f64>>, FieldglassError> {
        let shape: &[u64] = match array {
            "data" => &[2, 2, 3],
            "lat" => &[2],
            "lon" => &[3],
            _ => return Err(FieldglassError::Parse(format!("no array {array:?}"))),
        };
        let mut out = Vec::new();
        let mut index = region.iter().map(|r| r.start).collect::<Vec<_>>();
        if region.iter().any(|r| r.is_empty()) {
            return Ok(out);
        }
        loop {
            let flat = index
                .iter()
                .zip(shape)
                .fold(0u64, |acc, (&i, &n)| acc * n + i);
            out.push(Some(match array {
                "lat" => [10.0, 20.0][flat as usize],
                "lon" => [100.0, 101.0, 102.0][flat as usize],
                _ => flat as f64,
            }));
            let mut axis = region.len();
            loop {
                if axis == 0 {
                    return Ok(out);
                }
                axis -= 1;
                index[axis] += 1;
                if index[axis] < region[axis].end {
                    break;
                }
                index[axis] = region[axis].start;
            }
        }
    }

    fn stated_placement(
        &self,
        array: &str,
        y_dim: usize,
        x_dim: usize,
    ) -> Option<Result<SlicePlacement, FieldglassError>> {
        if array != "data" || (y_dim, x_dim) != (1, 2) {
            return None;
        }
        self.stated.clone().map(|stated| {
            stated
                .map(|geometry| SlicePlacement {
                    geometry,
                    scan: None,
                })
                .map_err(FieldglassError::Parse)
        })
    }

    fn unpacking(&self, array: &str, region: &[Range<u64>]) -> Option<CfUnpacking> {
        if !self.per_band || array != "data" {
            let description = self.array(array)?;
            return Some(CfUnpacking::from_attributes(&description.attributes));
        }
        let scale = match region.first()? {
            b if *b == (0..1) => 1.0,
            b if *b == (1..2) => 10.0,
            _ => return None,
        };
        Some(CfUnpacking::from_attributes(&[Attribute::number(
            "scale_factor",
            scale,
        )]))
    }
}

fn stated_geometry() -> GridGeometry {
    GridGeometry::Unsupported {
        label: "stated by the container".into(),
        declared: None,
    }
}

#[test]
fn a_container_without_a_placement_of_its_own_is_placed_by_cf() {
    let source = Source::new(None, false);
    let placed = slice_placement(&source, "data", 1, 2).expect("placed");
    assert!(
        matches!(placed.geometry, GridGeometry::LatLon(_)),
        "{:?}",
        placed.geometry
    );
}

#[test]
fn a_placement_the_container_states_comes_before_every_cf_rule() {
    let source = Source::new(Some(Ok(stated_geometry())), false);
    let placed = slice_placement(&source, "data", 1, 2).expect("placed");
    assert_eq!(placed.geometry, stated_geometry());
    assert_eq!(placed.scan, None);
    // The coordinates are never asked about: `absent` would have seen them.
    let asked = std::cell::RefCell::new(Vec::<String>::new());
    let placed = slice_placement_with_absent(&source, "data", 1, 2, |name| {
        asked.borrow_mut().push(name.to_owned());
        false
    })
    .expect("placed");
    assert_eq!(placed.geometry, stated_geometry());
    assert!(asked.borrow().is_empty(), "{:?}", asked.borrow());
}

#[test]
fn a_stated_refusal_is_the_placements_refusal() {
    let source = Source::new(Some(Err("TIFF: damaged".into())), false);
    let err = slice_placement(&source, "data", 1, 2).expect_err("refused");
    assert!(
        matches!(&err, FieldglassError::Parse(m) if m == "TIFF: damaged"),
        "{err:?}"
    );
}

#[test]
fn axes_are_checked_before_the_stated_placement_is_asked() {
    let source = Source::new(Some(Ok(stated_geometry())), false);
    assert!(matches!(
        slice_placement(&source, "data", 1, 1),
        Err(FieldglassError::InvalidRequest { .. })
    ));
    assert!(slice_placement(&source, "data", 1, 7).is_err());
    assert!(slice_placement(&source, "nothing", 1, 2).is_err());
}

#[test]
fn the_default_unpacking_is_the_arrays_attributes_wherever_the_read_is() {
    let source = Source::new(None, false);
    let rule = CfUnpacking::from_attributes(&source.array("data").expect("held").attributes);
    for region in [
        vec![0..2, 0..2, 0..3],
        vec![1..2, 0..2, 0..3],
        vec![0..1, 1..2, 2..3],
        vec![],
    ] {
        assert_eq!(source.unpacking("data", &region), Some(rule.clone()));
    }
    assert_eq!(source.unpacking("nothing", &[0..1, 0..1]), None);
    // And the physical read applies it once: index 5 is the fill.
    let values = source
        .read_region_physical("data", &[0..1, 1..2, 0..3])
        .expect("read");
    assert_eq!(values, [Some(3.5), Some(4.5), None]);
}

#[test]
fn the_default_physical_read_takes_its_rule_from_the_region() {
    let source = Source::new(None, true);
    let band1 = source
        .read_region_physical("data", &[1..2, 0..1, 0..3])
        .expect("band 1");
    assert_eq!(band1, [Some(60.0), Some(70.0), Some(80.0)]);
    let band0 = source
        .read_region_physical("data", &[0..1, 0..1, 0..3])
        .expect("band 0");
    assert_eq!(band0, [Some(0.0), Some(1.0), Some(2.0)]);
    // No one rule spans both bands, and the default refuses rather than
    // guessing one.
    let err = source
        .read_region_physical("data", &[0..2, 0..1, 0..1])
        .expect_err("two rules");
    assert!(
        matches!(err, FieldglassError::UnsupportedSection(_)),
        "{err:?}"
    );
}

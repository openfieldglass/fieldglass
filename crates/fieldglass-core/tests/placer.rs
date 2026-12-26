//! A `Placer` answers what `slice_placement_with_absent` and
//! `coordinate_plane` answer, and reads each 1-D axis once however many
//! slices it places on it (#2504).
//!
//! The source is in memory, and counts the reads of each array. Its fields
//! sit on axes that place them, that hold latitudes of 200 read as a
//! latitude by `axis` (not placed) or by `units` (refused), and on an axis
//! with a masked value (refused, and read again each time).

use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::Range;

use fieldglass_core::FieldglassError;
use fieldglass_core::array::{
    ArrayDescription, ArraySource, Attribute, Dimension, ElementType, Group,
};
use fieldglass_core::cf::{Placer, coordinate_plane, slice_placement_with_absent};

struct Source {
    group: Group,
    reads: RefCell<HashMap<String, usize>>,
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

/// The length of `blat`, the latitudes of the field `big`: one short of
/// the 2^20 values a `Placer` keeps, so it is kept and `blon` beside it is
/// not.
const BLAT: u64 = (1 << 20) - 1;

/// The fields, each with the axes it sits on.
const FIELDS: [(&str, [&str; 2]); 5] = [
    ("placed", ["lat", "lon"]),
    ("also_placed", ["lat", "lon"]),
    ("past_the_poles", ["y", "x"]),
    ("refused", ["z", "x"]),
    ("masked", ["b", "x"]),
];

impl Source {
    fn new() -> Self {
        let mut arrays: Vec<ArrayDescription> = FIELDS
            .iter()
            .map(|(name, dims)| array(name, dims, Vec::new()))
            .collect();
        let north = || Attribute::text("units", "degrees_north");
        let east = || Attribute::text("units", "degrees_east");
        arrays.extend([
            array("lat", &["lat"], vec![north()]),
            array("lon", &["lon"], vec![east()]),
            array("y", &["y"], vec![Attribute::text("axis", "Y")]),
            array("x", &["x"], vec![east()]),
            array("z", &["z"], vec![north()]),
            array("b", &["b"], vec![north()]),
            array("big", &["blat", "blon"], Vec::new()),
            array("blat", &["blat"], vec![Attribute::text("axis", "Y")]),
            array("blon", &["blon"], vec![east()]),
        ]);
        let mut dimensions: Vec<Dimension> = ["lat", "lon", "y", "x", "z", "b", "blon"]
            .iter()
            .map(|d| Dimension {
                name: (*d).into(),
                length: 2,
            })
            .collect();
        dimensions.push(Dimension {
            name: "blat".into(),
            length: BLAT,
        });
        Self {
            group: Group {
                name: String::new(),
                attributes: Vec::new(),
                dimensions,
                arrays,
                groups: Vec::new(),
            },
            reads: RefCell::new(HashMap::new()),
        }
    }

    fn reads(&self, array: &str) -> usize {
        self.reads.borrow().get(array).copied().unwrap_or(0)
    }
}

impl ArraySource for Source {
    fn group(&self) -> &Group {
        &self.group
    }

    /// Each array whole, whatever the region: placement reads coordinates
    /// whole, and the fields' values are never read.
    fn read_region(
        &self,
        array: &str,
        _region: &[Range<u64>],
    ) -> Result<Vec<Option<f64>>, FieldglassError> {
        *self
            .reads
            .borrow_mut()
            .entry(array.to_string())
            .or_default() += 1;
        Ok(match array {
            "lat" => vec![Some(10.0), Some(20.0)],
            "lon" | "x" => vec![Some(100.0), Some(101.0)],
            "y" | "z" => vec![Some(200.0), Some(201.0)],
            "b" => vec![Some(10.0), None],
            "blat" => (0..BLAT).map(|i| Some(200.0 + i as f64)).collect(),
            "blon" => vec![Some(100.0), Some(101.0)],
            _ => vec![Some(0.0); 4],
        })
    }
}

/// An answer, printed, so a refusal compares by what it says.
fn printed<T: std::fmt::Debug>(answer: Result<T, FieldglassError>) -> String {
    match answer {
        Ok(value) => format!("Ok({value:?})"),
        Err(e) => format!("Err({e})"),
    }
}

#[test]
fn a_placer_answers_as_each_placement_alone_does() {
    let source = Source::new();
    let placer = Placer::new(&source);
    for (name, _) in FIELDS {
        for (y, x) in [(0, 1), (1, 0), (0, 0), (0, 2)] {
            let alone = printed(slice_placement_with_absent(&source, name, y, x, |_| false));
            let shared = printed(placer.slice_placement_with_absent(name, y, x, |_| false));
            assert_eq!(shared, alone, "{name} on ({y}, {x})");
        }
    }
    // The three answers a slice on its own axes can have, so the comparison
    // above is not of one kind of answer.
    let on_own = |name| printed(placer.slice_placement_with_absent(name, 0, 1, |_| false));
    assert!(on_own("placed").contains("LatLon"), "{}", on_own("placed"));
    assert!(
        on_own("past_the_poles").contains("Unsupported"),
        "{}",
        on_own("past_the_poles")
    );
    assert!(on_own("refused").contains("past the poles"));
    assert!(on_own("masked").contains("a fill value"));
    assert!(
        printed(placer.slice_placement_with_absent("none", 0, 1, |_| false)).starts_with("Err")
    );
    for name in ["lat", "y", "b", "placed", "none"] {
        assert_eq!(
            printed(placer.coordinate_plane(name)),
            printed(coordinate_plane(&source, name)),
            "{name}"
        );
    }
}

#[test]
fn a_placer_reads_each_axis_once_and_a_failed_read_each_time() {
    let source = Source::new();
    let placer = Placer::new(&source);
    let rounds = 3;
    for _ in 0..rounds {
        for (name, _) in FIELDS {
            let _ = placer.slice_placement_with_absent(name, 0, 1, |_| false);
        }
    }
    for axis in ["lat", "lon", "y", "x", "z"] {
        assert_eq!(source.reads(axis), 1, "{axis}");
    }
    // A read that fails is not kept, so the next placement fails the same
    // way, having read it again.
    assert_eq!(source.reads("b"), rounds);
    // An axis `absent` answers for is not read, and a placement that reads
    // no axis reads nothing.
    let source = Source::new();
    let placer = Placer::new(&source);
    let _ = placer.slice_placement_with_absent("placed", 0, 1, |name| name == "lat");
    assert_eq!((source.reads("lat"), source.reads("lon")), (0, 0));
}

/// A `Placer` keeps at most 2^20 axis values, and reads an axis that would
/// take it past them each time, answering as before.
#[test]
fn a_placer_keeps_no_more_axis_values_than_its_bound() {
    let source = Source::new();
    let placer = Placer::new(&source);
    let alone = printed(slice_placement_with_absent(&source, "big", 0, 1, |_| false));
    let (lat_before, lon_before) = (source.reads("blat"), source.reads("blon"));
    for _ in 0..3 {
        let shared = printed(placer.slice_placement_with_absent("big", 0, 1, |_| false));
        assert_eq!(shared, alone);
    }
    assert_eq!(
        source.reads("blat") - lat_before,
        1,
        "the latitudes are kept"
    );
    assert_eq!(
        source.reads("blon") - lon_before,
        3,
        "the longitudes are not"
    );
}

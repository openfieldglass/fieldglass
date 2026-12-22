//! Placing a WRF slice reads `XLAT` and `XLONG` once each (#2222).
//!
//! A WRF domain is placed from points of `XLAT` and `XLONG`: the first point,
//! and for the corner-pinned and the row-signed projections a second one. Each
//! read takes the whole array, every time step included, so reading it again
//! for each point multiplies the cost of placing a slice by the number of
//! points. The source here counts what the placement asks for.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::Range;

use fieldglass_core::FieldglassError;
use fieldglass_core::array::{ArraySource, Group};
use fieldglass_core::cf::slice_placement;
use fieldglass_netcdf::{NetcdfArrays, NetcdfReader, presented_name};

/// The committed file, counting every region read by array name.
struct Counting {
    inner: NetcdfArrays,
    reads: RefCell<HashMap<String, usize>>,
}

impl ArraySource for Counting {
    fn group(&self) -> &Group {
        self.inner.group()
    }

    fn read_region(
        &self,
        array: &str,
        region: &[Range<u64>],
    ) -> Result<Vec<Option<f64>>, FieldglassError> {
        *self
            .reads
            .borrow_mut()
            .entry(presented_name(array).to_owned())
            .or_default() += 1;
        self.inner.read_region(array, region)
    }
}

#[test]
fn placing_a_wrf_slice_reads_each_coordinate_once() {
    let mut counted = Vec::new();
    for (fixture, family) in [
        (&include_bytes!("fixtures/wrf_lambert.nc")[..], "lambert"),
        (include_bytes!("fixtures/wrf_polar.nc"), "polar_stereo"),
        (include_bytes!("fixtures/wrf_mercator.nc"), "mercator"),
        (include_bytes!("fixtures/wrf_latlon.nc"), "latlon"),
    ] {
        let reader = NetcdfReader::from_bytes(fixture.to_vec()).expect("fixture opens");
        let source = Counting {
            inner: NetcdfArrays::open(reader).expect("a view"),
            reads: RefCell::default(),
        };
        let placed = slice_placement(&source, "T2", 1, 2).expect("places");
        assert_eq!(placed.geometry.label(), family);
        let reads = source.reads.borrow();
        for name in ["XLAT", "XLONG"] {
            counted.push(format!("{family} {name} {}", reads.get(name).unwrap_or(&0)));
        }
    }
    let once: Vec<String> = counted
        .iter()
        .map(|c| format!("{} 1", c.rsplit_once(' ').expect("a count").0))
        .collect();
    assert_eq!(counted, once, "reads per coordinate");
}

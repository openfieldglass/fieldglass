//! A NetCDF-4 unlimited dimension is as long as the longest variable on it,
//! and a variable written for fewer records reads past them as its fill
//! value, as netCDF-C reads it (#2433).
//!
//! `netcdf4_unlimited_longer_variable.nc` was written by netCDF4-python 1.7.4
//! (netCDF-C 4.9.3), which extends each variable only as far as it is
//! written: the `time` coordinate holds 2 records, `a` 3, `b` 5, `c` 3, `nf` 1
//! and `d` 4, and on the second unlimited dimension `rec`, whose scale holds
//! none, `r` 1 and `g/s` 4. netCDF-C reads `time` as 5 and `rec` as 4, and
//! every variable at that length, with the values recorded in the fixtures'
//! NOTICE.md. Before, `time` was its coordinate's 2 records and `rec` 0, and
//! records past those could not be read.
//!
//! One known divergence: on `d(y, time)`, whose record axis is last,
//! netCDF-C 4.9.3 lays out a read of more than one row wrongly. `d[:, :]`
//! comes back as `[[300, 301, 302, 303, 304], [305, 306, 307, -1, -1]]`,
//! because `NC4_get_vars` fills the tail of the buffer in one block, which
//! is right only when the unlimited axis comes first. Its one-row reads,
//! `[300, 301, 302, 303, -1]` and `[304, 305, 306, 307, -1]`, are right,
//! and Fieldglass reads `d` as those two rows. The evidence is in NOTICE.md.

use std::ops::Range;

use fieldglass::netcdf::{NetcdfArrays, NetcdfReader};
use fieldglass::{DecodeOptions, Selection, Session, Values};
use fieldglass_core::array::ArraySource;

const FILE: &[u8] =
    include_bytes!("../../fieldglass-netcdf/tests/fixtures/netcdf4_unlimited_longer_variable.nc");

/// `rec` with its pure dimension's scale resized to 7 past its variables'
/// 1 and 4 records, and `stn` with a string coordinate of 3 records and two
/// variables of 1: `v`, and `m`, whose `missing_value` is its Fill Value
/// message and whose `_FillValue` attribute is another value.
const SCALES: &[u8] =
    include_bytes!("../../fieldglass-netcdf/tests/fixtures/netcdf4_unlimited_scale_extents.nc");

fn arrays() -> NetcdfArrays {
    arrays_of(FILE)
}

fn arrays_of(file: &[u8]) -> NetcdfArrays {
    NetcdfArrays::open(NetcdfReader::from_bytes(file.to_vec()).expect("opens")).expect("lists")
}

/// The whole of `array` through the array seam, on the shape the group gives it.
fn whole(source: &NetcdfArrays, array: &str) -> Vec<Option<f64>> {
    let shape = shape_of(source, array);
    let region: Vec<Range<u64>> = shape.iter().map(|&n| 0..n).collect();
    source
        .read_region(array, &region)
        .unwrap_or_else(|e| panic!("{array} reads: {e}"))
}

fn shape_of(source: &NetcdfArrays, array: &str) -> Vec<u64> {
    let group = source.group();
    let a = group
        .arrays
        .iter()
        .find(|a| a.name == array)
        .unwrap_or_else(|| panic!("{array} listed"));
    a.dimensions
        .iter()
        .map(|n| {
            group
                .dimensions
                .iter()
                .find(|d| &d.name == n)
                .unwrap_or_else(|| panic!("{n} listed"))
                .length
        })
        .collect()
}

#[test]
fn an_unlimited_dimension_is_as_long_as_its_longest_variable() {
    let session = Session::open(FILE.to_vec()).expect("the file opens");
    let dimensions: Vec<(String, u64)> = session
        .dimensions()
        .into_iter()
        .map(|d| (d.name, d.length))
        .collect();
    for want in [("time", 5), ("y", 2), ("x", 3), ("rec", 4)] {
        assert!(
            dimensions.contains(&(want.0.to_string(), want.1)),
            "{want:?} in {dimensions:?}"
        );
    }
    let source = arrays();
    for (name, shape) in [
        ("time", vec![5]),
        ("a", vec![5, 2, 3]),
        ("b", vec![5, 2, 3]),
        ("c", vec![5, 2, 3]),
        ("nf", vec![5]),
        ("d", vec![2, 5]),
        ("r", vec![4]),
        ("g/s", vec![4]),
    ] {
        assert_eq!(shape_of(&source, name), shape, "{name}");
    }
    assert!(session.left_out().is_empty(), "{:?}", session.left_out());
}

#[test]
fn a_variable_reads_past_its_own_records_as_its_fill_value() {
    let source = arrays();
    // `b` holds all 5 records.
    let b = whole(&source, "b");
    assert_eq!(
        b,
        (100..130).map(|v| Some(f64::from(v))).collect::<Vec<_>>()
    );
    // `a` holds 3, and its records 4 and 5 are its `_FillValue`, -999, masked.
    let a = whole(&source, "a");
    let mut want: Vec<Option<f64>> = (0..18).map(|v| Some(f64::from(v))).collect();
    want.extend([None; 12]);
    assert_eq!(a, want);
    // `c` has no `_FillValue`: past its 3 records it is netCDF's default
    // float fill, which is masked, as `ncdump` and netCDF4-python mask it
    // (#2496).
    let c = whole(&source, "c");
    let mut want: Vec<Option<f64>> = (200..218).map(|v| Some(f64::from(v))).collect();
    want.extend([None; 12]);
    assert_eq!(c, want);
    // `nf` was made with no fill value: netCDF-C reads it past its record as
    // the default short fill, not as HDF5's zero, and that is masked too.
    assert_eq!(whole(&source, "nf"), [Some(3.0), None, None, None, None]);
    // The record axis last: `d(y, time)` holds 4 records of each row, and
    // the fifth of each is fill. netCDF-C reads this whole region as
    // `[300, 301, 302, 303, 304, 305, 306, 307, -1, -1]`, a known
    // divergence where netCDF-C is wrong (see the module doc).
    assert_eq!(
        whole(&source, "d"),
        [300, 301, 302, 303, -1, 304, 305, 306, 307, -1].map(|v| (v >= 0).then_some(f64::from(v)))
    );
    // `rec` has no coordinate; `r` at the root holds 1 record, and `g/s` in
    // the nested group 4.
    assert_eq!(whole(&source, "r"), [Some(1.0), None, None, None]);
    assert_eq!(whole(&source, "g/s"), [1.0, 2.0, 3.0, 4.0].map(Some));
    // The coordinate holds 2 records; past them it is netCDF's default
    // double fill, as netCDF-C reads it, masked (#2496).
    assert_eq!(
        whole(&source, "time"),
        [Some(0.0), Some(6.0), None, None, None]
    );
}

#[test]
fn a_region_reads_the_part_the_dataset_holds_and_fill_past_it() {
    let source = arrays();
    // A region inside `a`'s own records reads as before.
    assert_eq!(
        source.read_region("a", &[1..2, 0..2, 1..3]).expect("reads"),
        [7.0, 8.0, 10.0, 11.0].map(Some)
    );
    // One across the end of its records: record 3 (index 2), then fill.
    assert_eq!(
        source.read_region("a", &[2..4, 1..2, 0..2]).expect("reads"),
        [Some(15.0), Some(16.0), None, None]
    );
    // One wholly past them.
    assert_eq!(
        source.read_region("a", &[4..5, 0..1, 0..3]).expect("reads"),
        [None, None, None]
    );
    // An empty region past them has no values.
    assert!(
        source
            .read_region("a", &[4..4, 0..2, 0..3])
            .expect("reads")
            .is_empty()
    );
    // On the record axis last, a column across the end.
    assert_eq!(
        source.read_region("d", &[0..2, 3..5]).expect("reads"),
        [Some(303.0), None, Some(307.0), None]
    );
    // Past the listed length is still refused.
    for region in [
        vec![0..6, 0..2, 0..3],
        vec![5..6, 0..2, 0..3],
        vec![0..5, 0..3, 0..3],
        vec![0..5, 0..2],
    ] {
        assert!(
            source.read_region("a", &region).is_err(),
            "{region:?} is refused"
        );
    }
}

/// The variable at `name` in the session's list.
fn variable(session: &Session, name: &str) -> fieldglass::VariableInfo {
    session
        .variables()
        .into_iter()
        .find(|v| v.name == name)
        .unwrap_or_else(|| panic!("{name} listed"))
}

fn f32_values(values: &Values) -> Vec<f32> {
    match values {
        Values::F32(values) => values.clone(),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_slice_past_a_variables_records_draws_as_fill() {
    let session = Session::open(FILE.to_vec()).expect("the file opens");
    let a = variable(&session, "a");
    let b = variable(&session, "b");
    let c = variable(&session, "c");
    let slice = |v: &fieldglass::VariableInfo, record: u32| {
        session
            .decode_slice(
                v.index,
                v.default_y_dim,
                v.default_x_dim,
                &Selection::new().with_index("time", record),
                &DecodeOptions::default(),
            )
            .unwrap_or_else(|e| panic!("{} record {record}: {e}", v.name))
    };
    // `b`'s fifth record, which could not be reached before.
    let field = slice(&b, 4);
    assert_eq!(
        f32_values(&field.values),
        [124.0, 125.0, 126.0, 127.0, 128.0, 129.0]
    );
    assert_eq!(field.mask, [1; 6]);
    // `a`'s third record is its own, and its fourth and fifth are fill.
    assert_eq!(slice(&a, 2).mask, [1; 6]);
    for record in [3, 4] {
        let field = slice(&a, record);
        assert_eq!(field.mask, [0; 6], "record {record}");
    }
    // `c` has no `_FillValue`, so past its 3 records it is the default float
    // fill, which draws as a gap and not as 9.97e36 (#2496).
    let field = slice(&c, 2);
    assert_eq!(field.mask, [1; 6]);
    assert_eq!(
        f32_values(&field.values),
        [212.0, 213.0, 214.0, 215.0, 216.0, 217.0]
    );
    for record in [3, 4] {
        let field = slice(&c, record);
        assert_eq!(field.mask, [0; 6], "c record {record}");
        assert_eq!(field.stats.max, None, "c record {record}");
    }
    // Each is placed where `a`'s own records are.
    let placed = session
        .place_slice(a.index, a.default_y_dim, a.default_x_dim)
        .expect("placed");
    assert_eq!((placed.ni(), placed.nj()), (3, 2));
}

#[test]
fn the_time_axis_has_every_record() {
    let session = Session::open(FILE.to_vec()).expect("the file opens");
    let b = variable(&session, "b");
    let axis = session.axis_values(b.index, 0).expect("the axis");
    assert_eq!(axis.dimension, "time");
    assert_eq!(axis.length, 5);
    // Past the coordinate's 2 records its values are the default double
    // fill, as netCDF-C reads them, and masked (#2496). An axis's
    // coordinates are all or nothing, so one with a gap has none: the axis
    // is its own index, with no units and no dates.
    assert_eq!(axis.coordinates, None);
    assert_eq!(axis.units, None);
    assert_eq!(axis.dates, None);
    // The written records keep their values and dates beside the gaps
    // (#2535). netCDF4-python 1.7.4 reads `time` as `[0.0 6.0 -- -- --]`,
    // `hours since 2000-01-01 00:00:00`, and `num2date` gives 2000-01-01
    // 00:00 and 06:00 and three masked dates.
    let gaps = axis
        .coordinates_with_gaps
        .expect("an axis with some coordinates");
    assert_eq!(gaps.values, [0.0, 6.0, 0.0, 0.0, 0.0]);
    assert_eq!(gaps.mask, [1, 1, 0, 0, 0]);
    assert_eq!(
        gaps.units.as_deref(),
        Some("hours since 2000-01-01 00:00:00")
    );
    assert_eq!(
        (gaps.calendar, gaps.not_dated, gaps.calendar_not_dated),
        (None, None, None)
    );
    assert_eq!(
        gaps.dates.as_deref(),
        Some(
            ["2000-01-01T00:00:00", "2000-01-01T06:00:00", "", "", ""]
                .map(String::from)
                .as_slice()
        )
    );
}

/// A line along the time axis carries the written times and their dates
/// beside the gaps, as the axis does, so a host labels the line by its dates
/// (#2559). `b` is written for all 5 records, so every point has a value.
#[test]
fn a_line_along_the_time_axis_keeps_its_written_times() {
    let session = Session::open(FILE.to_vec()).expect("the file opens");
    let b = variable(&session, "b");
    let along = Selection::new().with_index("y", 0).with_index("x", 0);
    let line = session
        .decode_line(b.index, 0, &along, &DecodeOptions::default())
        .expect("a line");
    assert_eq!(line.dimension, "time");
    assert_eq!(line.mask, [1, 1, 1, 1, 1], "b has a value at every record");
    // All or nothing, as before: no coordinates and none of their fields.
    assert_eq!(line.coordinates, None);
    assert_eq!((line.coordinate_units, line.coordinate_dates), (None, None));
    let axis = session.axis_values(b.index, 0).expect("the axis");
    let gaps = line
        .coordinates_with_gaps
        .expect("a line along an axis with some coordinates");
    assert_eq!(Some(&gaps), axis.coordinates_with_gaps.as_ref());
    assert_eq!(gaps.mask, [1, 1, 0, 0, 0]);
    assert_eq!(
        gaps.dates.as_deref(),
        Some(
            ["2000-01-01T00:00:00", "2000-01-01T06:00:00", "", "", ""]
                .map(String::from)
                .as_slice()
        )
    );
    assert_eq!(gaps.vertical, None, "time is not vertical");
}

#[test]
fn a_pure_dimensions_scale_is_not_counted_and_a_string_coordinate_is() {
    let session = Session::open(SCALES.to_vec()).expect("the file opens");
    let dimensions: Vec<(String, u64)> = session
        .dimensions()
        .into_iter()
        .map(|d| (d.name, d.length))
        .collect();
    // netCDF-C reads `rec` as its longest variable, 4, and not as its
    // scale's 7; and `stn` as its string coordinate's 3 records, though
    // that coordinate is left out for its type.
    for want in [("rec", 4), ("stn", 3)] {
        assert!(
            dimensions.contains(&(want.0.to_string(), want.1)),
            "{want:?} in {dimensions:?}"
        );
    }
    assert!(
        session.left_out().iter().any(|l| l.name == "stn"),
        "{:?}",
        session.left_out()
    );
    let source = arrays_of(SCALES);
    assert_eq!(whole(&source, "r"), [Some(1.0), None, None, None]);
    assert_eq!(whole(&source, "s"), [1.0, 2.0, 3.0, 4.0].map(Some));
    assert_eq!(whole(&source, "v"), [Some(5.0), None, None]);
    // Past its record `m` is its Fill Value message, -999, which is its
    // `missing_value`; its `_FillValue` attribute is -5. Both mask.
    assert_eq!(whole(&source, "m"), [Some(7.0), None, None]);
}

/// The #2433 file through a source that reads one value short of `time`'s
/// length, as no reader should: a list of the wrong length could not be
/// one entry per index, so the axis has no coordinates with gaps either.
struct ShortTime(NetcdfArrays);

impl ArraySource for ShortTime {
    fn group(&self) -> &fieldglass_core::array::Group {
        self.0.group()
    }

    fn read_region(
        &self,
        array: &str,
        region: &[Range<u64>],
    ) -> Result<Vec<Option<f64>>, fieldglass_core::FieldglassError> {
        let mut values = self.0.read_region(array, region)?;
        if array == "time" {
            values.pop();
        }
        Ok(values)
    }

    fn unpacking(
        &self,
        array: &str,
        region: &[Range<u64>],
    ) -> Option<fieldglass_core::array::CfUnpacking> {
        self.0.unpacking(array, region)
    }
}

#[test]
fn a_time_read_short_of_its_length_has_no_gaps_to_show() {
    let full = fieldglass::axis_values(&arrays(), "b", 0).expect("the axis");
    assert!(full.coordinates_with_gaps.is_some(), "the control");
    let short = fieldglass::axis_values(&ShortTime(arrays()), "b", 0).expect("the axis");
    assert_eq!(short.length, 5);
    assert_eq!(
        (short.coordinates, short.coordinates_with_gaps),
        (None, None)
    );
}

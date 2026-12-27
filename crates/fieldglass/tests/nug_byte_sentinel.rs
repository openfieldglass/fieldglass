//! A netCDF `byte` read as unsigned by its valid range (#2570) takes a
//! `_FillValue` or `missing_value` stated as an unsigned byte, 128 to 255,
//! as the stored byte whose bits it is, masks it, and reports the repair
//! (#2596), on the classic and the NetCDF-4 backings alike, in the raw
//! decode, the CF rule and coordinate placement.
//!
//! The fixtures were written by `tools/build_netcdf_nug_byte_fixture.py`
//! with netCDF4-python 1.7.4 (netCDF-C 4.9.3) and h5py 3.16.0; what
//! netCDF4-python reads from them is recorded in their NOTICE.md. It reads
//! every byte here as signed and ignores each bound and sentinel stated
//! past a byte ("cannot be safely cast"), so it reads `nb` as
//! `[-1, 0, 5, -128, 127, -2]` and places `lat2` at -90.5 to -92, past the
//! pole. That is the divergence #2570 accepted for the bounds; Fieldglass
//! reads the sentinel in the same view as the bounds.

use std::ops::Range;

use fieldglass::Session;
use fieldglass::netcdf::{NetcdfArrays, NetcdfReader};
use fieldglass_core::ReaderAction;
use fieldglass_core::array::ArraySource;
use fieldglass_core::cf::coordinate_plane;

const CLASSIC: &[u8] =
    include_bytes!("../../fieldglass-netcdf/tests/fixtures/netcdf_nug_byte_classic.nc");
const NETCDF4: &[u8] = include_bytes!("../../fieldglass-netcdf/tests/fixtures/netcdf4_nug_byte.nc");

fn arrays(file: &[u8]) -> NetcdfArrays {
    NetcdfArrays::open(NetcdfReader::from_bytes(file.to_vec()).expect("opens")).expect("lists")
}

/// Every cell of a variable on `x`.
const WHOLE: Range<u64> = 0..6;

fn raw(source: &NetcdfArrays, array: &str) -> Vec<Option<f64>> {
    source
        .read_region(array, std::slice::from_ref(&WHOLE))
        .unwrap_or_else(|e| panic!("{array} reads: {e}"))
}

fn physical(source: &NetcdfArrays, array: &str) -> Vec<Option<f64>> {
    source
        .read_region_physical(array, std::slice::from_ref(&WHOLE))
        .unwrap_or_else(|e| panic!("{array} reads: {e}"))
}

/// A read, `None` being a masked cell.
fn cells(values: [Option<f64>; 6]) -> Vec<Option<f64>> {
    values.to_vec()
}

/// Each finding of `rule`: its variable, object, found and used values.
fn found(source: &NetcdfArrays, rule: &str) -> Vec<[String; 4]> {
    source
        .findings()
        .into_iter()
        .filter(|f| f.rule().id() == rule)
        .map(|f| {
            [
                f.location().variable.clone().unwrap_or_default(),
                f.object().unwrap_or_default().to_string(),
                f.found().unwrap_or_default().to_string(),
                f.used().unwrap_or_default().to_string(),
            ]
        })
        .collect()
}

fn row(var: &str, attribute: &str, found: &str, used: &str) -> [String; 4] {
    [
        var.to_string(),
        format!("attribute \"{attribute}\""),
        found.to_string(),
        used.to_string(),
    ]
}

/// What both backings hold: `nb`, `nbm`, `nbu` and the grid `c` on the byte
/// latitude `lat2`, and the coordinates `lat3` and `ulat` with two
/// unsigned sentinels each.
fn check(name: &str, file: &[u8]) -> NetcdfArrays {
    let source = arrays(file);
    let (some, none) = (Some, None);
    // `missing_value` 255 is the stored -1: masked raw and physical, and
    // every other value read as unsigned.
    assert_eq!(
        raw(&source, "nb"),
        cells([
            none,
            some(0.0),
            some(5.0),
            some(-128.0),
            some(127.0),
            some(-2.0)
        ]),
        "{name}: nb raw"
    );
    assert_eq!(
        physical(&source, "nb"),
        cells([
            none,
            some(0.0),
            some(5.0),
            some(128.0),
            some(127.0),
            some(254.0)
        ]),
        "{name}: nb physical"
    );
    // The decode masks the first `missing_value`, 254 (-2), and the CF
    // rule the rest it can: 128 (-128). 300 is no byte and masks nothing.
    assert_eq!(
        raw(&source, "nbm"),
        cells([
            none,
            some(-128.0),
            some(-1.0),
            some(0.0),
            some(1.0),
            some(2.0)
        ]),
        "{name}: nbm raw"
    );
    assert_eq!(
        physical(&source, "nbm"),
        cells([none, none, some(255.0), some(0.0), some(1.0), some(2.0)]),
        "{name}: nbm physical"
    );
    // `_Unsigned` "false" reads the byte as signed: 255 is no byte, and
    // nothing is masked.
    let signed = cells([
        some(-1.0),
        some(0.0),
        some(5.0),
        some(-128.0),
        some(127.0),
        some(-2.0),
    ]);
    assert_eq!(raw(&source, "nbu"), signed, "{name}: nbu raw");
    assert_eq!(physical(&source, "nbu"), signed, "{name}: nbu physical");
    // A byte latitude: stored -1 is missing, -2 to -4 are 254 to 252,
    // scaled by 0.5 from -90.
    let lat2 = coordinate_plane(&source, "lat2").expect("placed");
    assert!(lat2[0].is_nan(), "{name}: {lat2:?}");
    assert_eq!(lat2[1..], [37.0, 36.5, 36.0], "{name}: lat2");
    // Two unsigned sentinels on a coordinate: the decode masks the first,
    // 254, and placement reads the second, 255, as the stored -1 itself,
    // as the CF rule does. Before, -1 was placed at 37.5.
    let lat3 = coordinate_plane(&source, "lat3").expect("placed");
    assert!(lat3[0].is_nan() && lat3[1].is_nan(), "{name}: {lat3:?}");
    assert_eq!(lat3[2..], [36.5, 36.0], "{name}: lat3");
    // The same on an `_Unsigned` short (#2550): 65535 is -1, which was
    // placed at 65.535 degrees north.
    let ulat = coordinate_plane(&source, "ulat").expect("placed");
    assert!(ulat[0].is_nan() && ulat[1].is_nan(), "{name}: {ulat:?}");
    assert!(
        (ulat[2] - 35.0).abs() < 1e-5 && (ulat[3] - 35.001).abs() < 1e-5,
        "{name}: {ulat:?}"
    );
    source
}

/// The repairs both backings report, in the view's order.
fn common_repairs() -> Vec<[String; 4]> {
    vec![
        row("nb", "missing_value", "255", "-1"),
        row("nbm", "missing_value", "254", "-2"),
        row("nbm", "missing_value", "128", "-128"),
        row("lat2", "missing_value", "255", "-1"),
        row("lat3", "missing_value", "254", "-2"),
        row("lat3", "missing_value", "255", "-1"),
        row("ulat", "missing_value", "65534", "-2"),
        row("ulat", "missing_value", "65535", "-1"),
    ]
}

/// The out-of-type entries both backings report: `nbm`'s 300, and `nbu`'s,
/// which `_Unsigned` reads as signed.
fn common_out_of_type() -> Vec<[String; 4]> {
    vec![
        row("nbm", "missing_value", "300", ""),
        row("nbu", "missing_value", "255", ""),
        row("nbu", "valid_range", "255", ""),
    ]
}

#[test]
fn a_classic_byte_read_as_unsigned_by_its_range_masks_an_unsigned_sentinel() {
    let source = check("classic", CLASSIC);
    assert_eq!(
        found(&source, "netcdf.attribute.unsigned-sentinel"),
        common_repairs()
    );
    assert_eq!(
        found(&source, "cf.attribute.value-of-type"),
        common_out_of_type()
    );
    for f in source.findings() {
        if f.rule().id() == "netcdf.attribute.unsigned-sentinel" {
            assert_eq!(f.action(), ReaderAction::Repaired, "{f:?}");
        }
    }
    let nb = source
        .findings()
        .into_iter()
        .find(|f| f.rule().id() == "netcdf.attribute.unsigned-sentinel")
        .expect("a repair");
    assert_eq!(
        nb.message(),
        "missing_value 255 is stated as an unsigned value on the byte \"nb\", read as unsigned \
         by its valid range, which is no value of its stored type; read as the stored value -1"
    );
    // The same through a `Session`, which a host reads them from.
    let session = Session::open(CLASSIC.to_vec()).expect("opens");
    let wire = session
        .findings()
        .into_iter()
        .filter(|f| f.rule() == "netcdf.attribute.unsigned-sentinel")
        .count();
    assert_eq!(wire, 8);
}

#[test]
fn a_netcdf4_byte_read_as_unsigned_by_its_range_masks_an_unsigned_sentinel() {
    let source = check("netcdf4", NETCDF4);
    // `hnb`'s `short` `_FillValue` of 255, which h5py wrote, is the stored
    // -1 the decode reads as its fill.
    let (some, none) = (Some, None);
    assert_eq!(
        raw(&source, "hnb"),
        cells([
            none,
            some(0.0),
            some(5.0),
            some(-128.0),
            some(127.0),
            some(-2.0)
        ]),
    );
    assert_eq!(
        physical(&source, "hnb"),
        cells([
            none,
            some(0.0),
            some(5.0),
            some(128.0),
            some(127.0),
            some(254.0)
        ]),
    );
    // In the view's order, which in a NetCDF-4 file is by name.
    let mut repairs = common_repairs();
    repairs.push(row("hnb", "_FillValue", "255", "-1"));
    repairs.sort_by(|a, b| a[0].cmp(&b[0]));
    assert_eq!(
        found(&source, "netcdf.attribute.unsigned-sentinel"),
        repairs
    );
    assert_eq!(
        found(&source, "cf.attribute.value-of-type"),
        common_out_of_type()
    );
}

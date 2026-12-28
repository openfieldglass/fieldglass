//! `_Unsigned = "true"` on a signed integer variable reads its stored bits
//! as unsigned (#2550), on the classic and the NetCDF-4 backings alike.
//!
//! The fixtures were written by `tools/build_netcdf_unsigned_fixture.py`
//! with netCDF4-python 1.7.4 (netCDF-C 4.9.3) and h5py 3.16.0, and by
//! `tools/build_netcdf_unsigned_unwritten_fixture.py` with netCDF4-python
//! 1.7.6 (netCDF-C 4.10.1). Every expected physical value here is what
//! netCDF4-python 1.7.6 reads, recorded in the fixtures' NOTICE.md:
//!
//! - the values are unsigned (-32767 in a `short` is 32769);
//! - with no `_FillValue`, the stored type's default fill is masked as the
//!   bits it is stored as, so 32769 in a `short`, as a cell nobody wrote
//!   holds (#2612). netCDF4-python 1.7.5.1 and earlier mask none. A byte
//!   has none masked, and the unsigned type's default (65535 in a
//!   `ushort`) is data;
//! - `_FillValue`, `missing_value`, `valid_range`, `valid_min` and
//!   `valid_max` are stated in the stored type and read as unsigned too,
//!   compared exactly on the stored values, 64-bit ones included;
//! - `scale_factor` and `add_offset` apply to the unsigned value;
//! - only the text `true` or `True` turns the view on.
//!
//! The raw read gives the codes netCDF4-python gives with scaling off, with
//! the same cells masked, so the raw and physical reads agree.
//!
//! One known divergence from 1.7.4 alone, and two from 1.7.6.
//! netCDF4-python 1.7.4 masks -127 in `bfalse` and `bTRUE`, bytes it reads
//! as signed with no `_FillValue`, as it does any byte in fill mode
//! (#2562); 1.7.6 masks none (Unidata/netcdf4-python#1545). The netCDF
//! attribute conventions say a byte with no `_FillValue` has every value
//! valid, and `ncdump` assumes no default fill for a byte, so Fieldglass
//! keeps -127 as data, as 1.7.6 does. And `mvu`'s
//! `missing_value` is an `int` 65534 (both files) and `hf`'s `_FillValue`
//! an `int` 65535 (the NetCDF-4 file), neither a value of the variable's
//! `short`. netCDF4-python ignores both ("cannot be safely cast") and
//! reads 65534 and 65535 as data, and for `hf` masks the default fill in
//! its place, so 1.7.6 reads `hf` as `65535, --, 1, 2`. Fieldglass
//! takes each as the unsigned value it states, masks it, and reports the
//! repair as a `netcdf.attribute.unsigned-sentinel` finding; `hf` then has
//! a `_FillValue`, so its default fill, 32769, is data.

use std::ops::Range;

use fieldglass::netcdf::{NetcdfArrays, NetcdfReader};
use fieldglass::{DecodeOptions, Selection, Session, Values};
use fieldglass_core::array::ArraySource;
use fieldglass_core::cf::{coordinate_plane, slice_placement};
use fieldglass_core::{GridGeometry, ReaderAction};

const CLASSIC: &[u8] =
    include_bytes!("../../fieldglass-netcdf/tests/fixtures/netcdf_unsigned_classic.nc");
const NETCDF4: &[u8] = include_bytes!("../../fieldglass-netcdf/tests/fixtures/netcdf4_unsigned.nc");
const UNWRITTEN_CLASSIC: &[u8] =
    include_bytes!("../../fieldglass-netcdf/tests/fixtures/netcdf_unsigned_unwritten_classic.nc");
const UNWRITTEN_NETCDF4: &[u8] =
    include_bytes!("../../fieldglass-netcdf/tests/fixtures/netcdf4_unsigned_unwritten.nc");

/// 2^64, which `u64::MAX` and its neighbors widen to.
const U64_TOP: f64 = 18_446_744_073_709_551_616.0;

fn arrays(file: &[u8]) -> NetcdfArrays {
    NetcdfArrays::open(NetcdfReader::from_bytes(file.to_vec()).expect("opens")).expect("lists")
}

/// Every cell of a variable on `x`.
const WHOLE: Range<u64> = 0..4;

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

/// Each cell of a read, `None` where it is masked.
type Cells = Vec<Option<f64>>;

fn cells(values: [f64; 4]) -> Cells {
    values.map(Some).to_vec()
}

/// What both backings hold in the variables they share: each one's raw
/// read, then its physical read.
fn check_common(name: &str, file: &[u8]) {
    let source = arrays(file);
    let want: &[(&str, Cells, Cells)] = &[
        // The stored default fill, read as 32769, is masked (#2612).
        (
            "su",
            vec![None, Some(1.0), Some(2.0), Some(3.0)],
            vec![None, Some(1.0), Some(2.0), Some(3.0)],
        ),
        // The unsigned short default fill, 65535, is data as well.
        (
            "sneg",
            cells([-1.0, -2.0, 1.0, 2.0]),
            cells([65535.0, 65534.0, 1.0, 2.0]),
        ),
        (
            "bu",
            cells([-127.0, -1.0, 1.0, 2.0]),
            cells([129.0, 255.0, 1.0, 2.0]),
        ),
        (
            "iu",
            vec![None, Some(-1.0), Some(1.0), Some(2.0)],
            vec![None, Some(4_294_967_295.0), Some(1.0), Some(2.0)],
        ),
        // A `_FillValue` of -1 masks 65535, and stands in for the default
        // fill, which is data.
        (
            "sf",
            vec![None, Some(-32767.0), Some(1.0), Some(2.0)],
            vec![None, Some(32769.0), Some(1.0), Some(2.0)],
        ),
        (
            "bf",
            vec![None, Some(-127.0), Some(1.0), Some(2.0)],
            vec![None, Some(129.0), Some(1.0), Some(2.0)],
        ),
        // A `missing_value` is no `_FillValue`: the default fill is masked
        // as well.
        (
            "smv",
            vec![None, None, Some(1.0), Some(2.0)],
            vec![None, None, Some(1.0), Some(2.0)],
        ),
        // `valid_range` 1 and -3 is 1 to 65533: 65534 is out of it.
        (
            "svr",
            cells([-2.0, -3.0, 1.0, 2.0]),
            vec![None, Some(65533.0), Some(1.0), Some(2.0)],
        ),
        (
            "svmin",
            cells([-2.0, -3.0, 1.0, 2.0]),
            vec![Some(65534.0), Some(65533.0), None, Some(2.0)],
        ),
        (
            "svmax",
            cells([-2.0, -3.0, 1.0, 2.0]),
            vec![None, Some(65533.0), Some(1.0), Some(2.0)],
        ),
        // Unpacked from the unsigned value: 65535 / 2 + 10. The default
        // fill is masked before it is unpacked.
        (
            "ssc",
            vec![Some(-1.0), None, Some(1.0), Some(2.0)],
            vec![Some(32777.5), None, Some(10.5), Some(11.0)],
        ),
        // Not `true` or `True`: signed, and the default fill is masked.
        (
            "sfalse",
            vec![None, Some(1.0), Some(2.0), Some(3.0)],
            vec![None, Some(1.0), Some(2.0), Some(3.0)],
        ),
        (
            "sTRUE",
            vec![None, Some(1.0), Some(2.0), Some(3.0)],
            vec![None, Some(1.0), Some(2.0), Some(3.0)],
        ),
        // Signed too, but a byte with no `_FillValue` has no default fill
        // (#2562): the netCDF attribute conventions take every byte value
        // as valid, and `ncdump` assumes none. netCDF4-python 1.7.4 masks
        // the -127, a known divergence fixed in 1.7.6.
        (
            "bfalse",
            cells([-127.0, 1.0, 2.0, 3.0]),
            cells([-127.0, 1.0, 2.0, 3.0]),
        ),
        (
            "bTRUE",
            cells([-127.0, 1.0, 2.0, 3.0]),
            cells([-127.0, 1.0, 2.0, 3.0]),
        ),
    ];
    for (array, stored, unsigned) in want {
        assert_eq!(&raw(&source, array), stored, "{name}: {array} raw");
        assert_eq!(
            &physical(&source, array),
            unsigned,
            "{name}: {array} physical"
        );
    }

    // The repair of `mvu`'s `missing_value`, masked and reported.
    assert_eq!(raw(&source, "mvu"), [None, Some(1.0), Some(2.0), Some(3.0)]);
    assert_eq!(
        physical(&source, "mvu"),
        [None, Some(1.0), Some(2.0), Some(3.0)]
    );
    let repaired = repairs(&source);
    let mvu = repaired
        .iter()
        .find(|(variable, ..)| variable == "mvu")
        .unwrap_or_else(|| panic!("{name}: mvu's repair is reported: {repaired:?}"));
    assert_eq!(
        mvu,
        &(
            "mvu".to_string(),
            "attribute \"missing_value\"".to_string(),
            "65534".to_string(),
            "-2".to_string(),
            "missing_value 65534 is stated as an unsigned value on the _Unsigned short \"mvu\", \
             which is no value of its stored type; read as the stored value -2"
                .to_string(),
        ),
        "{name}"
    );

    // The reader's own physical decode and a region read agree.
    let reader = NetcdfReader::from_bytes(file.to_vec()).expect("opens");
    let view = reader.view().expect("view");
    let su = view.vars.iter().find(|v| v.name() == "su").expect("su");
    assert_eq!(
        reader
            .decode_variable_physical(su.decode_index)
            .expect("decodes"),
        [None, Some(1.0), Some(2.0), Some(3.0)],
        "{name}: decode_variable_physical"
    );
    assert_eq!(
        source
            .read_region_physical("sneg", std::slice::from_ref(&(0..2)))
            .expect("reads"),
        [Some(65535.0), Some(65534.0)],
        "{name}: region"
    );
    // A coordinate is placed from the unsigned value too.
    // The default fill, masked, is no position.
    let placed = coordinate_plane(&source, "ssc").expect("placed");
    assert!(
        placed[1].is_nan() && [placed[0], placed[2], placed[3]] == [32777.5, 10.5, 11.0],
        "{name}: coordinate {placed:?}"
    );
    // A grid is placed from unsigned axes: `lat` 35 and 35.001 degrees,
    // `lon` 40 to 40.002, which read signed would be -30.536 and -25.536 on.
    // Scaled in `f64` by the `float` 0.001, so a hair past netCDF4-python's
    // `float` arithmetic.
    let GridGeometry::LatLon(grid) = slice_placement(&source, "t", 0, 1)
        .expect("placed")
        .geometry
    else {
        panic!("{name}: t is a lat/lon grid");
    };
    let close = |a: f64, b: f64| (a - b).abs() < 1e-5;
    assert!(
        close(grid.lat_first, 35.0)
            && close(grid.lat_last, 35.001)
            && close(grid.lon_first, 40.0)
            && close(grid.lon_last, 40.002),
        "{name}: {grid:?}"
    );
    // 2-D coordinates, read as a curvilinear grid reads them: `lat2` 35 to
    // 35.003 degrees and `lon2` 40 to 40.003.
    for (array, first) in [("lat2", 35.0), ("lon2", 40.0)] {
        let degrees = coordinate_plane(&source, array).expect("placed");
        let want = [first, first + 0.001, first + 0.002, first + 0.003];
        assert!(
            degrees
                .iter()
                .zip(want)
                .all(|(&got, want)| close(got, want)),
            "{name}: {array} {degrees:?}"
        );
    }
}

/// Every `netcdf.attribute.unsigned-sentinel` finding: its variable, object,
/// found and used values and message. Each is a repair.
fn repairs(source: &NetcdfArrays) -> Vec<(String, String, String, String, String)> {
    source
        .findings()
        .into_iter()
        .filter(|f| f.rule().id() == "netcdf.attribute.unsigned-sentinel")
        .map(|f| {
            assert_eq!(f.action(), ReaderAction::Repaired);
            (
                f.location().variable.clone().unwrap_or_default(),
                f.object().unwrap_or_default().to_string(),
                f.found().unwrap_or_default().to_string(),
                f.used().unwrap_or_default().to_string(),
                f.message().to_string(),
            )
        })
        .collect()
}

/// Through the `Session`: the listing's valid range and a drawn slice are
/// unsigned. `g` holds -2, -3, 1, 2, -32767 and 5 with a `valid_range` of 1
/// and -3, which netCDF4-python 1.7.6 reads as `--, 65533, 1, 2, --, 5`: the
/// -32767 is the default fill.
fn check_session(name: &str, file: &[u8]) {
    let session = Session::open(file.to_vec()).expect("opens");
    let g = session
        .variables()
        .into_iter()
        .find(|v| v.name == "g")
        .expect("g listed");
    assert_eq!(g.valid_range, Some([1.0, 65533.0]), "{name}: valid range");
    let field = session
        .decode_slice(
            g.index,
            g.default_y_dim,
            g.default_x_dim,
            &Selection::new(),
            &DecodeOptions::default(),
        )
        .expect("decodes");
    assert_eq!(field.mask, [0, 1, 1, 1, 0, 1], "{name}: mask");
    let values: Vec<f64> = match &field.values {
        Values::F32(v) => v.iter().map(|&v| f64::from(v)).collect(),
        Values::F64(v) => v.clone(),
        other => panic!("{other:?}"),
    };
    assert_eq!(
        [values[1], values[2], values[3], values[5]],
        [65533.0, 1.0, 2.0, 5.0],
        "{name}: values"
    );
}

#[test]
fn a_classic_unsigned_variable_reads_as_unsigned() {
    check_common("classic", CLASSIC);
    check_session("classic", CLASSIC);
}

#[test]
fn a_netcdf4_unsigned_variable_reads_as_unsigned() {
    check_common("netcdf4", NETCDF4);
    check_session("netcdf4", NETCDF4);
    let source = arrays(NETCDF4);
    // 64-bit, widened from the unsigned bits: the stored default fill is
    // masked, compared as an integer, and -1 and -2 (the uint64 default
    // fill) are data.
    assert_eq!(
        physical(&source, "lu"),
        [None, Some(U64_TOP), Some(U64_TOP), Some(2.0)]
    );
    assert_eq!(
        raw(&source, "lu"),
        [None, Some(-1.0), Some(-2.0), Some(2.0)]
    );
    // A `_FillValue` of -2 masks that value alone, compared as an integer.
    assert_eq!(
        physical(&source, "lf"),
        vec![
            None,
            Some(9_223_372_036_854_775_810_u64 as f64),
            Some(U64_TOP),
            Some(2.0)
        ]
    );
    // An `_Unsigned` stored as a variable-length string, as h5py writes it.
    assert_eq!(raw(&source, "hv"), [None, Some(1.0), Some(2.0), Some(3.0)]);
    assert_eq!(
        physical(&source, "hv"),
        [None, Some(1.0), Some(2.0), Some(3.0)]
    );
    // 64-bit bounds, compared on the stored values: `valid_max` -3 is
    // 2^64 - 3, so -1 and -2 are past it; `valid_range` 1 and -3 leaves out
    // 0 and -2. netCDF4-python reads the same.
    assert_eq!(
        physical(&source, "lvmax"),
        [None, None, Some(U64_TOP), Some(2.0)]
    );
    assert_eq!(
        physical(&source, "lvr"),
        [None, Some(1.0), Some(U64_TOP), None]
    );
    // A `_FillValue` stated past the signed range, repaired and reported, as
    // `mvu`'s `missing_value` is.
    assert_eq!(
        raw(&source, "hf"),
        [None, Some(-32767.0), Some(1.0), Some(2.0)]
    );
    assert_eq!(
        physical(&source, "hf"),
        [None, Some(32769.0), Some(1.0), Some(2.0)]
    );
    let hf: Vec<_> = repairs(&source)
        .into_iter()
        .filter(|(variable, ..)| variable == "hf")
        .map(|(_, object, found, used, _)| (object, found, used))
        .collect();
    assert_eq!(
        hf,
        [(
            "attribute \"_FillValue\"".to_string(),
            "65535".to_string(),
            "-1".to_string()
        )]
    );
    // Those two are all: no other variable's sentinel is repaired.
    assert_eq!(repairs(&source).len(), 2);
}

/// Cells nobody wrote, in files netCDF4-python 1.7.6 wrote and reads
/// (`tools/build_netcdf_unsigned_unwritten_fixture.py`, #2612). The library
/// pre-fills each with the stored type's default fill, which `_Unsigned`
/// reads as 32769 in a `short`; 1.7.6 masks it, and so does Fieldglass, on
/// the raw read and the physical one. A byte has none masked: its unwritten
/// cell reads 129. `ur` is written in two of the four records of `t`: the
/// classic file holds the fill in the other two, and the NetCDF-4 file's
/// dataset stops at two, so a read past it gives the fill.
fn check_unwritten(name: &str, file: &[u8]) {
    let source = arrays(file);
    let mut want: Vec<(&str, Cells, Cells)> = vec![
        (
            "ub",
            cells([-1.0, 1.0, 2.0, -127.0]),
            cells([255.0, 1.0, 2.0, 129.0]),
        ),
        (
            "us",
            vec![Some(-1.0), Some(1.0), Some(2.0), None],
            vec![Some(65535.0), Some(1.0), Some(2.0), None],
        ),
        (
            "ui",
            vec![Some(-1.0), Some(1.0), Some(2.0), None],
            vec![Some(4_294_967_295.0), Some(1.0), Some(2.0), None],
        ),
        (
            "ur",
            vec![Some(-1.0), Some(1.0), None, None],
            vec![Some(65535.0), Some(1.0), None, None],
        ),
    ];
    if name == "netcdf4" {
        want.push((
            "ul",
            vec![Some(-1.0), Some(1.0), Some(2.0), None],
            vec![Some(U64_TOP), Some(1.0), Some(2.0), None],
        ));
    }
    for (array, stored, unsigned) in &want {
        assert_eq!(&raw(&source, array), stored, "{name}: {array} raw");
        assert_eq!(
            &physical(&source, array),
            unsigned,
            "{name}: {array} physical"
        );
    }
    // The records past what was written, alone.
    let past = std::slice::from_ref(&(2..4));
    assert_eq!(
        source.read_region("ur", past).expect("reads"),
        [None, None],
        "{name}: ur past"
    );
    assert_eq!(
        source.read_region_physical("ur", past).expect("reads"),
        [None, None],
        "{name}: ur past physical"
    );
    // The whole-variable decode agrees, over the variable's own extent:
    // the NetCDF-4 `ur` dataset is two records long.
    let reader = NetcdfReader::from_bytes(file.to_vec()).expect("opens");
    let view = reader.view().expect("view");
    for (array, len) in [("us", 4), ("ur", if name == "netcdf4" { 2 } else { 4 })] {
        let var = view.vars.iter().find(|v| v.name() == array).expect(array);
        let (_, _, unsigned) = want.iter().find(|(n, ..)| *n == array).expect(array);
        assert_eq!(
            reader
                .decode_variable_physical(var.decode_index)
                .expect("decodes"),
            unsigned[..len],
            "{name}: {array} decode_variable_physical"
        );
    }
}

#[test]
fn an_unwritten_cell_of_a_classic_unsigned_variable_is_masked() {
    check_unwritten("classic", UNWRITTEN_CLASSIC);
}

#[test]
fn an_unwritten_cell_of_a_netcdf4_unsigned_variable_is_masked() {
    check_unwritten("netcdf4", UNWRITTEN_NETCDF4);
}

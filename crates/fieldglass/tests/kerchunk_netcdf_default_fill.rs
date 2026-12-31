//! A kerchunk reference to a netCDF cell nobody wrote reads netCDF's default
//! fill as data (#2649).
//!
//! A netCDF variable with no `_FillValue` holds its type's default fill in a
//! cell nobody wrote. Opened as a file, Fieldglass masks it (#2496, and #2612
//! for `_Unsigned`). kerchunk 0.2.10 writes `fill_value: null` and no
//! `_FillValue` for such a variable, from `NetCDF3ToZarr` and
//! `SingleHdf5ToZarr` alike, and a reference does not record its source
//! format, so through the reference the fill reads as a value, as on any Zarr
//! array, and nothing is reported. This is a known divergence, stated in the
//! `fieldglass-zarr` crate docs. kerchunk's own read (zarr-python over
//! fsspec) gives the same unmasked values; the fixtures' NOTICE.md records
//! them.
//!
//! These tests pin that behavior. If a reference to a netCDF file is ever
//! made to mask the default fill, they fail by design: rename them and flip
//! the expected `Some(fill)` to `None`, with the owner's decision.
//!
//! The references are kerchunk's own output
//! (`tools/build_kerchunk_netcdf_default_fill_fixtures.py`, provenance in
//! `tests/fixtures/NOTICE.md`): a float `t[4]` written in cells 0 to 2, as a
//! classic and a NetCDF-4 file, and the committed #2612 `_Unsigned` fixtures
//! of `fieldglass-netcdf`, whose short `us` has cell 3 unwritten. The inputs
//! are embedded with `include_bytes!`, so the `wasm32-wasip1` run reads no
//! file.
#![cfg(all(feature = "zarr", feature = "netcdf", feature = "fetchplan"))]
// A region over a one-dimensional array is a slice of one range.
#![allow(clippy::single_range_in_vec_init)]

use fieldglass::Session;
use fieldglass::netcdf::{NetcdfArrays, NetcdfReader};
use fieldglass_core::array::ArraySource;
use fieldglass_fetchplan::{KerchunkObjects, KerchunkRefs};
use fieldglass_zarr::ZarrStore;

/// One netCDF file and kerchunk's reference to it, whose template `u` is the
/// file's name.
struct Case {
    name: &'static str,
    file: &'static [u8],
    refs: &'static str,
}

macro_rules! case {
    ($dir:literal, $name:literal) => {
        Case {
            name: $name,
            file: include_bytes!(concat!($dir, $name)),
            refs: include_str!(concat!(
                "fixtures/kerchunk_netcdf/",
                $name,
                ".kerchunk.json"
            )),
        }
    };
}

const FLOAT_CLASSIC: Case = case!("fixtures/kerchunk_netcdf/", "default_fill_classic.nc");
const FLOAT_NETCDF4: Case = case!("fixtures/kerchunk_netcdf/", "default_fill_netcdf4.nc");
const UNSIGNED_CLASSIC: Case = case!(
    "../../fieldglass-netcdf/tests/fixtures/",
    "netcdf_unsigned_unwritten_classic.nc"
);
const UNSIGNED_NETCDF4: Case = case!(
    "../../fieldglass-netcdf/tests/fixtures/",
    "netcdf4_unsigned_unwritten.nc"
);

/// netCDF's default `float` fill, `NC_FILL_FLOAT`, as the reader widens it.
const FLOAT_FILL: f64 = 9.969_21e36_f32 as f64;
/// netCDF's default `short` fill, -32767, read as `_Unsigned`.
const UNSIGNED_SHORT_FILL: f64 = 32769.0;

/// The reference, with the file under the template's name.
fn objects(case: &Case) -> KerchunkObjects<Vec<u8>> {
    let refs = KerchunkRefs::parse(case.refs).expect("the committed reference parses");
    let mut objects = KerchunkObjects::new(refs);
    objects.insert(case.name, case.file.to_vec());
    objects
}

/// `variable` in `case` reads `written` and then masks cell 3 from the
/// file, and reads `fill` there through the reference, with no finding.
fn check(case: &Case, variable: &str, written: [f64; 3], fill: f64) {
    let name = case.name;
    let from_file = [Some(written[0]), Some(written[1]), Some(written[2]), None];
    let through_reference = [
        Some(written[0]),
        Some(written[1]),
        Some(written[2]),
        Some(fill),
    ];

    let direct = NetcdfArrays::open(NetcdfReader::from_bytes(case.file.to_vec()).expect("opens"))
        .expect("lists");
    assert_eq!(
        direct
            .read_region_physical(variable, &[0..4])
            .expect("reads"),
        from_file,
        "{name}: the file"
    );

    let objects = objects(case);
    let store = ZarrStore::open(&objects).expect("the reference opens");
    assert_eq!(
        store
            .read_region_physical(variable, &[0..4])
            .expect("reads"),
        through_reference,
        "{name}: the reference"
    );
    // None, but the NetCDF-4 `ur`'s, read at the length of its unlimited
    // dimension (`kerchunk_netcdf_unlimited.rs`, #2694).
    let unlimited = |rule: &str, variable: Option<&str>| {
        rule == "zarr.dimension.length" && variable == Some("ur")
    };
    let about_the_fill = |findings: Vec<fieldglass_core::Finding>| {
        findings
            .into_iter()
            .filter(|f| !unlimited(f.rule().id(), f.location().variable.as_deref()))
            .collect::<Vec<_>>()
    };
    let findings = about_the_fill(store.findings());
    assert!(
        findings.is_empty(),
        "{name}: the store's findings {findings:?}"
    );

    // A host reads findings from a `Session`; it has none to show either.
    let session = Session::open_store(objects).expect("the reference opens");
    let findings: Vec<_> = session
        .findings()
        .into_iter()
        .filter(|f| !unlimited(f.rule(), f.location().variable.as_deref()))
        .collect();
    assert!(
        findings.is_empty(),
        "{name}: the session's findings {findings:?}"
    );
}

#[test]
fn a_reference_to_a_classic_float_reads_the_default_fill_unmasked() {
    check(&FLOAT_CLASSIC, "t", [1.0, 2.0, 3.0], FLOAT_FILL);
}

#[test]
fn a_reference_to_a_netcdf4_float_reads_the_default_fill_unmasked() {
    check(&FLOAT_NETCDF4, "t", [1.0, 2.0, 3.0], FLOAT_FILL);
}

#[test]
fn a_reference_to_a_classic_unsigned_short_reads_the_default_fill_unmasked() {
    check(
        &UNSIGNED_CLASSIC,
        "us",
        [65535.0, 1.0, 2.0],
        UNSIGNED_SHORT_FILL,
    );
}

#[test]
fn a_reference_to_a_netcdf4_unsigned_short_reads_the_default_fill_unmasked() {
    check(
        &UNSIGNED_NETCDF4,
        "us",
        [65535.0, 1.0, 2.0],
        UNSIGNED_SHORT_FILL,
    );
}

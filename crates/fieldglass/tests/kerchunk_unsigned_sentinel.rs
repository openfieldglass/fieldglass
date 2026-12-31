//! A kerchunk reference to a netCDF `_Unsigned` variable whose
//! `missing_value` is stated as the unsigned value of a stored one reads it
//! as that stored value, masks it, and reports the repair, as the file
//! opened with `fieldglass-netcdf` does (#2718).
//!
//! The file is the committed #2550 fixture
//! `fieldglass-netcdf/tests/fixtures/netcdf4_unsigned.nc`, whose `short`
//! `mvu` holds -2, 1, 2 and 3 with `_Unsigned = "true"` and an `int`
//! `missing_value` of 65534, the unsigned value of -2. Its reference is
//! kerchunk 0.2.10's own output
//! (`tools/build_kerchunk_netcdf_unsigned_sentinel_fixture.py`, provenance
//! in `tests/fixtures/NOTICE.md`), which keeps the `missing_value` in
//! `.zattrs` as the JSON number 65534. xarray 2026.7.0 reads `mvu` through
//! it as `[nan, 1, 2, 3]`, as Fieldglass does both ways. netCDF4-python
//! 1.7.4 reads the file as `[65534, 1, 2, 3]`: it does not use a sentinel
//! it "cannot be safely cast" (the `fieldglass-netcdf` fixtures' NOTICE.md
//! records that divergence).
//!
//! kerchunk 0.2.10 cannot translate the classic
//! `netcdf_unsigned_classic.nc`: `NetCDF3ToZarr` takes `mvu`'s
//! `missing_value` as the array's `fill_value`, which zarr-python 3.3.0
//! refuses for an `int16` (`OverflowError`). Its reference is built here as
//! kerchunk lays one out, the chunk the range of the file that holds `mvu`
//! and the `missing_value` the JSON number the file states.
#![cfg(all(feature = "zarr", feature = "netcdf", feature = "fetchplan"))]
// A region over a one-dimensional array is a slice of one range.
#![allow(clippy::single_range_in_vec_init)]

use fieldglass::Session;
use fieldglass::netcdf::{NetcdfArrays, NetcdfReader};
use fieldglass_core::ReaderAction;
use fieldglass_core::array::ArraySource;
use fieldglass_fetchplan::{KerchunkObjects, KerchunkRefs};
use fieldglass_zarr::ZarrStore;
use serde_json::json;

const NETCDF4: &[u8] = include_bytes!("../../fieldglass-netcdf/tests/fixtures/netcdf4_unsigned.nc");
const NETCDF4_REFS: &str =
    include_str!("fixtures/kerchunk_netcdf/netcdf4_unsigned.nc.kerchunk.json");
const CLASSIC: &[u8] =
    include_bytes!("../../fieldglass-netcdf/tests/fixtures/netcdf_unsigned_classic.nc");

const RULE: &str = "netcdf.attribute.unsigned-sentinel";

/// `mvu` as the file and the reference both read it.
const MVU: [Option<f64>; 4] = [None, Some(1.0), Some(2.0), Some(3.0)];

/// A reference to `mvu` of the classic file, as kerchunk would lay it out:
/// the one range of the file that holds its big-endian shorts.
fn classic_reference() -> KerchunkRefs {
    let stored: Vec<u8> = [-2_i16, 1, 2, 3]
        .iter()
        .flat_map(|v| v.to_be_bytes())
        .collect();
    let at: Vec<usize> = CLASSIC
        .windows(stored.len())
        .enumerate()
        .filter(|(_, w)| *w == stored.as_slice())
        .map(|(i, _)| i)
        .collect();
    assert_eq!(at.len(), 1, "one range holds mvu: {at:?}");
    let zarray = json!({
        "zarr_format": 2, "shape": [4], "chunks": [4], "dtype": ">i2",
        "compressor": null, "fill_value": null, "filters": null, "order": "C",
    });
    let zattrs = json!({
        "_ARRAY_DIMENSIONS": ["x"], "_Unsigned": "true", "missing_value": 65534,
    });
    let doc = json!({
        "version": 1,
        "templates": { "u": "file.nc" },
        "refs": {
            ".zgroup": json!({ "zarr_format": 2 }).to_string(),
            "mvu/.zarray": zarray.to_string(),
            "mvu/.zattrs": zattrs.to_string(),
            "mvu/0": ["{{u}}", at[0], stored.len()],
        },
    });
    KerchunkRefs::parse(&doc.to_string()).expect("the reference parses")
}

fn objects(refs: KerchunkRefs, name: &str, file: &[u8]) -> KerchunkObjects<Vec<u8>> {
    let mut objects = KerchunkObjects::new(refs);
    objects.insert(name, file.to_vec());
    objects
}

/// `mvu`'s repairs: variable, object, found, used and message.
fn repairs(source: &dyn ArraySource) -> Vec<[String; 5]> {
    source
        .findings()
        .into_iter()
        .filter(|f| f.rule().id() == RULE && f.location().variable.as_deref() == Some("mvu"))
        .map(|f| {
            assert_eq!(f.action(), ReaderAction::Repaired);
            [
                f.location().variable.clone().unwrap_or_default(),
                f.object().unwrap_or_default().to_string(),
                f.found().unwrap_or_default().to_string(),
                f.used().unwrap_or_default().to_string(),
                f.message().to_string(),
            ]
        })
        .collect()
}

fn repair(ty: &str) -> [String; 5] {
    [
        "mvu".to_string(),
        "attribute \"missing_value\"".to_string(),
        "65534".to_string(),
        "-2".to_string(),
        format!(
            "missing_value 65534 is stated as an unsigned value on the _Unsigned {ty} \"mvu\", \
             which is no value of its stored type; read as the stored value -2"
        ),
    ]
}

/// `mvu` read from `file` and through `refs`: the same cells, and the same
/// repair, the type named as each container names it.
fn check(what: &str, file: &[u8], refs: KerchunkRefs, name: &str) {
    let direct =
        NetcdfArrays::open(NetcdfReader::from_bytes(file.to_vec()).expect("opens")).expect("lists");
    assert_eq!(
        direct.read_region_physical("mvu", &[0..4]).expect("reads"),
        MVU,
        "{what}: the file"
    );
    assert_eq!(repairs(&direct), [repair("short")], "{what}: the file");

    let objects = objects(refs, name, file);
    let store = ZarrStore::open(&objects).expect("the reference opens");
    assert_eq!(
        store.read_region_physical("mvu", &[0..4]).expect("reads"),
        MVU,
        "{what}: the reference"
    );
    assert_eq!(repairs(&store), [repair("int16")], "{what}: the reference");
    // A repaired entry is no entry that matches no stored value.
    assert!(
        !store
            .findings()
            .iter()
            .any(|f| f.rule().id() == "cf.attribute.value-of-type"
                && f.location().variable.as_deref() == Some("mvu")),
        "{what}"
    );

    // A host's `Session` reads the reference so too.
    let session = Session::open_store(objects).expect("the reference opens");
    assert!(
        session
            .findings()
            .iter()
            .any(|f| f.rule() == RULE && f.location().variable.as_deref() == Some("mvu")),
        "{what}: {:?}",
        session.findings()
    );
}

#[test]
fn kerchunks_reference_to_a_netcdf4_unsigned_sentinel_masks_it_as_the_file_does() {
    let refs = KerchunkRefs::parse(NETCDF4_REFS).expect("the committed reference parses");
    check("netcdf4", NETCDF4, refs, "netcdf4_unsigned.nc");
}

#[test]
fn a_reference_to_a_classic_unsigned_sentinel_masks_it_as_the_file_does() {
    check("classic", CLASSIC, classic_reference(), "file.nc");
}

/// `hf`'s `_FillValue`, an `int` 65535, kerchunk writes as the array's
/// `fill_value`, cast to `<i2`: -1, which masks the stored -1 as the file's
/// repaired `_FillValue` does. The stored default fill, -32767, reads as
/// 32769 both ways: the file has a `_FillValue`, so masks no default.
#[test]
fn kerchunks_reference_to_a_netcdf4_unsigned_fill_reads_as_the_file_does() {
    let direct = NetcdfArrays::open(NetcdfReader::from_bytes(NETCDF4.to_vec()).expect("opens"))
        .expect("lists");
    let refs = KerchunkRefs::parse(NETCDF4_REFS).expect("the committed reference parses");
    let objects = objects(refs, "netcdf4_unsigned.nc", NETCDF4);
    let store = ZarrStore::open(&objects).expect("the reference opens");
    let want = [None, Some(32769.0), Some(1.0), Some(2.0)];
    assert_eq!(
        direct.read_region_physical("hf", &[0..4]).expect("reads"),
        want
    );
    assert_eq!(
        store.read_region_physical("hf", &[0..4]).expect("reads"),
        want
    );
}

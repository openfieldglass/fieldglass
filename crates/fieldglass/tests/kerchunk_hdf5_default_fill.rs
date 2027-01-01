//! A kerchunk reference to a plain HDF5 file, whose datasets' fill value
//! is HDF5's default 0 (#2777).
//!
//! kerchunk 0.2.10 writes a plain HDF5 dataset's fill value as the array's
//! `fill_value`, 0 when the file sets none, as h5py writes every dataset by
//! default, and states no `_FillValue`. A v2 array's `fill_value` is its
//! `_FillValue` when it states none, as xarray reads it, so through the
//! reference every stored 0 is missing, where the file keeps it as a value,
//! as netCDF4-python 1.7.4 reads it. The reference keeps following its own
//! `fill_value`, as xarray does, and says so with a
//! `zarr.reference.fill-value` finding on each such array. The crate docs
//! of `fieldglass-zarr` list the difference.
//!
//! `plain_hdf5_fill.h5` and its reference are built by
//! `tools/build_kerchunk_hdf5_default_fill_fixture.py` (provenance in
//! `tests/fixtures/NOTICE.md`). The inputs are embedded with
//! `include_bytes!`, so the `wasm32-wasip1` run reads no file.
#![cfg(all(feature = "zarr", feature = "netcdf", feature = "fetchplan"))]
// A region of one axis is one range.
#![allow(clippy::single_range_in_vec_init)]

use fieldglass::Session;
use fieldglass::netcdf::{NetcdfArrays, NetcdfReader};
use fieldglass_core::ReaderAction;
use fieldglass_core::array::ArraySource;
use fieldglass_fetchplan::{KerchunkObjects, KerchunkRefs};
use fieldglass_zarr::ZarrStore;

const NAME: &str = "plain_hdf5_fill.h5";
const FILE: &[u8] = include_bytes!("fixtures/kerchunk_netcdf/plain_hdf5_fill.h5");
const REFS: &str = include_str!("fixtures/kerchunk_netcdf/plain_hdf5_fill.h5.kerchunk.json");
const CLASSIC_NAME: &str = "classic_missing_zero.nc";
const CLASSIC: &[u8] = include_bytes!("fixtures/kerchunk_netcdf/classic_missing_zero.nc");
const CLASSIC_REFS: &str =
    include_str!("fixtures/kerchunk_netcdf/classic_missing_zero.nc.kerchunk.json");

/// The reference, with the file under the template's name.
fn objects() -> KerchunkObjects<Vec<u8>> {
    let refs = KerchunkRefs::parse(REFS).expect("the committed reference parses");
    let mut objects = KerchunkObjects::new(refs);
    objects.insert(NAME, FILE.to_vec());
    objects
}

/// `array`'s `cells` as the file reads them and as the reference does.
fn both(array: &str, region: &[std::ops::Range<u64>]) -> (Vec<Option<f64>>, Vec<Option<f64>>) {
    let direct =
        NetcdfArrays::open(NetcdfReader::from_bytes(FILE.to_vec()).expect("opens")).expect("lists");
    let objects = objects();
    let store = ZarrStore::open(&objects).expect("the reference opens");
    (
        direct
            .read_region_physical(array, region)
            .expect("the file reads"),
        store
            .read_region_physical(array, region)
            .expect("the reference reads"),
    )
}

/// Each of the store's findings under the new rule: its array and object.
fn default_fill_findings(source: &dyn ArraySource) -> Vec<(Option<String>, Option<String>)> {
    source
        .findings()
        .into_iter()
        .filter(|f| f.rule().id() == "zarr.reference.fill-value")
        .map(|f| {
            assert_eq!(f.action(), ReaderAction::ReadAsWritten);
            assert_eq!(f.found(), Some("0"));
            assert_eq!(f.used(), Some("0"));
            (
                f.location().variable.clone(),
                f.object().map(str::to_string),
            )
        })
        .collect()
}

#[test]
fn a_stored_zero_of_a_plain_hdf5_dataset_is_missing_through_its_reference_and_said() {
    // `g/b` holds 0 to 11, and sets no fill value.
    let (file, reference) = both("g/b", &[0..3, 0..4]);
    let stored: Vec<_> = (0..12).map(|v| Some(f64::from(v))).collect();
    assert_eq!(file, stored, "the file keeps the 0");
    let mut masked = stored.clone();
    masked[0] = None;
    assert_eq!(reference, masked, "the reference masks it, as xarray does");

    let objects = objects();
    let store = ZarrStore::open(&objects).expect("the reference opens");
    let findings = default_fill_findings(&store);
    // `z`'s numeric `_FillValue` 0 reaches the reference as its
    // `fill_value`, as a NetCDF-4 variable's does, so it is listed too,
    // though the file masks its 0 as well; the message says so.
    assert_eq!(
        findings,
        [
            (Some("g/b".to_string()), Some("g/b/.zarray".to_string())),
            (Some("z".to_string()), Some("z/.zarray".to_string())),
        ]
    );
    let message = store
        .findings()
        .into_iter()
        .find(|f| f.rule().id() == "zarr.reference.fill-value")
        .expect("listed")
        .message()
        .to_string();
    assert_eq!(
        message,
        "the fill_value 0 in \"g/b/.zarray\" of the int32 \"g/b\" is read as the array's \
         _FillValue, as xarray reads it, so a stored 0 reads as missing unless the array is a \
         coordinate, which such a fill does not mask. The file this reference points into may \
         keep those zeros as values: kerchunk writes 0 there for an HDF5 dataset that sets no \
         fill value, as 0 is HDF5's default. It writes a netCDF variable's _FillValue or \
         missing_value there too, cast to the array's type, which the file masks as well"
    );

    // A host reads it from a `Session` too.
    let session = Session::open_store(objects).expect("the reference opens");
    let rules: Vec<_> = session
        .findings()
        .into_iter()
        .filter(|f| f.rule() == "zarr.reference.fill-value")
        .map(|f| f.object().map(str::to_string))
        .collect();
    assert_eq!(
        rules,
        [
            Some("g/b/.zarray".to_string()),
            Some("z/.zarray".to_string())
        ]
    );

    // The file itself has nothing to say of either.
    let direct =
        NetcdfArrays::open(NetcdfReader::from_bytes(FILE.to_vec()).expect("opens")).expect("lists");
    assert!(default_fill_findings(&direct).is_empty());
}

#[test]
fn a_reference_whose_array_states_a_fill_value_attribute_is_not_listed() {
    // `t` states the text `_FillValue` "0", which kerchunk keeps: the
    // reference and the file both read it as 0 (#2719) and mask the stored
    // 0, and the reference's `fill_value` 0 is no default fill.
    let (file, reference) = both("t", &[0..4]);
    let expected = [None, Some(1.0), Some(2.0), Some(3.0)];
    assert_eq!(file, expected, "the file");
    assert_eq!(reference, expected, "the reference");
    let objects = objects();
    let store = ZarrStore::open(&objects).expect("the reference opens");
    assert!(
        default_fill_findings(&store)
            .iter()
            .all(|(array, _)| array.as_deref() != Some("t"))
    );
    // Nor is its `fill_value` 0 any other value than the attribute's.
    assert!(
        store
            .findings()
            .iter()
            .all(|f| f.rule().id() != "zarr.attributes.fill-value")
    );
}

#[test]
fn a_dataset_fill_value_that_is_not_the_default_is_masked_through_the_reference_unsaid() {
    // `n` sets h5py's `fillvalue=-1`, which kerchunk writes as the
    // `fill_value` and the reference cannot tell from a NetCDF-4
    // `_FillValue`: the known difference the crate docs list.
    let (file, reference) = both("n", &[0..4]);
    assert_eq!(
        file,
        [Some(-1.0), Some(0.0), Some(1.0), Some(2.0)],
        "the file"
    );
    assert_eq!(
        reference,
        [None, Some(0.0), Some(1.0), Some(2.0)],
        "the reference"
    );
    let objects = objects();
    let store = ZarrStore::open(&objects).expect("the reference opens");
    assert!(
        default_fill_findings(&store)
            .iter()
            .all(|(array, _)| array.as_deref() != Some("n"))
    );
    // `z` masks its 0 both ways: its `_FillValue` is 0.
    let (file, reference) = both("z", &[0..4]);
    assert_eq!(file, reference);
    assert_eq!(file[0], None);
}

/// A classic netCDF variable whose `missing_value` is 0 reaches the
/// reference as a `fill_value` of 0, as `NetCDF3ToZarr` moves it there and
/// drops the attribute. The file masks the stored 0 too, so the two read
/// the same; the reference cannot tell it from an HDF5 default fill, so it
/// is listed, with a message that covers it.
#[test]
fn a_classic_missing_value_of_zero_is_listed_and_read_as_the_file_reads_it() {
    let refs = KerchunkRefs::parse(CLASSIC_REFS).expect("the committed reference parses");
    let mut objects = KerchunkObjects::new(refs);
    objects.insert(CLASSIC_NAME, CLASSIC.to_vec());
    let store = ZarrStore::open(&objects).expect("the reference opens");
    let direct = NetcdfArrays::open(NetcdfReader::from_bytes(CLASSIC.to_vec()).expect("opens"))
        .expect("lists");
    let read = [None, Some(1.0), Some(2.0), Some(3.0)];
    assert_eq!(
        direct.read_region_physical("m", &[0..4]).expect("reads"),
        read
    );
    assert_eq!(
        store.read_region_physical("m", &[0..4]).expect("reads"),
        read
    );
    assert_eq!(
        default_fill_findings(&store),
        [(Some("m".to_string()), Some("m/.zarray".to_string()))]
    );
    let message = store
        .findings()
        .into_iter()
        .find(|f| f.rule().id() == "zarr.reference.fill-value")
        .expect("listed")
        .message()
        .to_string();
    assert!(
        message.contains("netCDF variable's _FillValue or missing_value")
            && message.contains("which the file masks as well"),
        "{message}"
    );
}

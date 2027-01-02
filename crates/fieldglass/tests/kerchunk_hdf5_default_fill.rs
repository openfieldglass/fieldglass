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
//! The finding is given whichever chunk of the array the reference reads
//! out of part of the file, and for an array whose chunks it holds inline,
//! or that it holds no chunk of, beside ranges of the file, and not for a
//! reference to Zarr stores whose chunks kerchunk inlined (#2785, #2803).
//!
//! `plain_hdf5_fill.h5`, `plain_hdf5_unwritten_chunk.h5`, their references
//! and `mzz_single_zarr_inline.kerchunk.json` are built by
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
const UNWRITTEN_NAME: &str = "plain_hdf5_unwritten_chunk.h5";
const UNWRITTEN: &[u8] = include_bytes!("fixtures/kerchunk_netcdf/plain_hdf5_unwritten_chunk.h5");
const UNWRITTEN_REFS: &str =
    include_str!("fixtures/kerchunk_netcdf/plain_hdf5_unwritten_chunk.h5.kerchunk.json");
const MZZ_REFS: &str =
    include_str!("fixtures/kerchunk_netcdf/mzz_single_zarr_inline.kerchunk.json");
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
         _FillValue, as xarray reads it, so a stored 0 reads as missing. In a coordinate, \
         placement still keeps its zeros, but the array's own read and its axis values mask \
         them. The file this reference points into may keep those zeros as values: kerchunk writes 0 there for an HDF5 dataset that sets no \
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

/// An HDF5 chunk no one wrote has no key in kerchunk 0.2.10's reference, so
/// `s`, whose first chunk is unwritten, holds only `s/1`, a range of the
/// file (#2785). The file reads the unwritten chunk as HDF5's fill, 0, and
/// keeps the stored 0; the reference masks both. `c` is 16 bytes, under
/// the threshold of 20 the reference was built with, so kerchunk wrote its
/// one chunk inline, beside `s`'s range. Both are listed.
#[test]
fn a_reference_whose_first_chunk_is_unwritten_or_inline_is_said() {
    let refs = KerchunkRefs::parse(UNWRITTEN_REFS).expect("the committed reference parses");
    assert!(refs.inline("s/0").is_none() && refs.range_of("s/0").is_none());
    assert!(refs.range_of("s/1").is_some());
    assert!(refs.inline("c/0").is_some());
    let mut objects = KerchunkObjects::new(refs);
    objects.insert(UNWRITTEN_NAME, UNWRITTEN.to_vec());
    let store = ZarrStore::open(&objects).expect("the reference opens");
    let direct = NetcdfArrays::open(NetcdfReader::from_bytes(UNWRITTEN.to_vec()).expect("opens"))
        .expect("lists");
    let values = |v: &[f64]| v.iter().map(|&v| Some(v)).collect::<Vec<_>>();
    let mut stored = values(&[0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 2.0, 3.0]);
    assert_eq!(
        direct.read_region_physical("s", &[0..8]).expect("reads"),
        stored,
        "the file keeps the unwritten chunk's 0 and the stored 0"
    );
    stored[..5].fill(None);
    assert_eq!(
        store.read_region_physical("s", &[0..8]).expect("reads"),
        stored,
        "the reference masks both, as xarray does"
    );
    let mut c = values(&[0.0, 1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0]);
    assert_eq!(direct.read_region_physical("c", &[0..8]).expect("reads"), c);
    c[0] = None;
    assert_eq!(store.read_region_physical("c", &[0..8]).expect("reads"), c);
    // `e`, never written, is listed too (#2803).
    assert_eq!(
        default_fill_findings(&store),
        [
            (Some("c".to_string()), Some("c/.zarray".to_string())),
            (Some("e".to_string()), Some("e/.zarray".to_string())),
            (Some("s".to_string()), Some("s/.zarray".to_string())),
        ]
    );
    let session = Session::open_store(objects).expect("the reference opens");
    let arrays: Vec<_> = session
        .findings()
        .into_iter()
        .filter(|f| f.rule() == "zarr.reference.fill-value")
        .map(|f| f.object().map(str::to_string))
        .collect();
    assert_eq!(
        arrays,
        [
            Some("c/.zarray".to_string()),
            Some("e/.zarray".to_string()),
            Some("s/.zarray".to_string())
        ]
    );
}

/// `MultiZarrToZarr` over `single_zarr` references to two Zarr v2 stores
/// inlines every chunk shorter than its threshold, 500 bytes by default, so
/// the reference holds each chunk of `t` inline and reads no range of any
/// file. `t`'s `fill_value` 0 masks its stored zeros, as a read of the
/// stores does (xarray 2026.7.0 reads them `[_, 1, 2]` and `[3, _, 5]`), so
/// nothing is listed (#2785).
#[test]
fn a_reference_to_zarr_stores_whose_chunks_are_inline_is_not_listed() {
    let objects: KerchunkObjects<Vec<u8>> = KerchunkObjects::new(
        KerchunkRefs::parse(MZZ_REFS).expect("the committed reference parses"),
    );
    assert!(objects.urls().is_empty(), "every key is inline");
    let store = ZarrStore::open(&objects).expect("the reference opens");
    assert_eq!(
        store
            .read_region_physical("t", &[0..2, 0..3])
            .expect("reads"),
        [None, Some(1.0), Some(2.0), Some(3.0), None, Some(5.0)]
    );
    assert_eq!(default_fill_findings(&store), []);
    let session = Session::open_store(objects).expect("the reference opens");
    assert!(
        session
            .findings()
            .iter()
            .all(|f| f.rule() != "zarr.reference.fill-value")
    );
}

/// An HDF5 dataset no one wrote has no chunk key in kerchunk 0.2.10's
/// reference at all: `e` is listed by its `.zarray` and `.zattrs` alone
/// (#2803). The file reads it as HDF5's fill, eight zeros, as
/// netCDF4-python 1.7.4 does; the reference reads every cell as missing,
/// as xarray 2026.7.0 does. The reference reads `s/1` out of a byte range
/// of the file, so `e` is said, as an all-inline array is.
#[test]
fn an_array_a_reference_beside_a_range_holds_no_chunk_of_is_said() {
    let refs = KerchunkRefs::parse(UNWRITTEN_REFS).expect("the committed reference parses");
    assert!(refs.inline("e/0").is_none() && refs.range_of("e/0").is_none());
    let mut objects = KerchunkObjects::new(refs);
    objects.insert(UNWRITTEN_NAME, UNWRITTEN.to_vec());
    assert_eq!(
        fieldglass::ObjectSource::list(&objects, "e/").expect("lists"),
        ["e/.zarray", "e/.zattrs"],
        "no chunk key"
    );
    let store = ZarrStore::open(&objects).expect("the reference opens");
    let direct = NetcdfArrays::open(NetcdfReader::from_bytes(UNWRITTEN.to_vec()).expect("opens"))
        .expect("lists");
    assert_eq!(
        direct.read_region_physical("e", &[0..8]).expect("reads"),
        [Some(0.0); 8],
        "the file reads HDF5's fill as data"
    );
    assert_eq!(
        store.read_region_physical("e", &[0..8]).expect("reads"),
        [None; 8],
        "the reference masks it, as xarray does"
    );
    assert!(
        default_fill_findings(&store)
            .contains(&(Some("e".to_string()), Some("e/.zarray".to_string())))
    );
    // Its message says no chunk of it is held; those of `s` and `c`, which
    // hold one, do not.
    let message = |array: &str| {
        store
            .findings()
            .into_iter()
            .find(|f| {
                f.rule().id() == "zarr.reference.fill-value"
                    && f.location().variable.as_deref() == Some(array)
            })
            .expect("listed")
            .message()
            .to_string()
    };
    let unheld = "which the file masks as well. The reference holds no chunk of this array, \
                  so each chunk reads as the fill_value, and so as missing, where the file \
                  reads a chunk nobody wrote as its fill value, 0 for an HDF5 dataset that \
                  sets none";
    assert!(message("e").ends_with(unheld), "{}", message("e"));
    assert!(message("s").ends_with("which the file masks as well"));
    assert!(message("c").ends_with("which the file masks as well"));
    let session = Session::open_store(objects).expect("the reference opens");
    assert!(session.findings().iter().any(|f| {
        f.rule() == "zarr.reference.fill-value"
            && f.object() == Some("e/.zarray")
            && f.message().ends_with(unheld)
    }));
}

/// The `.zarray` of an `f8` array with a `fill_value` of 0, one chunk of 8.
const EMPTY_ZARRAY: &str = r#"{"shape":[8],"chunks":[8],"dtype":"<f8","fill_value":0.0,"order":"C","filters":null,"compressor":null,"zarr_format":2}"#;

/// A reference holding `e`, with no chunk key, beside `others`.
fn reference_with_empty(others: &str) -> KerchunkObjects<Vec<u8>> {
    let zarray = serde_json::to_string(EMPTY_ZARRAY).expect("a string");
    let document = format!(
        r#"{{"version":1,"refs":{{".zgroup":"{{\"zarr_format\":2}}","e/.zarray":{zarray}{others}}}}}"#
    );
    KerchunkObjects::new(KerchunkRefs::parse(&document).expect("the reference parses"))
}

/// Without a byte range in the reference nothing says `e` is any part of
/// a file: a reference to Zarr stores writes no key for a chunk no one
/// wrote either, and the store reads it as the `fill_value` too (#2803).
/// So an array the reference holds no chunk of is not listed there: not
/// in a reference of its metadata alone, one whose other chunks are
/// inline, or one whose other chunks are whole objects, as `single_zarr`
/// writes them. Nor in a Zarr store that is no reference.
#[test]
fn an_array_with_no_chunk_is_not_listed_without_a_range() {
    let inline = r#","t/.zarray":"{\"shape\":[1],\"chunks\":[1],\"dtype\":\"|u1\",\"fill_value\":null,\"order\":\"C\",\"filters\":null,\"compressor\":null,\"zarr_format\":2}","t/0":"base64:AQ==""#;
    let whole = r#","t/.zarray":"{\"shape\":[1],\"chunks\":[1],\"dtype\":\"|u1\",\"fill_value\":null,\"order\":\"C\",\"filters\":null,\"compressor\":null,\"zarr_format\":2}","t/0":["part.zarr/t/0"]"#;
    for (case, others) in [("metadata only", ""), ("inline", inline), ("whole", whole)] {
        let objects = reference_with_empty(others);
        let store = ZarrStore::open(&objects).expect("the reference opens");
        assert_eq!(
            store.read_region_physical("e", &[0..8]).expect("reads"),
            [None; 8],
            "{case}"
        );
        assert_eq!(default_fill_findings(&store), [], "{case}");
        let session = Session::open_store(objects).expect("the reference opens");
        assert!(
            session
                .findings()
                .iter()
                .all(|f| f.rule() != "zarr.reference.fill-value"),
            "{case}"
        );
    }
    // A Zarr store that is no reference, whose `e` was never written: its
    // own read is the `fill_value`.
    let store = fieldglass_core::bytes::MemoryObjects::from_iter([
        (".zgroup", br#"{"zarr_format":2}"#.to_vec()),
        ("e/.zarray", EMPTY_ZARRAY.as_bytes().to_vec()),
    ]);
    let session = Session::open_store(store).expect("the store opens");
    assert!(
        session
            .findings()
            .iter()
            .all(|f| f.rule() != "zarr.reference.fill-value")
    );
}

/// Beside a byte range, an array the reference holds no chunk of is said
/// (#2803), but not one of no cells, such as kerchunk writes for an HDF5
/// dataset of shape `(0,)`: it reads no value, so none is masked. No chunk
/// is read to tell.
#[test]
fn an_array_of_no_cells_is_not_listed() {
    let others = r#","r/.zarray":"{\"shape\":[1],\"chunks\":[1],\"dtype\":\"|u1\",\"fill_value\":null,\"order\":\"C\",\"filters\":null,\"compressor\":null,\"zarr_format\":2}","r/0":["f.h5",0,1],"o/.zarray":"{\"shape\":[0],\"chunks\":[8],\"dtype\":\"<f8\",\"fill_value\":0.0,\"order\":\"C\",\"filters\":null,\"compressor\":null,\"zarr_format\":2}""#;
    let objects = reference_with_empty(others);
    let store = ZarrStore::open(&objects).expect("the reference opens");
    assert_eq!(
        default_fill_findings(&store),
        [(Some("e".to_string()), Some("e/.zarray".to_string()))]
    );
    let session = Session::open_store(objects).expect("the reference opens");
    let arrays: Vec<_> = session
        .findings()
        .into_iter()
        .filter(|f| f.rule() == "zarr.reference.fill-value")
        .map(|f| f.object().map(str::to_string))
        .collect();
    assert_eq!(arrays, [Some("e/.zarray".to_string())]);
}

/// An array's own documents are no chunk of it, however the reference
/// holds them: `e`'s `.zattrs` is a whole object, and `e` still holds no
/// chunk, beside a range, so it is listed (#2803).
#[test]
fn an_array_whose_documents_are_objects_still_holds_no_chunk() {
    let others = r#","e/.zattrs":["attrs.json"],"r/.zarray":"{\"shape\":[1],\"chunks\":[1],\"dtype\":\"|u1\",\"fill_value\":null,\"order\":\"C\",\"filters\":null,\"compressor\":null,\"zarr_format\":2}","r/0":["f.h5",0,1]"#;
    let mut objects = reference_with_empty(others);
    objects.insert("attrs.json", b"{}".to_vec());
    let store = ZarrStore::open(&objects).expect("the reference opens");
    assert_eq!(
        default_fill_findings(&store),
        [(Some("e".to_string()), Some("e/.zarray".to_string()))]
    );
}

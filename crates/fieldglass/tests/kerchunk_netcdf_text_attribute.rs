//! Two CF attributes kerchunk 0.2.10's `NetCDF3ToZarr` rewrites, read
//! through its reference and against the file (#2719).
//!
//! - `cf_packed_data.nc`: a `short` `temp` with `valid_range` 0 to 10000.
//!   kerchunk writes every attribute but `scale_factor` and `add_offset` as
//!   the text numpy prints, so the reference states `valid_range` as
//!   `"[    0 10000]"`. The store reads that text as the two numbers it
//!   holds and says so, a `cf.attribute.value-of-type` repair, so the
//!   reference masks the stored -50 and 15000 as the file does. Before
//!   #2719 the text was passed over without a word, and they read as
//!   246.875 and 1187.5.
//! - `missing_value_classic.nc`: a `short` `temp` with `_FillValue` -9999
//!   and `missing_value` -8888. kerchunk puts the `missing_value` in the
//!   array's `fill_value` and drops both attributes, so the reference no
//!   longer holds -9999 and that cell reads as data. This is a known
//!   difference, stated in the `fieldglass-zarr` crate docs; no reader of
//!   the reference can recover it, and nothing is reported.
//!
//! The references are kerchunk's own output
//! (`tools/build_kerchunk_netcdf_text_attribute_fixtures.py`, provenance in
//! `tests/fixtures/NOTICE.md`) over the committed `fieldglass-netcdf`
//! fixtures. The inputs are embedded with `include_bytes!`, so the
//! `wasm32-wasip1` run reads no file.
#![cfg(all(feature = "zarr", feature = "netcdf", feature = "fetchplan"))]

use fieldglass::Session;
use fieldglass::netcdf::{NetcdfArrays, NetcdfReader};
use fieldglass_core::ReaderAction;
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
    ($name:literal) => {
        Case {
            name: $name,
            file: include_bytes!(concat!("../../fieldglass-netcdf/tests/fixtures/", $name)),
            refs: include_str!(concat!(
                "fixtures/kerchunk_netcdf/",
                $name,
                ".kerchunk.json"
            )),
        }
    };
}

const PACKED: Case = case!("cf_packed_data.nc");
const MISSING: Case = case!("missing_value_classic.nc");

/// The reference, with the file under the template's name.
fn objects(case: &Case) -> KerchunkObjects<Vec<u8>> {
    let refs = KerchunkRefs::parse(case.refs).expect("the committed reference parses");
    let mut objects = KerchunkObjects::new(refs);
    objects.insert(case.name, case.file.to_vec());
    objects
}

/// `temp` as the file reads it and as the reference does, every cell.
fn both(case: &Case, shape: [u64; 2]) -> (Vec<Option<f64>>, Vec<Option<f64>>) {
    let region = [0..shape[0], 0..shape[1]];
    let direct = NetcdfArrays::open(NetcdfReader::from_bytes(case.file.to_vec()).expect("opens"))
        .expect("lists");
    let objects = objects(case);
    let store = ZarrStore::open(&objects).expect("the reference opens");
    (
        direct
            .read_region_physical("temp", &region)
            .expect("the file reads"),
        store
            .read_region_physical("temp", &region)
            .expect("the reference reads"),
    )
}

#[test]
fn a_reference_reads_kerchunks_text_valid_range_as_its_numbers_and_says_so() {
    let (file, reference) = both(&PACKED, [3, 4]);
    // Stored: -50, 0, 2500, 10000 / 15000, -9999, 5000, 9999 / 1, 7500,
    // 250, 10000, scaled by 0.0625 and offset by 250. The file masks the
    // fill and the two cells outside 0 to 10000.
    let expected = [
        None,
        Some(250.0),
        Some(406.25),
        Some(875.0),
        None,
        None,
        Some(562.5),
        Some(874.9375),
        Some(250.0625),
        Some(718.75),
        Some(265.625),
        Some(875.0),
    ];
    assert_eq!(file, expected, "the file");
    assert_eq!(reference, expected, "the reference");

    let objects = objects(&PACKED);
    let store = ZarrStore::open(&objects).expect("the reference opens");
    let findings = store.findings();
    let [finding] = &findings[..] else {
        panic!("one finding, not {findings:?}");
    };
    assert_eq!(finding.rule().id(), "cf.attribute.value-of-type");
    assert_eq!(finding.action(), ReaderAction::Repaired);
    assert_eq!(finding.location().variable.as_deref(), Some("temp"));
    assert_eq!(finding.object(), Some("attribute \"valid_range\""));
    assert_eq!(finding.found(), Some("[    0 10000]"));
    assert_eq!(finding.expected(), Some("numbers of int16"));
    assert_eq!(finding.used(), Some("0, 10000"));
    assert_eq!(
        finding.message(),
        "valid_range is stated as the text \"[    0 10000]\" on the int16 \"temp\", not as \
         numbers of its type; it is read as the numbers it holds, 0, 10000"
    );

    // A host reads it from a `Session`, which reads the cells the same way.
    let session = Session::open_store(objects).expect("the reference opens");
    let findings: Vec<_> = session
        .findings()
        .into_iter()
        .map(|f| (f.rule().to_string(), f.used().map(str::to_string)))
        .collect();
    assert_eq!(
        findings,
        [(
            "cf.attribute.value-of-type".to_string(),
            Some("0, 10000".to_string())
        )]
    );

    // The file states the range as numbers, so it has nothing to say.
    let direct = NetcdfArrays::open(NetcdfReader::from_bytes(PACKED.file.to_vec()).expect("opens"))
        .expect("lists");
    let findings = direct.findings();
    assert!(findings.is_empty(), "the file's findings {findings:?}");
}

#[test]
fn a_reference_without_the_dropped_fill_value_reads_that_cell_as_data() {
    let (file, reference) = both(&MISSING, [2, 3]);
    // Stored: 10, -9999, 20 / -8888, 30, -8888.
    assert_eq!(
        file,
        [Some(10.0), None, Some(20.0), None, Some(30.0), None],
        "the file masks both sentinels"
    );
    assert_eq!(
        reference,
        [
            Some(10.0),
            Some(-9999.0),
            Some(20.0),
            None,
            Some(30.0),
            None
        ],
        "the reference holds only the missing_value, as its fill_value"
    );
    let objects = objects(&MISSING);
    let store = ZarrStore::open(&objects).expect("the reference opens");
    let findings = store.findings();
    assert!(findings.is_empty(), "the reference's findings {findings:?}");
}

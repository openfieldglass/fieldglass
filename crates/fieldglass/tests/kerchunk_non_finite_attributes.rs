//! A kerchunk reference whose inline `.zattrs` writes a non-finite float as
//! Python's bare `NaN`, `Infinity` or `-Infinity` masks the cells the file
//! masks (#2800).
//!
//! kerchunk 0.2.10 writes a variable's attributes with Python's `json`,
//! which writes a NaN as the bare word `NaN`, a number JSON has no way to
//! write (RFC 8259, section 6). The whole `.zattrs` used to be refused as
//! not JSON, so the array lost every attribute in it, and a `missing_value`
//! of `[-999, NaN]` masked nothing. zarr-python 3.3.0 and xarray 2026.7.0
//! read such a reference, as Python's `json.loads` takes the word.
//!
//! The file is `fixtures/kerchunk_netcdf/non_finite_missing.nc`, a NETCDF4
//! file, and the reference is kerchunk's own output for it
//! (`tools/build_zarr_non_finite_json_fixtures.py`, provenance in
//! `tests/fixtures/NOTICE.md`): float `v(y, x)`, 2 by 2, with
//! `missing_value = [-999, NaN]`, storing 1, -999, NaN, 2; float `w(y, x)`
//! with `missing_value = [Infinity, -Infinity]`, storing 1, Infinity,
//! -Infinity, 2; and global
//! attributes `title = "NaN"` (text) and `g = NaN`. The inputs are embedded
//! with `include_bytes!`, so the `wasm32-wasip1` run reads no file.
#![cfg(all(feature = "zarr", feature = "netcdf", feature = "fetchplan"))]

use fieldglass::netcdf::{NetcdfArrays, NetcdfReader};
use fieldglass::{DecodeOptions, Selection, Session, Values};
use fieldglass_core::ReaderAction;
use fieldglass_core::array::{ArraySource, AttributeValue};
use fieldglass_fetchplan::{KerchunkObjects, KerchunkRefs};
use fieldglass_zarr::ZarrStore;

const NAME: &str = "non_finite_missing.nc";
const FILE: &[u8] = include_bytes!("fixtures/kerchunk_netcdf/non_finite_missing.nc");
const REFS: &str = include_str!("fixtures/kerchunk_netcdf/non_finite_missing.nc.kerchunk.json");

/// The reference, with the file under the template's name.
fn objects() -> KerchunkObjects<Vec<u8>> {
    let refs = KerchunkRefs::parse(REFS).expect("the committed reference parses");
    let mut objects = KerchunkObjects::new(refs);
    objects.insert(NAME, FILE.to_vec());
    objects
}

/// Cells as text, so NaN and the infinities compare.
fn cells(cells: &[Option<f64>]) -> String {
    format!("{cells:?}")
}

/// The physical values of `name`'s only plane as a `Session` decodes it.
fn plane(session: &Session, name: &str) -> String {
    let index = session
        .variables()
        .iter()
        .position(|v| v.name == name)
        .map(|i| u32::try_from(i).expect("few"))
        .unwrap_or_else(|| panic!("{name} is listed"));
    let field = session
        .decode_slice(index, 0, 1, &Selection::new(), &DecodeOptions::default())
        .unwrap_or_else(|e| panic!("{name} decodes: {e}"));
    let values = match field.values {
        Values::F32(v) => v.into_iter().map(f64::from).collect::<Vec<_>>(),
        Values::F64(v) => v,
        other => panic!("{other:?}"),
    };
    let read: Vec<Option<f64>> = values
        .into_iter()
        .zip(field.mask)
        .map(|(v, present)| (present == 1).then_some(v))
        .collect();
    cells(&read)
}

#[test]
fn a_bare_nan_missing_value_masks_what_the_file_masks() {
    let masked = cells(&[Some(1.0), None, None, Some(2.0)]);
    let direct =
        NetcdfArrays::open(NetcdfReader::from_bytes(FILE.to_vec()).expect("opens")).expect("lists");
    let store = ZarrStore::open(objects()).expect("the reference opens");
    for variable in ["v", "w"] {
        assert_eq!(
            cells(
                &direct
                    .read_region_physical(variable, &[0..2, 0..2])
                    .expect("reads")
            ),
            masked,
            "{variable}: the file"
        );
        assert_eq!(
            cells(
                &store
                    .read_region_physical(variable, &[0..2, 0..2])
                    .expect("reads")
            ),
            masked,
            "{variable}: the reference"
        );
        assert_eq!(store.attributes_not_read(variable), None, "{variable}");
    }
    // A host decodes the same cells through a `Session` either way.
    let file = Session::open(FILE.to_vec()).expect("opens");
    let reference = Session::open_store(objects()).expect("the reference opens");
    for variable in ["v", "w"] {
        assert_eq!(plane(&file, variable), masked, "{variable}: the file");
        assert_eq!(
            plane(&reference, variable),
            masked,
            "{variable}: the reference"
        );
    }
}

#[test]
fn the_global_attributes_are_read_and_the_text_nan_stays_text() {
    let store = ZarrStore::open(objects()).expect("the reference opens");
    let global = &store.group().attributes;
    let of = |name: &str| {
        global
            .iter()
            .find(|a| a.name == name)
            .map(|a| a.value.clone())
            .unwrap_or_else(|| panic!("{name} is read"))
    };
    assert_eq!(of("title"), AttributeValue::Text("NaN".to_string()));
    assert!(
        matches!(&of("g"), AttributeValue::Numbers(n) if n.len() == 1 && n[0].is_nan()),
        "{:?}",
        of("g")
    );
    assert_eq!(store.global_attributes_not_read(), None);
}

#[test]
fn each_document_that_writes_a_bare_token_is_named_by_both_readers() {
    let store = ZarrStore::open(objects()).expect("the reference opens");
    let refs = KerchunkRefs::parse(REFS).expect("parses");
    let named = |findings: Vec<fieldglass_core::Finding>| {
        let mut out: Vec<(String, String, String)> = findings
            .into_iter()
            .filter(|f| f.rule().id() == "zarr.metadata.json")
            .map(|f| {
                assert_eq!(f.action(), ReaderAction::Repaired, "{f:?}");
                (
                    f.object().unwrap_or_default().to_string(),
                    f.location().variable.clone().unwrap_or_default(),
                    f.found().unwrap_or_default().to_string(),
                )
            })
            .collect();
        out.sort();
        out
    };
    let want = vec![
        (".zattrs".to_string(), String::new(), "NaN".to_string()),
        ("v/.zattrs".to_string(), "v".to_string(), "NaN".to_string()),
        (
            "w/.zattrs".to_string(),
            "w".to_string(),
            "Infinity, -Infinity".to_string(),
        ),
    ];
    assert_eq!(named(store.findings()), want, "the store");
    // The planner's walk says the same of the same reference.
    assert_eq!(named(refs.findings()), want, "the planner");
    assert_eq!(refs.findings(), store.findings());
}

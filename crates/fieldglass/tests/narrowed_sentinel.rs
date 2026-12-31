//! A `double` `_FillValue` or `missing_value` on a netCDF `float` variable
//! is read as the nearest `float`, so it masks the stored cells that hold
//! it, and is reported as repaired (#2700), on the classic and the NetCDF-4
//! backings alike. One that rounds to zero, or past the `float` range, is
//! kept as stated, masks nothing and is reported as ignored. Through a
//! kerchunk reference to the same file the same cells are missing.
//!
//! The fixtures were written by
//! `tools/build_netcdf_narrowed_sentinel_fixture.py`; what netCDF4-python
//! 1.7.4 reads from them, which masks none of these sentinels ("cannot be
//! safely cast"), is recorded in their NOTICE.md. The CF conventions give a
//! sentinel the type of its variable (Appendix A, type D), and xarray
//! 2026.12.0 reads them as Fieldglass does (pydata/xarray#11824).
#![cfg(feature = "netcdf")]
// A region over a one-dimensional array is a slice of one range.
#![allow(clippy::single_range_in_vec_init)]

use fieldglass::netcdf::{NetcdfArrays, NetcdfReader};
use fieldglass::{DecodeOptions, ReaderAction, Selection, Session, Values};
use fieldglass_core::array::ArraySource;

const CLASSIC: &[u8] =
    include_bytes!("../../fieldglass-netcdf/tests/fixtures/netcdf_narrowed_sentinel_classic.nc");
const NETCDF4: &[u8] =
    include_bytes!("../../fieldglass-netcdf/tests/fixtures/netcdf4_narrowed_sentinel.nc");

/// netCDF's default `float` fill, `NC_FILL_FLOAT`, widened.
const DEFAULT_FILL: f64 = 9.969_209_968_386_869e36;

/// The nearest `float` to `value`, widened.
fn nearest(value: f64) -> f64 {
    f64::from(value as f32)
}

/// The physical values of `name`'s only plane as a `Session` decodes it,
/// `None` being a masked cell.
fn plane(session: &Session, name: &str) -> Vec<Option<f64>> {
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
    values
        .into_iter()
        .zip(field.mask)
        .map(|(v, present)| (present == 1).then_some(v))
        .collect()
}

/// Each `cf.attribute.value-of-type` finding a `Session` lists: its
/// variable, action, object, found and used values.
fn findings(session: &Session) -> Vec<(String, ReaderAction, String, String, String)> {
    session
        .findings()
        .into_iter()
        .filter(|f| f.rule() == "cf.attribute.value-of-type")
        .map(|f| {
            (
                f.location().variable.clone().unwrap_or_default(),
                f.action(),
                f.object().unwrap_or_default().to_string(),
                f.found().unwrap_or_default().to_string(),
                f.used().unwrap_or_default().to_string(),
            )
        })
        .collect()
}

fn repaired(
    var: &str,
    attribute: &str,
    found: &str,
    used: f64,
) -> (String, ReaderAction, String, String, String) {
    (
        var.to_string(),
        ReaderAction::Repaired,
        format!("attribute \"{attribute}\""),
        found.to_string(),
        format!("{used:?}"),
    )
}

fn ignored(
    var: &str,
    attribute: &str,
    found: &str,
    used: &str,
) -> (String, ReaderAction, String, String, String) {
    (
        var.to_string(),
        ReaderAction::Ignored,
        format!("attribute \"{attribute}\""),
        found.to_string(),
        used.to_string(),
    )
}

fn arrays(file: &[u8]) -> NetcdfArrays {
    NetcdfArrays::open(NetcdfReader::from_bytes(file.to_vec()).expect("opens")).expect("lists")
}

fn raw(source: &NetcdfArrays, name: &str) -> Vec<Option<f64>> {
    source
        .read_region(name, &[0..2, 0..2])
        .unwrap_or_else(|e| panic!("{name} reads: {e}"))
}

fn check(name: &str, file: &[u8]) {
    let session = Session::open(file.to_vec()).expect("opens");
    let (some, none) = (Some, None);
    // Both `missing_value` entries are masked: 1e20 and -999.9, each as the
    // stored `float` nearest it.
    assert_eq!(
        plane(&session, "fm"),
        [none, some(1.0), none, some(2.0)],
        "{name}: fm"
    );
    // 1e-46 rounds to zero and 1e40 past the `float` range: neither is
    // read as a `float`, so no stored zero and no largest `float` is masked.
    assert_eq!(
        plane(&session, "fz"),
        [some(0.0), some(f64::from(f32::MAX)), some(1.0), some(2.0)],
        "{name}: fz"
    );
    // A packed variable's sentinel is in its stored type, the `float` 0.1.
    assert_eq!(
        plane(&session, "fp"),
        [none, some(2.0), some(4.0), some(6.0)],
        "{name}: fp"
    );
    // A `_FillValue` that narrows is the fill: the default fill is data.
    assert_eq!(
        plane(&session, "sf"),
        [none, some(1.0), some(DEFAULT_FILL), some(2.0)],
        "{name}: sf"
    );
    // One that does not gives way to the default fill, and the zero stays.
    assert_eq!(
        plane(&session, "sz"),
        [some(0.0), some(1.0), none, some(2.0)],
        "{name}: sz"
    );

    // The raw decode masks the first `missing_value` entry and the
    // `_FillValue`, each narrowed, as the CF rule does.
    let source = arrays(file);
    assert_eq!(
        raw(&source, "fm"),
        [none, some(1.0), some(nearest(-999.9)), some(2.0)],
        "{name}: fm raw"
    );
    assert_eq!(
        raw(&source, "fp"),
        [none, some(1.0), some(2.0), some(3.0)],
        "{name}: fp raw"
    );
    assert_eq!(
        raw(&source, "sf"),
        [none, some(1.0), some(DEFAULT_FILL), some(2.0)],
        "{name}: sf raw"
    );
    assert_eq!(
        raw(&source, "sz"),
        [some(0.0), some(1.0), none, some(2.0)],
        "{name}: sz raw"
    );

    // Each is a finding: a repair naming the `float` read, or ignored.
    let mut want = vec![
        repaired("fm", "missing_value", "1e20", nearest(1e20)),
        repaired("fm", "missing_value", "-999.9", nearest(-999.9)),
        ignored("fz", "missing_value", "1e-46", ""),
        ignored("fz", "missing_value", "1e40", ""),
        repaired("fp", "missing_value", "0.1", nearest(0.1)),
        repaired("sf", "_FillValue", "1e20", nearest(1e20)),
        ignored("sz", "_FillValue", "1e-46", "9.96921e36"),
    ];
    // A NetCDF-4 file lists its variables by name.
    if name == "netcdf4" {
        want.sort_by(|a, b| a.0.cmp(&b.0));
    }
    assert_eq!(findings(&session), want, "{name}: findings");
    let messages: Vec<String> = session
        .findings()
        .into_iter()
        .filter(|f| f.rule() == "cf.attribute.value-of-type")
        .map(|f| f.message().to_string())
        .filter(|m| m.contains("\"sf\"") || m.contains("\"sz\""))
        .collect();
    assert_eq!(
        messages,
        [
            "_FillValue 1e20 on the float \"sf\" is no value of its type; it is read as the \
             nearest float, 1.0000000200408773e20",
            "_FillValue 1e-46 on the float \"sz\" is no value of its type, so no stored value \
             matches it; its default fill 9.96921e36 is masked in its place",
        ],
        "{name}: messages"
    );
}

#[test]
fn a_classic_double_sentinel_on_a_float_masks_its_nearest_float() {
    check("classic", CLASSIC);
}

#[test]
fn a_netcdf4_double_sentinel_on_a_float_masks_its_nearest_float() {
    check("netcdf4", NETCDF4);
}

/// A kerchunk reference to each file reads the same cells as missing as the
/// file opened directly, but where the reference's writer changed what the
/// file states.
///
/// The NetCDF-4 reference is kerchunk 0.2.10's own output
/// (`tools/build_kerchunk_netcdf_narrowed_sentinel_fixtures.py`, provenance
/// in `tests/fixtures/NOTICE.md`). kerchunk keeps a `missing_value` in
/// `.zattrs` as stated, and moves a `_FillValue` into `fill_value`, cast to
/// `float32`: `sf`'s 1e20 is the `float` it narrows to, and `sz`'s 1e-46 is
/// 0. The classic file has no kerchunk reference: kerchunk 0.2.10's
/// `NetCDF3ToZarr` refuses it (`float()` on `fm`'s two-entry
/// `missing_value` raises `TypeError`). Its reference is built here as
/// kerchunk lays one out, each chunk the range of the file that holds the
/// variable's bytes and each sentinel the JSON number the file states.
#[cfg(all(feature = "zarr", feature = "fetchplan"))]
mod kerchunk {
    use super::*;
    use fieldglass_fetchplan::{KerchunkObjects, KerchunkRefs};
    use serde_json::json;

    /// kerchunk's reference to `netcdf4_narrowed_sentinel.nc`, whose
    /// template `u` is the file's name.
    const NETCDF4_REFS: &str =
        include_str!("fixtures/kerchunk_netcdf/netcdf4_narrowed_sentinel.nc.kerchunk.json");

    /// The one range of `file` that holds `stored`, big-endian as a classic
    /// file stores it, as a reference names it.
    fn chunk(file: &[u8], stored: &[f64]) -> serde_json::Value {
        let bytes: Vec<u8> = stored
            .iter()
            .flat_map(|&x| (x as f32).to_be_bytes())
            .collect();
        let at: Vec<usize> = file
            .windows(bytes.len())
            .enumerate()
            .filter(|(_, w)| *w == bytes.as_slice())
            .map(|(i, _)| i)
            .collect();
        assert_eq!(at.len(), 1, "one range holds {stored:?}: {at:?}");
        json!(["{{u}}", at[0], bytes.len()])
    }

    /// A reference to every variable of the classic file.
    fn classic_reference() -> KerchunkRefs {
        let zarray = json!({
            "zarr_format": 2, "shape": [2, 2], "chunks": [2, 2], "dtype": ">f4",
            "compressor": null, "fill_value": null, "filters": null, "order": "C",
        })
        .to_string();
        let mut refs = serde_json::Map::new();
        refs.insert(
            ".zgroup".into(),
            json!(json!({ "zarr_format": 2 }).to_string()),
        );
        for (name, stored, attrs) in [
            (
                "fm",
                [1e20, 1.0, -999.9, 2.0],
                json!({ "missing_value": [1e20, -999.9] }),
            ),
            (
                "fz",
                [0.0, f64::from(f32::MAX), 1.0, 2.0],
                json!({ "missing_value": [1e-46, 1e40] }),
            ),
            (
                "fp",
                [0.1, 1.0, 2.0, 3.0],
                json!({ "scale_factor": 2.0, "missing_value": 0.1 }),
            ),
            (
                "sf",
                [1e20, 1.0, DEFAULT_FILL, 2.0],
                json!({ "_FillValue": 1e20 }),
            ),
            (
                "sz",
                [0.0, 1.0, DEFAULT_FILL, 2.0],
                json!({ "_FillValue": 1e-46 }),
            ),
        ] {
            let mut attrs = attrs;
            attrs["_ARRAY_DIMENSIONS"] = json!(["y", "x"]);
            refs.insert(format!("{name}/.zarray"), json!(zarray));
            refs.insert(format!("{name}/.zattrs"), json!(attrs.to_string()));
            refs.insert(format!("{name}/0.0"), chunk(CLASSIC, &stored));
        }
        let doc = json!({ "version": 1, "templates": { "u": "file.nc" }, "refs": refs });
        KerchunkRefs::parse(&doc.to_string()).expect("the reference parses")
    }

    fn opened(refs: KerchunkRefs, name: &str, file: &[u8]) -> Session {
        let mut objects = KerchunkObjects::new(refs);
        objects.insert(name, file.to_vec());
        Session::open_store(objects).expect("the reference opens")
    }

    /// The `cf.attribute.value-of-type` findings of `fm`, `fz` and `fp`, the
    /// variables whose sentinels a reference states as the file does, by
    /// variable.
    fn sentinel_findings(session: &Session) -> Vec<(String, ReaderAction, String, String, String)> {
        let mut kept: Vec<_> = findings(session)
            .into_iter()
            .filter(|f| ["fm", "fz", "fp"].contains(&f.0.as_str()))
            .collect();
        kept.sort_by(|a, b| a.0.cmp(&b.0));
        kept
    }

    #[test]
    fn a_reference_to_a_classic_file_masks_the_same_cells() {
        let direct = Session::open(CLASSIC.to_vec()).expect("opens");
        let referenced = opened(classic_reference(), "file.nc", CLASSIC);
        for var in ["fm", "fz", "fp", "sf"] {
            assert_eq!(plane(&referenced, var), plane(&direct, var), "{var}");
        }
        // netCDF's default fill is data in a reference, which masks none in
        // place of a `_FillValue` it does not use (the `fieldglass-zarr`
        // crate's known differences), so `sz` agrees but for that cell.
        assert_eq!(
            plane(&referenced, "sz"),
            [Some(0.0), Some(1.0), Some(DEFAULT_FILL), Some(2.0)]
        );
        assert_eq!(plane(&direct, "sz")[..2], [Some(0.0), Some(1.0)]);
        assert_eq!(sentinel_findings(&referenced), sentinel_findings(&direct));
        // `sf`'s is a repair both ways.
        let sf = |session: &Session| {
            findings(session)
                .into_iter()
                .filter(|f| f.0 == "sf")
                .map(|f| (f.1, f.3, f.4))
                .collect::<Vec<_>>()
        };
        assert_eq!(sf(&referenced), sf(&direct));
    }

    #[test]
    fn kerchunks_reference_to_a_netcdf4_file_masks_the_same_cells() {
        let direct = Session::open(NETCDF4.to_vec()).expect("opens");
        let refs = KerchunkRefs::parse(NETCDF4_REFS).expect("the committed reference parses");
        let referenced = opened(refs, "netcdf4_narrowed_sentinel.nc", NETCDF4);
        // kerchunk kept the `missing_value`s, and wrote `sf`'s `_FillValue`
        // as the `float` it narrows to, so these read alike.
        for var in ["fm", "fz", "fp", "sf"] {
            assert_eq!(plane(&referenced, var), plane(&direct, var), "{var}");
        }
        // `sz`'s 1e-46 is written as 0, which masks the stored 0, and the
        // default fill is data (the crate's known differences).
        assert_eq!(
            plane(&referenced, "sz"),
            [None, Some(1.0), Some(DEFAULT_FILL), Some(2.0)]
        );
        assert_eq!(
            plane(&direct, "sz"),
            [Some(0.0), Some(1.0), None, Some(2.0)]
        );
        assert_eq!(sentinel_findings(&referenced), sentinel_findings(&direct));
        // The `_FillValue`s are a reference's `fill_value`s, so no attribute
        // is left for a finding.
        assert!(
            findings(&referenced)
                .iter()
                .all(|f| f.0 != "sf" && f.0 != "sz"),
            "{:?}",
            findings(&referenced)
        );
    }
}

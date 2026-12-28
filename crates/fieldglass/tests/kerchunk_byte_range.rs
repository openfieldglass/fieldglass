//! A netCDF `byte` whose `valid_range` is one of unsigned bytes reads as
//! unsigned when the file is opened directly (the NUG exception, #2570,
//! #2596) and as signed bytes through a kerchunk reference to it (#2597). A
//! reference's attributes are JSON numbers and it does not record its source
//! format, so it reads as any Zarr store does. This is a known divergence,
//! stated in the `fieldglass-zarr` crate docs.
//!
//! Each reference is built here over three committed variables of the #2596
//! fixtures (NOTICE.md in `fieldglass-netcdf`), `nb`, `nbm` and the byte
//! latitude `lat2`: a chunk is the range of the netCDF file that holds the
//! variable's bytes, and its attributes are the file's, as the JSON numbers a
//! reference carries them as.
#![cfg(all(feature = "zarr", feature = "netcdf", feature = "fetchplan"))]
// A region over a one-dimensional array is a slice of one range.
#![allow(clippy::single_range_in_vec_init)]

use fieldglass::Session;
use fieldglass::netcdf::{NetcdfArrays, NetcdfReader};
use fieldglass_core::ReaderAction;
use fieldglass_core::array::ArraySource;
use fieldglass_core::cf::coordinate_plane;
use fieldglass_fetchplan::{KerchunkObjects, KerchunkRefs};
use fieldglass_zarr::ZarrStore;
use serde_json::json;

const CLASSIC: &[u8] =
    include_bytes!("../../fieldglass-netcdf/tests/fixtures/netcdf_nug_byte_classic.nc");
const NETCDF4: &[u8] = include_bytes!("../../fieldglass-netcdf/tests/fixtures/netcdf4_nug_byte.nc");

/// Where a variable's bytes start in a file: the classic header's `begin`
/// for it, or h5py's `Dataset.id.get_offset()` for the contiguous dataset.
struct Offsets {
    nb: usize,
    nbm: usize,
    lat2: usize,
}

const CLASSIC_AT: Offsets = Offsets {
    nb: 1272,
    nbm: 1280,
    lat2: 1296,
};
const NETCDF4_AT: Offsets = Offsets {
    nb: 6144,
    nbm: 6150,
    lat2: 6162,
};

/// The stored bytes of each variable.
const NB: [i8; 6] = [-1, 0, 5, -128, 127, -2];
const NBM: [i8; 6] = [-2, -128, -1, 0, 1, 2];
const LAT2: [i8; 4] = [-1, -2, -3, -4];

/// The range of `file` that holds `stored`, as a reference names it.
fn chunk(file: &[u8], offset: usize, stored: &[i8]) -> serde_json::Value {
    let bytes: Vec<u8> = stored.iter().flat_map(|x| x.to_le_bytes()).collect();
    assert_eq!(file[offset..offset + bytes.len()], bytes, "at {offset}");
    json!(["{{u}}", offset, bytes.len()])
}

/// A version 1 reference to `nb`, `nbm` and `lat2` of `file`.
fn reference(file: &[u8], at: &Offsets) -> KerchunkObjects<Vec<u8>> {
    let zarray = |shape: &[usize]| {
        json!({
            "zarr_format": 2, "shape": shape, "chunks": shape, "dtype": "|i1",
            "compressor": null, "fill_value": null, "filters": null, "order": "C",
        })
        .to_string()
    };
    let doc = json!({
        "version": 1,
        "templates": { "u": "file.nc" },
        "refs": {
            ".zgroup": json!({ "zarr_format": 2 }).to_string(),
            "nb/.zarray": zarray(&[NB.len()]),
            "nb/.zattrs": json!({
                "_ARRAY_DIMENSIONS": ["x"],
                "valid_range": [0, 255],
                "missing_value": 255,
            })
            .to_string(),
            "nb/0": chunk(file, at.nb, &NB),
            "nbm/.zarray": zarray(&[NBM.len()]),
            "nbm/.zattrs": json!({
                "_ARRAY_DIMENSIONS": ["x"],
                "valid_min": 0,
                "valid_max": 255,
                "missing_value": [254, 128, 300],
            })
            .to_string(),
            "nbm/0": chunk(file, at.nbm, &NBM),
            "lat2/.zarray": zarray(&[2, 2]),
            "lat2/.zattrs": json!({
                "_ARRAY_DIMENSIONS": ["y2", "x2"],
                "units": "degrees_north",
                "scale_factor": 0.5,
                "add_offset": -90.0,
                "valid_range": [0, 255],
                "missing_value": 255,
            })
            .to_string(),
            "lat2/0.0": chunk(file, at.lat2, &LAT2),
        },
    });
    let refs = KerchunkRefs::parse(&doc.to_string()).expect("the reference parses");
    let mut objects = KerchunkObjects::new(refs);
    objects.insert("file.nc", file.to_vec());
    objects
}

/// Each `cf.attribute.value-of-type` finding of `source`: its variable,
/// object, found and expected values. Each is ignored.
fn out_of_type(source: &dyn ArraySource) -> Vec<[String; 4]> {
    source
        .findings()
        .into_iter()
        .filter(|f| f.rule().id() == "cf.attribute.value-of-type")
        .map(|f| {
            assert_eq!(f.action(), ReaderAction::Ignored, "{f:?}");
            [
                f.location().variable.clone().unwrap_or_default(),
                f.object().unwrap_or_default().to_string(),
                f.found().unwrap_or_default().to_string(),
                f.expected().unwrap_or_default().to_string(),
            ]
        })
        .collect()
}

fn check(name: &str, file: &[u8], at: &Offsets) {
    // Opened directly, the range makes the byte unsigned: -1 is the 255 the
    // `missing_value` names, and -128 and -2 are 128 and 254.
    let direct =
        NetcdfArrays::open(NetcdfReader::from_bytes(file.to_vec()).expect("opens")).expect("lists");
    assert_eq!(
        direct.read_region_physical("nb", &[0..6]).expect("reads"),
        [
            None,
            Some(0.0),
            Some(5.0),
            Some(128.0),
            Some(127.0),
            Some(254.0)
        ],
        "{name}: the file"
    );

    let objects = reference(file, at);
    let store = ZarrStore::open(&objects).expect("the reference opens");
    let signed = NB.map(|x| Some(f64::from(x)));
    assert_eq!(
        store.read_region("nb", &[0..6]).expect("reads"),
        signed,
        "{name}: stored"
    );
    assert_eq!(
        store.read_region_physical("nb", &[0..6]).expect("reads"),
        signed,
        "{name}: physical"
    );
    let row = |variable: &str, attribute: &str, found: &str| {
        [
            variable.to_string(),
            format!("attribute \"{attribute}\""),
            found.to_string(),
            "a value of int8".to_string(),
        ]
    };
    assert_eq!(
        out_of_type(&store),
        [
            row("lat2", "missing_value", "255"),
            row("lat2", "valid_range", "255"),
            row("nb", "missing_value", "255"),
            row("nb", "valid_range", "255"),
            row("nbm", "missing_value", "254"),
            row("nbm", "missing_value", "128"),
            row("nbm", "missing_value", "300"),
            row("nbm", "valid_max", "255"),
        ],
        "{name}: findings"
    );

    // The same range spelled as two bounds: `valid_max` is not used, and
    // `valid_min`, a value of an `int8`, still is. It masks the bytes the
    // file read as 128 and up, which are negative here.
    assert_eq!(
        direct.read_region_physical("nbm", &[0..6]).expect("reads"),
        [None, None, Some(255.0), Some(0.0), Some(1.0), Some(2.0)],
        "{name}: nbm from the file"
    );
    assert_eq!(
        store.read_region_physical("nbm", &[0..6]).expect("reads"),
        [None, None, None, Some(0.0), Some(1.0), Some(2.0)],
        "{name}: nbm"
    );
    // Coordinate placement reads the latitude signed too: stored -1 to -4
    // are not 255 to 252, so it sits past the pole and nothing is missing.
    assert_eq!(
        coordinate_plane(&store, "lat2").expect("read"),
        [-90.5, -91.0, -91.5, -92.0],
        "{name}: lat2"
    );

    // The same through a `Session`, which a host lists variables and reads
    // findings from. No valid range is listed, since the one stated is not
    // used.
    let session = Session::open_store(reference(file, at)).expect("opens");
    let lat2 = session
        .variables()
        .into_iter()
        .find(|v| v.name == "lat2")
        .expect("lat2 is listed");
    assert_eq!(lat2.valid_range, None, "{name}: listed range");
    let messages: Vec<String> = session
        .findings()
        .into_iter()
        .filter(|f| f.rule() == "cf.attribute.value-of-type")
        .map(|f| f.message().to_string())
        .collect();
    assert_eq!(messages.len(), 8, "{name}: {messages:?}");
    assert_eq!(
        messages[3],
        "valid_range 255 on the int8 \"nb\" is no value of its type, so the range is not used",
        "{name}: session"
    );
}

#[test]
fn a_reference_to_a_classic_byte_reads_it_signed() {
    check("classic", CLASSIC, &CLASSIC_AT);
}

#[test]
fn a_reference_to_a_netcdf4_byte_reads_it_signed() {
    check("netcdf4", NETCDF4, &NETCDF4_AT);
}

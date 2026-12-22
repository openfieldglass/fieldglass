//! A grid placed on a plane is drawn with its `+y` up in the source view, as
//! a GRIB grid is (#2222).
//!
//! A WRF domain, a CF projected mapping and a GeoTIFF state no scanning mode.
//! Their direction is in a signed `dy`, and before #2222 the source view read
//! the missing scan as north-down. `wrf_lambert.nc` stores its rows south to
//! north, so it was drawn upside down while the map views and probes were
//! right. The session now sets the scan from the sign of `dy`, as it already
//! read a curvilinear grid's row order from its cell centers (#1807).
//!
//! The oracle is the placed geometry's own latitudes, not the scan: on every
//! committed array fixture, wherever the middle column's first and last rows
//! sit at different latitudes, the probe at the top of the source view lands
//! on the northern end row, and a line drawn between the two cells' positions
//! as an overlay starts at the top and ends at the bottom. A Zarr store has no
//! projected fixture, so one is built here.
//!
//! The fixture directories are read from disk, so not on wasm.

#![cfg(all(
    feature = "netcdf",
    feature = "zarr",
    feature = "geotiff",
    feature = "render",
    not(target_family = "wasm")
))]

use fieldglass::render::{overlay_polylines, probe_pixel};
use fieldglass::{DecodeOptions, MemoryObjects, RenderOptions, Selection, Session};

/// The array containers' committed fixtures, NetCDF, HDF5 and GeoTIFF.
const DIRS: [&str; 4] = [
    "../fieldglass-netcdf/tests/fixtures",
    "../fieldglass-geotiff/tests/fixtures",
    "../fieldglass-geotiff/tests/fixtures/crs",
    "tests/fixtures",
];

/// The Zarr stores, opened from their objects.
const STORES: &str = "../fieldglass-zarr/tests/fixtures/stores";

/// What a slice's source view showed, for the report.
struct Seen {
    slice: String,
    family: String,
    /// The middle column's latitude at row 0 and at the last row.
    lats: (f64, f64),
    /// Raster rows.
    nj: u32,
    /// `PlacedSlice::scan`'s `+y` flag.
    j_positive: bool,
    /// The decoded field's `Georef::scan` flag.
    georef_j_positive: bool,
    /// The grid row the probe at the top pixel row landed on.
    top: Option<i32>,
    /// Where an overlay line from the northern end row's cell to the
    /// southern one's was drawn, as pixel rows.
    overlay: Option<(f64, f64)>,
}

/// Every slice of `session` at its default axes, decoded and probed. A
/// variable that does not decode is passed over: refusals are other tests'.
fn look(name: &str, session: &Session, out: &mut Vec<Seen>) {
    for v in session.variables() {
        let (y, x) = (v.default_y_dim, v.default_x_dim);
        let first = Selection::from_indices(&v.dims, &[y, x], &vec![0; v.dims.len()])
            .expect("one index per axis");
        let Ok(field) = session.decode_slice(v.index, y, x, &first, &DecodeOptions::default())
        else {
            continue;
        };
        let source = field.source();
        let Ok(geometry) = source.geometry else {
            continue;
        };
        let (ni, nj) = (source.ni, source.nj);
        if nj < 2 {
            continue;
        }
        let i = ni / 2;
        let (Some(first), Some(last)) = (geometry.forward(i, 0), geometry.forward(i, nj - 1))
        else {
            continue;
        };
        // Only a column whose latitude runs one way end to end has a north
        // end. One through a pole, as on a polar grid centered on it, rises
        // and falls again and is passed over.
        let column: Option<Vec<f64>> = (0..nj)
            .map(|j| geometry.forward(i, j).map(|p| p.0))
            .collect();
        let Some(column) = column else { continue };
        let rising = column.windows(2).all(|w| w[1] > w[0]);
        let falling = column.windows(2).all(|w| w[1] < w[0]);
        if !(rising || falling) {
            continue;
        }
        let values: Vec<Option<f64>> = (0..field.mask.len())
            .map(|k| (field.mask[k] == 1).then(|| field.values.get(k)).flatten())
            .collect();
        let options = RenderOptions::default();
        let top = probe_pixel(&source, &values, &options, i, 0)
            .expect("the probe runs")
            .and_then(|p| p.grid_j);
        let (north, south) = if last.0 > first.0 {
            (last, first)
        } else {
            (first, last)
        };
        let drawn = overlay_polylines(
            &source,
            &options,
            &[north.0, north.1, south.0, south.1],
            &[2],
        )
        .expect("projects");
        let overlay = (drawn.seg_lengths == [2]).then(|| (drawn.xy[1], drawn.xy[3]));
        out.push(Seen {
            slice: format!("{name}#{}", v.name),
            family: geometry.label().to_owned(),
            lats: (first.0, last.0),
            nj,
            j_positive: session
                .place_slice(v.index, y, x)
                .expect("a decoded slice places")
                .scan()
                .j_positive,
            georef_j_positive: field.georef.scan.j_positive,
            top,
            overlay,
        });
    }
}

/// A store's directory as the objects a host would hand over.
fn objects(dir: &std::path::Path) -> MemoryObjects {
    fn walk(root: &std::path::Path, dir: &std::path::Path, out: &mut Vec<(String, Vec<u8>)>) {
        for entry in std::fs::read_dir(dir).unwrap_or_else(|e| panic!("{dir:?}: {e}")) {
            let path = entry.expect("entry").path();
            if path.is_dir() {
                walk(root, &path, out);
            } else {
                let key = path
                    .strip_prefix(root)
                    .expect("under the root")
                    .components()
                    .map(|c| c.as_os_str().to_string_lossy().into_owned())
                    .collect::<Vec<_>>()
                    .join("/");
                out.push((key, std::fs::read(&path).expect("read")));
            }
        }
    }
    let mut entries = Vec::new();
    walk(dir, dir, &mut entries);
    MemoryObjects::from_iter(entries)
}

/// A Zarr v2 store holding `cf_projected_mappings.nc`'s `lcc` grid: a
/// Lambert conformal domain 4 × 3, uncompressed, whose `y` rises with the row
/// index. `dy` is negated for a store whose rows run the other way.
fn lambert_store(dy: f64) -> MemoryObjects {
    let zarray = |shape: &[usize], dtype: &str| {
        format!(
            r#"{{"shape":{shape:?},"chunks":{shape:?},"dtype":"{dtype}","fill_value":null,
                "order":"C","filters":null,"compressor":null,"zarr_format":2}}"#
        )
    };
    let f64s = |v: &[f64]| v.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>();
    let ys: Vec<f64> = (0..3).map(|j| -1_000_000.0 + dy * f64::from(j)).collect();
    let xs = [-1_500_000.0, -1_000_000.0, -500_000.0, 0.0];
    let t: Vec<f64> = (0..12).map(f64::from).collect();
    let text = |s: String| s.into_bytes();
    MemoryObjects::from_iter([
        (".zgroup".to_owned(), text(r#"{"zarr_format":2}"#.to_owned())),
        (".zattrs".to_owned(), text("{}".to_owned())),
        ("y/.zarray".to_owned(), text(zarray(&[3], "<f8"))),
        (
            "y/.zattrs".to_owned(),
            text(
                r#"{"_ARRAY_DIMENSIONS":["y"],"standard_name":"projection_y_coordinate","units":"m"}"#
                    .to_owned(),
            ),
        ),
        ("y/0".to_owned(), f64s(&ys)),
        ("x/.zarray".to_owned(), text(zarray(&[4], "<f8"))),
        (
            "x/.zattrs".to_owned(),
            text(
                r#"{"_ARRAY_DIMENSIONS":["x"],"standard_name":"projection_x_coordinate","units":"m"}"#
                    .to_owned(),
            ),
        ),
        ("x/0".to_owned(), f64s(&xs)),
        ("crs/.zarray".to_owned(), text(zarray(&[], "<i4"))),
        (
            "crs/.zattrs".to_owned(),
            text(
                r#"{"_ARRAY_DIMENSIONS":[],"grid_mapping_name":"lambert_conformal_conic",
                    "standard_parallel":[33.0,45.0],"longitude_of_central_meridian":-97.0,
                    "latitude_of_projection_origin":40.0,"false_easting":500000.0,
                    "false_northing":300000.0,"earth_radius":6371229.0}"#
                    .to_owned(),
            ),
        ),
        ("crs/0".to_owned(), 0i32.to_le_bytes().to_vec()),
        ("t/.zarray".to_owned(), text(zarray(&[3, 4], "<f8"))),
        (
            "t/.zattrs".to_owned(),
            text(r#"{"_ARRAY_DIMENSIONS":["y","x"],"grid_mapping":"crs","units":"K"}"#.to_owned()),
        ),
        ("t/0.0".to_owned(), f64s(&t)),
    ])
}

/// Every slice the sweep reaches, read once for both tests.
fn sweep() -> &'static [Seen] {
    static SEEN: std::sync::OnceLock<Vec<Seen>> = std::sync::OnceLock::new();
    SEEN.get_or_init(read_all)
}

/// Every slice of every fixture and store, and the two stores built here.
fn read_all() -> Vec<Seen> {
    let mut seen = Vec::new();
    for dir in DIRS {
        let mut paths: Vec<_> = std::fs::read_dir(dir)
            .unwrap_or_else(|e| panic!("{dir}: {e}"))
            .map(|e| e.expect("entry").path())
            .filter(|p| p.is_file())
            .collect();
        paths.sort();
        for path in paths {
            let name = path.display().to_string();
            let Ok(session) = Session::open(std::fs::read(&path).expect("reads")) else {
                continue;
            };
            look(&name, &session, &mut seen);
        }
    }
    let mut stores: Vec<_> = std::fs::read_dir(STORES)
        .expect("the stores")
        .map(|e| e.expect("entry").path())
        .collect();
    stores.sort();
    for store in stores {
        if let Ok(session) = Session::open_store(objects(&store)) {
            look(&store.display().to_string(), &session, &mut seen);
        }
    }
    for dy in [400_000.0, -400_000.0] {
        let session = Session::open_store(lambert_store(dy)).expect("the store opens");
        look(&format!("lambert store, dy {dy}"), &session, &mut seen);
    }
    seen
}

#[test]
fn every_placed_array_slice_is_drawn_north_up() {
    let seen = sweep();
    let mut wrong = Vec::new();
    for s in seen {
        // The probe at the top pixel row has to land on the northern end
        // row, and the overlay line from the northern cell has to start above
        // the southern one.
        let north = if s.lats.1 > s.lats.0 { s.nj - 1 } else { 0 };
        let top_is_north = s.top == i32::try_from(north).ok();
        let overlay_agrees = s.overlay.is_some_and(|(from, to)| from < to);
        if !top_is_north || !overlay_agrees {
            wrong.push(format!(
                "{} ({}): row 0 at {:.4}, last row at {:.4}; top probe on row {:?}, \
                 overlay rows {:?}",
                s.slice, s.family, s.lats.0, s.lats.1, s.top, s.overlay
            ));
        }
    }
    assert!(wrong.is_empty(), "drawn south-up:\n{}", wrong.join("\n"));
}

/// The sweep reaches the grids #2222 names, and each says which way its rows
/// run: `+y` up for the ones stored south to north, the default for the rest.
#[test]
fn the_sweep_reaches_every_grid_on_a_plane_and_states_its_scan() {
    let seen = sweep();
    let rising = [
        "wrf_lambert.nc#T2",
        "wrf_polar.nc#T2",
        "wrf_mercator.nc#T2",
        "wrf_latlon.nc#T2",
        "netcdf_values_no_degrees.nc#T2",
        "cf_projected_mappings.nc#lcc",
        "cf_projected_mappings.nc#lcc_km",
        "cf_projected_mappings.nc#lcc_km_f32",
        "cf_projected_mappings.nc#polar",
        "cf_projected_mappings.nc#laea",
        "cf_projected_mappings.nc#merc",
        "latlon_south_up.tif#",
        "utm33n_south_up.tif#",
        "lambert store, dy 400000#t",
    ];
    let falling = [
        "cf_projected_mappings.nc#lcc_1sp",
        "cf_projected_mappings.nc#lcc_south",
        "cf_projected_mappings.nc#polar_south_k",
        "cf_projected_mappings.nc#tmerc",
        "goes_geostationary.nc#Rad",
        "goes16_abi_cmip.nc#CMI",
        "utm33n_area.tif#",
        "strips_le_f32.tif#",
        "lambert store, dy -400000#t",
    ];
    for (names, up) in [(&rising[..], true), (&falling[..], false)] {
        for name in names {
            let s = seen
                .iter()
                .find(|s| {
                    let short = s.slice.rsplit('/').next().unwrap_or(&s.slice);
                    if name.ends_with('#') {
                        short.starts_with(name)
                    } else {
                        short == *name
                    }
                })
                .unwrap_or_else(|| panic!("{name} is not in the sweep"));
            assert_eq!(s.lats.1 > s.lats.0, up, "{}: {:?}", s.slice, s.lats);
            assert_eq!(s.j_positive, up, "{}: the scan", s.slice);
            assert_eq!(s.georef_j_positive, up, "{}: the field's georef", s.slice);
        }
    }
}

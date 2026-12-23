//! A canceled call stops at its next check point and fails as `canceled`
//! (#1527), for every format's decode and for the umbrella's own loops.
//!
//! Each case counts the checks its work passes on the way to an answer, `n`,
//! by running it again under flags that set themselves at a given check
//! ([`CancelFlag::after_checks`]). Then:
//!
//! * under a flag that sets itself at any one of those checks, the work fails
//!   as `canceled`, so no check is ignored on the way out;
//! * `n` is the number of rows, chunks, records, tiles, strips or runs of
//!   values the work walks (plus the checks it makes once), so a check is
//!   passed once each of them, and a cancel costs at most one more of them.
//!   Removing any check point changes `n` and fails its case.
//!
//! The decodes of a NetCDF, GeoTIFF or Zarr slice are counted after a first
//! decode has placed it: the placement is memoized, so the count is the
//! variable's own, not its coordinates'.

#![cfg(not(target_family = "wasm"))]
#![cfg(all(
    feature = "grib1",
    feature = "grib2",
    feature = "netcdf",
    feature = "geotiff",
    feature = "zarr",
    feature = "render"
))]

use std::path::Path;
use std::sync::Arc;

use fieldglass::Selection;
use fieldglass::api::Field;
use fieldglass::{
    CsvFormat, DecodeOptions, Error, MemoryObjects, Placement, Projection, RenderOptions,
    Resampling, Session, VectorOptions, WarpMemo, WarpOptions,
};
use fieldglass_core::cancel::{self, CancelFlag, STRIDE};

/// How many checks `work` passes: the fewest a counted flag must let pass
/// for it to finish. Asserts that a flag set at any check before then
/// cancels it.
fn checks<T>(what: &str, work: impl Fn() -> Result<T, Error>) -> usize {
    let finishes = |n: usize| match cancel::scope(&CancelFlag::after_checks(n), &work) {
        Ok(_) => true,
        Err(e) => {
            assert_eq!(e.code(), "canceled", "{what}: under a counted flag: {e}");
            false
        }
    };
    work().unwrap_or_else(|e| panic!("{what}: without a flag: {e}"));
    if finishes(0) {
        return 0;
    }
    // Grow, then halve: `finishes` is monotone in `n`.
    let mut high = 1;
    while !finishes(high) {
        high *= 2;
    }
    let mut low = high / 2;
    while low + 1 < high {
        let mid = low + (high - low) / 2;
        if finishes(mid) {
            high = mid;
        } else {
            low = mid;
        }
    }
    // Every check counts, not only the last.
    for k in 0..high.min(200) {
        assert!(!finishes(k), "{what}: a flag set at check {k} of {high}");
    }
    high
}

fn fixture(path: &str) -> Vec<u8> {
    let at = format!("{}/../{path}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read(&at).unwrap_or_else(|e| panic!("{at}: {e}"))
}

/// Steps of a loop over `values` single values that checks every [`STRIDE`].
fn strides(values: usize) -> usize {
    values.div_ceil(STRIDE)
}

/// The sections of a GRIB2 message: (number, byte range).
fn sections(message: &[u8]) -> Vec<(u8, std::ops::Range<usize>)> {
    let mut out = Vec::new();
    let mut at = 16;
    while &message[at..at + 4] != b"7777" {
        let len = u32::from_be_bytes(message[at..at + 4].try_into().unwrap()) as usize;
        out.push((message[at + 4], at..at + len));
        at += len;
    }
    out
}

/// A one-message GRIB2 file of template 3.0 and 5.4 (IEEE 32-bit), with no
/// bitmap, restated on an `ni x nj` grid: §3's point count, `Ni` and `Nj`, §5's
/// value count, and a §7 of `ni * nj` values `0, 1, 2, ...`.
fn restated_ieee32(message: &[u8], ni: u32, nj: u32) -> Vec<u8> {
    let points = ni * nj;
    let mut out = message[..16].to_vec();
    for (n, range) in sections(message) {
        let mut body = message[range.start + 5..range.end].to_vec();
        match n {
            3 => {
                body[1..5].copy_from_slice(&points.to_be_bytes());
                body[25..29].copy_from_slice(&ni.to_be_bytes());
                body[29..33].copy_from_slice(&nj.to_be_bytes());
            }
            5 => {
                assert_eq!(&body[4..6], &4u16.to_be_bytes(), "template 5.4");
                body[0..4].copy_from_slice(&points.to_be_bytes());
            }
            7 => body = (0..points).flat_map(|v| (v as f32).to_be_bytes()).collect(),
            _ => {}
        }
        out.extend_from_slice(&(body.len() as u32 + 5).to_be_bytes());
        out.push(n);
        out.extend_from_slice(&body);
    }
    out.extend_from_slice(b"7777");
    let total = out.len() as u64;
    out[8..16].copy_from_slice(&total.to_be_bytes());
    out
}

/// Decode message 0 of a GRIB file; the count and the field.
fn message(path: &str) -> (usize, Field) {
    let session = Session::open(fixture(path)).expect("opens");
    let n = checks(path, || session.decode(0, &DecodeOptions::default()));
    (n, session.decode(0, &DecodeOptions::default()).unwrap())
}

/// Decode the first `(y, x)` slice of `variable` in its last two axes.
fn slice(session: &Session, what: &str, variable: &str) -> usize {
    let info = session
        .variables()
        .into_iter()
        .find(|v| v.name == variable)
        .unwrap_or_else(|| panic!("{what}: no {variable}"));
    let rank = info.dims.len() as u32;
    let at = Selection::from_indices(&info.dims, &[rank - 2, rank - 1], &vec![0; info.dims.len()])
        .expect("one index per axis");
    let decode = || {
        session.decode_slice(
            info.index,
            rank - 2,
            rank - 1,
            &at,
            &DecodeOptions::default(),
        )
    };
    // Placed once, so the count below is the variable's alone.
    decode().unwrap_or_else(|e| panic!("{what}: {e}"));
    checks(&format!("{what} {variable}"), decode)
}

#[test]
fn a_set_flag_cancels_before_anything_is_decoded_and_harms_nothing() {
    let session = Session::open(fixture(
        "fieldglass-grib2/tests/fixtures/gfs_c255_latlon.grib2",
    ))
    .unwrap();
    let flag = CancelFlag::new();
    flag.cancel();
    let e = cancel::scope(&flag, || session.decode(0, &DecodeOptions::default()))
        .expect_err("canceled");
    assert_eq!(e.code(), "canceled");
    session
        .decode(0, &DecodeOptions::default())
        .expect("decodes after");
}

#[test]
fn grib2_checks_once_a_decode_and_once_a_run_of_values() {
    let at = |name: &str| format!("fieldglass-grib2/tests/fixtures/{name}");
    // The simple and complex kernels are verified and take no check; the
    // decode is checked as it starts.
    for name in [
        "gfs_c255_latlon.grib2",
        "complex_rowbyrow_regular_latlon.grib2",
    ] {
        assert_eq!(message(&at(name)).0, 1, "{name}");
    }
    // IEEE: the start, then every STRIDE values.
    let (n, f) = message(&at("ieee64_regular_latlon.grib2"));
    assert_eq!(n, 1 + strides((f.ni * f.nj) as usize), "IEEE");
    // CCSDS: the start, then each reference sample interval of the stream.
    assert_eq!(message(&at("ccsds_regular_latlon.grib2")).0, 2, "CCSDS");
    // PNG and JPEG 2000: the start, after the image decode, and every STRIDE
    // samples.
    for name in ["png_eta_lambert.grib2", "jpeg2000_regular_latlon.grib2"] {
        let (n, f) = message(&at(name));
        assert_eq!(n, 2 + strides((f.ni * f.nj) as usize), "{name}");
    }
    // Fields of more than STRIDE values, so a block sized wrongly (in bytes
    // rather than values, or many strides long) changes the count: the 32-bit
    // IEEE fixture restated on a 100 x 50 grid, and a RAP JPEG 2000 field of
    // 451 x 337.
    let ieee = restated_ieee32(&fixture(&at("ieee32_regular_latlon.grib2")), 100, 50);
    let session = Session::open(ieee).expect("opens");
    let n = checks("IEEE 100 x 50", || {
        session.decode(0, &DecodeOptions::default())
    });
    assert_eq!(n, 1 + strides(5000), "IEEE 100 x 50");
    let (n, f) = message(&at("rap_jpeg2000_lambert.grib2"));
    assert!(f.ni * f.nj > 16 * STRIDE as u32, "{} x {}", f.ni, f.nj);
    assert_eq!(n, 2 + strides((f.ni * f.nj) as usize), "RAP JPEG 2000");
    // Run length: the start, the levels read, and the runs.
    assert_eq!(
        message(&at("runlength_regular_latlon.grib2")).0,
        3,
        "run length"
    );
    // Second order: the start, then every STRIDE group lengths.
    assert_eq!(
        message(&at("second_order_no_boust_regular_latlon.grib2")).0,
        2,
        "second order"
    );
}

/// `validate_grib2` checks once between fields as well as inside each
/// decode (#2267): three copies of a message whose decode makes one check
/// pass six, and three whose field is refused before its values are read,
/// and so before its decode's own check, pass three.
#[test]
fn validate_grib2_checks_once_a_field() {
    let three = |path: &str| fixture(path).repeat(3);
    let clean = three("fieldglass-grib2/tests/fixtures/gfs_c255_latlon.grib2");
    assert_eq!(
        message("fieldglass-grib2/tests/fixtures/gfs_c255_latlon.grib2").0,
        1
    );
    let n = checks("validate_grib2 of three messages", || {
        fieldglass::validate_grib2(clean.clone())
    });
    assert_eq!(n, 3 + 3, "a check a field and one in each decode");
    let refused = three("fieldglass-grib2/tests/validator_fixtures/point_count.grib2");
    let n = checks("validate_grib2 of three refused fields", || {
        fieldglass::validate_grib2(refused.clone())
    });
    assert_eq!(n, 3, "a check a field");
}

#[test]
fn grib1_checks_once_a_row() {
    let at = |name: &str| format!("fieldglass-grib1/tests/fixtures/{name}");
    // Second-order row by row: the start, then each row.
    let (n, f) = message(&at("hand_second_order_row_by_row.grib1"));
    assert_eq!(n, 1 + f.nj as usize, "row by row");
    // Second-order general: the start, then every STRIDE groups.
    assert_eq!(
        message(&at("hand_second_order_general_grib1.grib1")).0,
        2,
        "general"
    );
    // IEEE: the start, then every STRIDE values.
    let (n, f) = message(&at("ieee64_cmc_wind.grib1"));
    assert_eq!(n, 1 + strides((f.ni * f.nj) as usize), "IEEE");
    // Simple spherical harmonics: the start, then the synthesis a column or
    // a block of rows at a time.
    let (n, _) = message(&at("spectral_simple_t383.grib1"));
    assert_eq!(n, 394, "T383 spectral");
    // Complex: a zonal row of coefficients at a time as well, 64 of them at
    // T63, on top of what the simple T63 message makes.
    let (simple, _) = message(&at("spectral_simple_t63.grib1"));
    let (complex, _) = message(&at("spectral_complex_t63.grib1"));
    assert_eq!((simple, complex), (98, 98 + 64), "T63 spectral");
    // Second-order general extended: the start, then every STRIDE groups.
    assert_eq!(
        message(&at("hand_second_order_SPD1.grib1")).0,
        2,
        "general extended"
    );
}

#[test]
fn netcdf_classic_checks_once_a_record() {
    let path = "fieldglass-netcdf/tests/fixtures/record_mixed_cdf1.nc";
    let session = Session::open(fixture(path)).unwrap();
    // `a` is 3 records of 3: a record each, a run of values in each record,
    // and once at the end.
    assert_eq!(slice(&session, path, "a"), 3 + 3 + 1);

    let path = "fieldglass-netcdf/tests/fixtures/ersst_v5_187001_cdf1.nc";
    let session = Session::open(fixture(path)).unwrap();
    // One record of 89 × 180: the record, every STRIDE values, the end.
    assert_eq!(slice(&session, path, "sst"), 1 + strides(89 * 180) + 1);
}

/// The whole-variable read, as `NetcdfReader::decode_variable_raw` makes
/// it, rather than a slice.
#[test]
fn netcdf_classic_whole_variable_checks_once_a_record() {
    let bytes = fixture("fieldglass-netcdf/tests/fixtures/record_mixed_cdf1.nc");
    let index = Session::open(bytes.clone())
        .unwrap()
        .variables()
        .into_iter()
        .find(|v| v.name == "a")
        .expect("a")
        .index as usize;
    let reader = fieldglass::netcdf::NetcdfReader::from_bytes(bytes).unwrap();
    let n = checks("decode_variable_raw a", || {
        reader.decode_variable_raw(index).map_err(Error::from)
    });
    // A check for each range read, then once at the end.
    assert_eq!(n, 3, "decode_variable_raw");
}

#[test]
fn netcdf4_checks_once_a_chunk() {
    let path = "fieldglass-netcdf/tests/fixtures/hdf5_szip2_cross_le.h5";
    let session = Session::open(fixture(path)).unwrap();
    // 7 × 6 in chunks of 4 × 3: four chunks, then the values.
    assert_eq!(slice(&session, path, "Deflate_float_data_le"), 4 + 1);
    // Contiguous: one run, then the values.
    assert_eq!(slice(&session, path, "Array_le"), 1 + 1);

    let path = "fieldglass-netcdf/tests/fixtures/goes16_abi_cmip.nc";
    let session = Session::open(fixture(path)).unwrap();
    // 24 × 24 in chunks of 12 × 12.
    assert_eq!(slice(&session, path, "CMI"), 4 + 1);
}

#[test]
fn geotiff_checks_once_a_tile_or_strip() {
    let at = |name: &str| format!("fieldglass-geotiff/tests/fixtures/{name}");
    // 64 × 48 in strips of 16 rows.
    let path = at("bigtiff_be_strips_i16_lzw_pred2.tif");
    let session = Session::open(fixture(&path)).unwrap();
    assert_eq!(slice(&session, &path, "band_data"), 3);
    // 64 × 48 in tiles of 32 × 32.
    let path = at("bigtiff_le_tiles_f64_zstd_pred3.tif");
    let session = Session::open(fixture(&path)).unwrap();
    assert_eq!(slice(&session, &path, "band_data"), 4);
}

/// Every object of a fixture store, by its key from the store's root.
fn store(name: &str) -> MemoryObjects {
    fn walk(root: &Path, dir: &Path, out: &mut Vec<(String, Vec<u8>)>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(root, &path, out);
            } else {
                let key = path
                    .strip_prefix(root)
                    .unwrap()
                    .components()
                    .map(|c| c.as_os_str().to_string_lossy().into_owned())
                    .collect::<Vec<_>>()
                    .join("/");
                out.push((key, std::fs::read(&path).unwrap()));
            }
        }
    }
    let root = format!(
        "{}/../fieldglass-zarr/tests/fixtures/windows/{name}",
        env!("CARGO_MANIFEST_DIR")
    );
    let mut out = Vec::new();
    walk(Path::new(&root), Path::new(&root), &mut out);
    MemoryObjects::from_iter(out)
}

#[test]
fn zarr_checks_once_a_chunk() {
    // A plane of 8 × 12 in chunks of 3 × 4: three by three chunks.
    let session = Session::open_store(store("window_v3")).unwrap();
    assert_eq!(slice(&session, "window_v3", "t2m"), 9);
    // The same plane in shards: a check per shard read, and one per inner
    // chunk its index lists.
    let session = Session::open_store(store("window_sharded_v3")).unwrap();
    let n = slice(&session, "window_sharded_v3", "t2m");
    // The 8×12 plane is 2×2 shards of 6×8, each of 3×2 inner chunks of
    // 2×4: once a shard, and once an inner chunk its index lists.
    assert_eq!(n, 4 + 4 * 6, "sharded");
}

/// The global 2.5° GFS field and its values, for the display loops.
fn global() -> (Session, Field, Vec<Option<f64>>) {
    let session = Session::open(fixture(
        "fieldglass-grib2/tests/fixtures/gfs_c255_latlon.grib2",
    ))
    .unwrap();
    let field = session.decode(0, &DecodeOptions::default()).unwrap();
    let cells = (0..field.mask.len())
        .map(|k| (field.mask[k] == 1).then(|| field.values.get(k)).flatten())
        .collect();
    (session, field, cells)
}

#[test]
fn the_display_loops_check_once_a_row() {
    let (session, field, cells) = global();
    let source = field.source();
    let nj = field.nj as usize;

    let equirect = RenderOptions::new(Projection::Equirectangular, Resampling::Nearest);
    let height = session.project(&source, &cells, &equirect).unwrap().height as usize;
    // A row of the raster at a time, then once at the end.
    let n = checks("warp", || session.project(&source, &cells, &equirect));
    assert_eq!(n, height + 1, "warp");

    let warp = WarpOptions::new(Resampling::Nearest);
    let height = session.warp(&field, &warp).unwrap().height as usize;
    let n = checks("Session::warp", || session.warp(&field, &warp));
    assert_eq!(n, height + 1, "Session::warp");

    // Marching squares: a row of cells at a time, then once at the end.
    let source_view = RenderOptions::new(Projection::Source, Resampling::Nearest);
    let n = checks("contours", || {
        session.contour_polylines(&source, &cells, &source_view, None)
    });
    assert_eq!(n, (nj - 1) + 1, "contours");

    // A row of text at a time, then once at the end.
    for format in [CsvFormat::Matrix, CsvFormat::Long] {
        let n = checks("csv", || session.field_csv(&source, &cells, format));
        assert_eq!(n, nj + 1, "{format:?}");
    }

    // A row at a time.
    let n = checks("zonal mean", || {
        session.zonal_mean(&source, &cells, None, None)
    });
    assert_eq!(n, nj, "zonal mean");

    // An arrow at a time.
    let vectors = VectorOptions::new();
    let n = checks("vectors", || {
        fieldglass::render::vector_polylines(
            &source,
            &cells,
            &source,
            &cells,
            &source_view,
            &vectors,
        )
    });
    // Once each grid point the arrows are sampled at: 264 at the default
    // spacing on this grid.
    assert_eq!(n, 264, "vectors");
}

/// A warp plan, as a memo makes it: a row at a time, then once after it.
/// Nearest keeps cells and bilinear keeps points, two loops.
#[test]
fn a_warp_plan_checks_once_a_row() {
    let (_, field, cells) = global();
    let source = field.source();
    let geometry = Arc::new(field.georef.geometry.clone());
    for resampling in [Resampling::Nearest, Resampling::Bilinear] {
        let options = RenderOptions::new(Projection::Equirectangular, resampling);
        let project = || WarpMemo::new().project(&geometry, &source, &cells, &options);
        let height = project().unwrap().height as usize;
        let n = checks("plan", project);
        assert_eq!(n, height + 1, "{resampling:?}");
    }
}

/// `Session::contours`, which traces the decoded field rather than a
/// projected one.
#[cfg(feature = "analysis")]
#[test]
fn field_contours_check_once_a_row() {
    let (session, field, _) = global();
    let options = fieldglass::ContourOptions::default();
    let n = checks("Session::contours", || {
        session.contours(&field, &[], &options)
    });
    // A row of cells at a time, then once at the end.
    assert_eq!(n, field.nj as usize, "Session::contours");
}

/// A plan cut short by a cancel is not the one the next draw reuses.
#[test]
fn a_canceled_plan_is_not_kept() {
    let (_, field, cells) = global();
    let source = field.source();
    let geometry = Arc::new(field.georef.geometry.clone());
    let equirect = RenderOptions::new(Projection::Equirectangular, Resampling::Nearest);
    let whole = WarpMemo::new()
        .project(&geometry, &source, &cells, &equirect)
        .unwrap();

    let memo = WarpMemo::new();
    let e = cancel::scope(&CancelFlag::after_checks(5), || {
        memo.project(&geometry, &source, &cells, &equirect)
    })
    .expect_err("canceled");
    assert_eq!(e.code(), "canceled");
    let after = memo.project(&geometry, &source, &cells, &equirect).unwrap();
    assert_eq!(after.mask, whole.mask);
    assert_eq!(after.values, whole.values);
}

/// An ICON field's placement cut short by a cancel is not kept, and the
/// decode it was for fails as `canceled` (#2324). DWD's ICON-D2 CLAT, CLON
/// and 2 m temperature in one file: the field's first decode builds the
/// grid's index from the CLAT and CLON, decoding each, and a flag set at any
/// check of that work cancels the decode. The listing after it, with no
/// flag, places the field, as it does a session never canceled. Before the
/// fix a cancel in either coordinate's decode returned the field unresolved,
/// and kept it unresolved for the session.
#[test]
fn a_canceled_icon_placement_is_not_kept() {
    let at = |name: &str| fixture(&format!("fieldglass-grib2/tests/fixtures/{name}"));
    let icon = [
        at("icon_d2_clat.grib2"),
        at("icon_d2_clon.grib2"),
        at("icon_d2_t_2m.grib2"),
    ]
    .concat();
    let decode = |session: &Session| session.decode(2, &DecodeOptions::default());
    // The checks a first decode passes are those of the two coordinates'
    // decodes and then the field's own, each counted alone once the grid
    // is placed.
    let n = checks("ICON-D2 t_2m, placed by its first decode", || {
        decode(&Session::open(icon.clone()).expect("opens"))
    });
    let placed = Session::open(icon.clone()).expect("opens");
    decode(&placed).expect("decodes");
    let each: Vec<usize> = (0..3)
        .map(|i| {
            checks(&format!("ICON-D2 message {i}, placed"), || {
                placed.decode(i, &DecodeOptions::default())
            })
        })
        .collect();
    assert!(each.iter().all(|&c| c > 1), "{each:?}");
    assert_eq!(n, each.iter().sum::<usize>(), "{each:?}");
    // Each check of the coordinates' decodes and the field's, a sample of
    // every few, and the last.
    for k in (0..n).step_by(20).chain([n - 1]) {
        let session = Session::open(icon.clone()).expect("opens");
        let e =
            cancel::scope(&CancelFlag::after_checks(k), || decode(&session)).expect_err("canceled");
        assert_eq!(e.code(), "canceled", "at check {k}: {e}");
        let listed = session.message_listing(2).expect("lists");
        assert_eq!(listed.placement, Placement::Placed, "at check {k}");
        let field = decode(&session).expect("decodes after");
        assert_eq!(field.georef.placement, Placement::Placed, "at check {k}");
    }
}

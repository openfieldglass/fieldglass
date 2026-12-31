//! End-to-end checks over the **committed** GRIB fixtures.
//!
//! Deliberately not `samples/`: that directory is git-ignored (see
//! `samples/README.md`), so a suite keyed on it would pass vacuously in CI and
//! in a fresh clone. The oracle-checked fixtures under `crates/*/tests/fixtures`
//! are in the tree, so a regression here is a red build rather than a silence.
//!
//! Two things are proved:
//!
//! 1. A decode produces exactly the raster its geometry describes, and every
//!    operation that consumes a field agrees with that raster.
//! 2. **The CPU painter is the GPU path's oracle.** The shader's arithmetic
//!    (`fieldglass::shader_index` over `shader_values`) selects the same lookup
//!    entry `Palette::index` does, to within one entry at a bin edge. The
//!    browser smoke page checks the real GLSL against this same rule; this
//!    checks the rule itself, on real data, with no GPU.

// A build without one of these leaves out the tests that read it, and so
// leaves some helpers and fixtures here unused (#2429).
#![cfg_attr(not(feature = "grib1"), allow(dead_code, unused_imports))]

use fieldglass::{
    DecodeOptions, Dtype, Palette, PaletteOptions, RenderOptions, ScaleMode, Session, Values,
    colormaps, shader_index, shader_mask, shader_values,
};

/// Committed fixtures covering all four modeled grid families and a spread of
/// §5 packings. Paths are relative to this crate's directory.
const FIXTURES: &[(&str, &str)] = &[
    (
        "latlon / simple",
        "../fieldglass-grib2/tests/fixtures/gfs_c255_latlon.grib2",
    ),
    (
        "lambert / complex+spd",
        "../fieldglass-grib2/tests/fixtures/hrrr_complex_spd_lambert.grib2",
    ),
    (
        "lambert / jpeg2000",
        "../fieldglass-grib2/tests/fixtures/rap_jpeg2000_lambert.grib2",
    ),
    (
        // GRIB1, and the polar stereographic grid with real spacings — the
        // GRIB2 `polar_stereographic_surface.grib2` fixture declares Dx = Dy = 0
        // and is covered separately by `a_degenerate_grid_is_declined`.
        "grib1 polar stereographic",
        "../fieldglass-grib1/tests/fixtures/cmc_wind_300_2010052400_p012.grib",
    ),
    (
        "grib1 reduced gaussian",
        "../fieldglass-grib1/tests/fixtures/reduced_gg_n32.grib1",
    ),
    (
        "reduced gaussian",
        "../fieldglass-grib2/tests/fixtures/reduced_gaussian_pressure_level.grib2",
    ),
    (
        "regular gaussian",
        "../fieldglass-grib2/tests/fixtures/regular_gaussian_f32.grib2",
    ),
];

fn open(path: &str) -> Session {
    let bytes = std::fs::read(path).unwrap_or_else(|e| panic!("{path}: {e}"));
    Session::open(bytes).unwrap_or_else(|e| panic!("{path}: {e}"))
}

#[cfg(feature = "grib1")]
#[test]
fn a_decode_fills_the_raster_its_geometry_describes() {
    for (label, path) in FIXTURES {
        let session = open(path);
        assert!(session.count() > 0, "{label}: no messages");
        let field = session
            .decode(0, &DecodeOptions::default())
            .unwrap_or_else(|e| panic!("{label}: {e}"));

        let cells = (field.ni as usize) * (field.nj as usize);
        assert_eq!(field.values.len(), cells, "{label}: value count");
        assert_eq!(field.mask.len(), cells, "{label}: mask length");
        assert_eq!(
            (field.georef.ni, field.georef.nj),
            (Some(field.ni), Some(field.nj)),
            "{label}: the georef and the field disagree about the raster"
        );
        assert!(
            field.stats.valid_count > 0,
            "{label}: every cell decoded as absent, which is not a field"
        );
        assert_eq!(
            field.stats.valid_count as usize,
            field.mask.iter().filter(|&&m| m == 1).count(),
            "{label}: valid_count does not match the mask"
        );
        // Absent cells must not color the range.
        let (min, max) = (field.stats.min.expect("min"), field.stats.max.expect("max"));
        for k in 0..cells {
            if field.mask[k] == 1 {
                let v = field.values.get(k).expect("present value");
                assert!(v.is_finite() && v >= min && v <= max, "{label}: cell {k}");
            }
        }
        assert!(
            field.georef.proj4.is_some(),
            "{label}: a modeled family must name its CRS"
        );
    }
}

/// The grid places its own first point, through the field a host actually got.
#[cfg(feature = "grib1")]
#[test]
fn probe_at_the_grids_own_corner_lands_on_cell_zero() {
    for (label, path) in FIXTURES {
        let session = open(path);
        let field = session.decode(0, &DecodeOptions::default()).expect(label);
        let (lat, lon) = field
            .georef
            .geometry
            .forward(0, 0)
            .unwrap_or_else(|| panic!("{label}: no first point"));
        let probe = session
            .probe(&field, lat, lon)
            .unwrap_or_else(|| panic!("{label}: the grid refused its own corner"));
        assert!(probe.i.abs() < 1e-6, "{label}: i = {}", probe.i);
        assert!(probe.j.abs() < 1e-6, "{label}: j = {}", probe.j);
    }
}

/// `Auto` never loses a digit. Whatever width it picked, converting back to
/// `f64` must reproduce the `f64` decode exactly for every present cell.
#[cfg(feature = "grib1")]
#[test]
fn the_automatic_dtype_is_lossless() {
    for (label, path) in FIXTURES {
        let session = open(path);
        let auto = session.decode(0, &DecodeOptions::default()).expect(label);
        // `#[non_exhaustive]` on the API types means an options struct is
        // built from its default and adjusted, never with a struct literal;
        // that is what lets a field be added without breaking a host.
        let mut wide_options = DecodeOptions::default();
        wide_options.dtype = Dtype::F64;
        let wide = session.decode(0, &wide_options).expect(label);
        for k in 0..auto.mask.len() {
            if auto.mask[k] == 1 {
                assert_eq!(
                    auto.values.get(k),
                    wide.values.get(k),
                    "{label}: cell {k} changed under the automatic dtype ({:?})",
                    auto.values.dtype()
                );
            }
        }
    }
}

/// A warp with no window asked for covers the source's own extent and produces
/// a raster of about as many cells, with something in it: a geographic grid's
/// own `ni × nj`, and a projected grid's cells in its window's shape in degrees
/// (#2688).
#[cfg(feature = "grib1")]
#[test]
fn a_warp_covers_the_sources_own_extent() {
    for (label, path) in FIXTURES {
        let session = open(path);
        let field = session.decode(0, &DecodeOptions::default()).expect(label);
        // Nearest, so the comparison is against the field's own present count
        // rather than against bilinear's eroded edge: a bitmapped field (the
        // GFS fixture is 27% present) would otherwise make any threshold here
        // a statement about the bitmap, not about the warp.
        let mut options = fieldglass::WarpOptions::default();
        options.resampling = fieldglass::Resampling::Nearest;
        let out = session
            .warp(&field, &options)
            .unwrap_or_else(|e| panic!("{label}: {e}"));
        if matches!(field.georef.kind.as_str(), "latlon" | "gaussian") {
            assert_eq!((out.width, out.height), (field.ni, field.nj), "{label}");
        } else {
            let pixels = f64::from(out.width) * f64::from(out.height);
            let cells = f64::from(field.ni) * f64::from(field.nj);
            assert!(
                (pixels / cells - 1.0).abs() < 0.01,
                "{label}: {} × {} for {} × {} cells",
                out.width,
                out.height,
                field.ni,
                field.nj
            );
        }
        assert_eq!(out.values.len(), out.mask.len(), "{label}");
        let present = out.mask.iter().filter(|&&m| m == 1).count();
        let valid = field.stats.valid_count as usize;
        // A geographic grid's own box *is* the grid, so a nearest warp at the
        // same size is close to the identity. A projected grid's box is the
        // enclosing lat/lon rectangle of a conic or polar domain, whose corners
        // are legitimately outside it, so it keeps less — but never a minority.
        let floor = match field.georef.kind.as_str() {
            "latlon" | "gaussian" => 0.95,
            _ => 0.60,
        };
        let kept = present as f64 / valid as f64;
        assert!(
            kept >= floor,
            "{label}: a nearest warp onto the grid's own box kept {kept:.3} of the \
             field's {valid} present cells, below the {floor} floor for a \
             {} grid",
            field.georef.kind
        );
    }
}

/// **The acceptance rule.** For every fixture and a spread of palette options,
/// the shader's `f32` arithmetic over the rebased field selects the same lookup
/// entry the CPU painter does, never more than one entry away, and it agrees
/// exactly about which cells have no color at all.
#[cfg(feature = "grib1")]
#[test]
fn the_shader_arithmetic_matches_the_cpu_painter() {
    let mut reversed = PaletteOptions::default();
    reversed = reversed.with_colormap(fieldglass::ColormapChoice::Named(
        colormaps()[3].name().to_string(),
    ));
    reversed.reversed = true;

    // A log ramp over a wide positive domain: the case where `t0` is a
    // logarithm and the rebasing has to happen before the narrowing.
    let mut log10 = PaletteOptions::default();
    log10.scale = fieldglass::ScaleMode::Log10;
    log10.min = Some(1.0);
    log10.max = Some(1.0e5);

    let cases: Vec<(&str, PaletteOptions)> = vec![
        ("default linear", PaletteOptions::default()),
        ("reversed, named colormap", reversed),
        ("log10", log10),
    ];

    let mut compared = 0usize;
    let mut off_by_one = 0usize;
    for (label, path) in FIXTURES {
        let session = open(path);
        let field = session.decode(0, &DecodeOptions::default()).expect(label);
        for (case, options) in &cases {
            let palette = session
                .palette(&field, options)
                .unwrap_or_else(|e| panic!("{label} / {case}: {e}"));
            let d = shader_values(&field, &palette);
            let gpu_mask = shader_mask(&field, &palette);
            let span = (palette.t1 - palette.t0) as f32;

            for k in 0..field.mask.len() {
                let value = field.values.get(k).expect("cell");
                let cpu = (field.mask[k] == 1).then(|| palette.index(value)).flatten();
                // Which cells have no color must agree exactly: an
                // off-by-one there is a hole in the picture, not a shade.
                assert_eq!(
                    gpu_mask[k] == 1,
                    cpu.is_some(),
                    "{label} / {case}: cell {k} disagrees about being paintable"
                );
                let Some(cpu) = cpu else { continue };
                let gpu = shader_index(d[k], span);
                compared += 1;
                let delta = i32::from(gpu) - i32::from(cpu);
                assert!(
                    delta.abs() <= 1,
                    "{label} / {case}: cell {k} value {value} → GPU {gpu}, CPU {cpu}"
                );
                if delta != 0 {
                    off_by_one += 1;
                }
            }
        }
    }
    // Printed so the margin is visible in a CI log rather than only the
    // pass/fail: a rate creeping toward the ceiling is the early warning.
    println!("shader vs painter: {off_by_one} of {compared} cells differ by one entry");
    assert!(compared > 100_000, "only {compared} cells compared");
    // A bin edge is where the two roundings can land on opposite sides. If a
    // meaningful fraction differs, the arithmetic has drifted rather than the
    // rounding.
    let ratio = off_by_one as f64 / compared as f64;
    assert!(
        ratio < 1e-3,
        "{off_by_one} of {compared} cells ({ratio:.2e}) differ; \
         bin-edge rounding alone should be far rarer"
    );
}

/// A palette is data, and data has to survive the trip to a host. The workspace
/// enables serde_json's `float_roundtrip`, so this is bit-exact.
#[test]
fn a_palette_survives_the_json_trip_a_host_makes() {
    let palette = Palette::build(
        &colormaps()[0],
        fieldglass::RampOrder::Reversed,
        0.5,
        1250.0,
        ScaleMode::Log10,
    );
    let json = serde_json::to_string(&palette).expect("serialize");
    let back: Palette = serde_json::from_str(&json).expect("deserialize");
    assert_eq!(palette, back);
}

/// An index past the end is a named error, not a panic and not an empty field.
#[test]
fn an_out_of_range_message_is_a_named_error() {
    let session = open(FIXTURES[0].1);
    let count = session.count();
    let err = session
        .decode(count, &DecodeOptions::default())
        .expect_err("should refuse");
    assert_eq!(err.code(), "no_such_message");
    assert_eq!(
        session.message(count).expect_err("refuse").code(),
        err.code()
    );
}

/// A grid whose GDS declares zero spacing places every point at the same spot.
/// It must decline rather than answer, or a probe anywhere returns cell (0, 0)
/// and a warp draws a stripe.
///
/// The georeference used to report `dx: Some(0.0)` for this file — a spacing
/// that is not one, handed to a host that would place the whole raster on a
/// single pixel — while `probe` and `warp` refused the same grid. #576 made the
/// affine agree with them: a raster with no resolvable position in its plane has
/// no affine, the way a Gaussian grid's rows have no constant `dy`.
#[test]
fn a_degenerate_grid_is_declined() {
    let session = open("../fieldglass-grib2/tests/fixtures/polar_stereographic_surface.grib2");
    let field = session
        .decode(0, &DecodeOptions::default())
        .expect("the values are still decodable");
    assert_eq!(field.georef.kind, "polar_stereo");
    assert_eq!(
        field.georef.affine, None,
        "the file says zero, so there is no spacing, no origin and no unit to report"
    );
    assert!(
        field.georef.proj4.is_some(),
        "the plane is still `+proj=stere`; it is this grid that cannot be put in it",
    );
    assert!(
        session.probe(&field, 60.0, 0.0).is_none(),
        "a grid with no spacing must place nothing"
    );
    let err = session
        .warp(&field, &Default::default())
        .expect_err("and must refuse to warp");
    // `unsupported`, not `invalid_option`. The caller passed no options, so
    // blaming one was never right: it happened because the grid reported the
    // empty box at null island and the warp then rejected the zero-area window
    // it derived from it. The refusal names the grid's parameters, as the
    // render path's does for the same grid.
    assert_eq!(err.code(), "unsupported");
    assert!(
        err.to_string().contains("degenerate projection parameters"),
        "the message should say why: {err}"
    );

    // A window the caller names does not place the grid either: it says where
    // to look, not where the grid is. It used to warp through an inverse that
    // answers nothing and return a raster with every cell masked (#843).
    let mut window = fieldglass::WarpOptions::default();
    window.bounds = Some([-20.0, 40.0, -30.0, 60.0]);
    let windowed = session
        .warp(&field, &window)
        .expect_err("a window does not place the grid");
    assert_eq!(windowed.to_string(), err.to_string());

    // The zero-area window check is still the one that answers for a window the
    // caller asked for by hand, on a grid that places, which is the case it is
    // for.
    let placed = open(FIXTURES[0].1);
    let placed_field = placed.decode(0, &DecodeOptions::default()).expect("decode");
    let mut flat = fieldglass::WarpOptions::default();
    flat.bounds = Some([10.0, 10.0, 20.0, 30.0]);
    let explicit = placed
        .warp(&placed_field, &flat)
        .expect_err("a flat window encloses no area");
    assert_eq!(explicit.code(), "invalid_option");
}

/// A logarithm needs a positive domain. Left to `core`, a non-positive minimum
/// produces `-inf` or `NaN` bounds and paints every cell the low end of the
/// ramp — a picture that looks like data. It is refused here instead.
#[test]
fn a_log_scale_refuses_a_non_positive_minimum() {
    let session = open(FIXTURES[0].1);
    let field = session
        .decode(0, &DecodeOptions::default())
        .expect("decode");
    for min in [0.0, -5.0, f64::NAN] {
        let mut options = PaletteOptions::default();
        options.scale = fieldglass::ScaleMode::Log10;
        options.min = Some(min);
        options.max = Some(1000.0);
        let Err(err) = session.palette(&field, &options) else {
            panic!("a log ramp starting at {min} has no domain and must be refused");
        };
        assert_eq!(err.code(), "invalid_option", "min = {min}");
    }
}

/// An unknown colormap or scale name is an error, not a silent fallback: a host
/// that misspells one should hear about it rather than get the default.
#[test]
fn an_unknown_palette_name_is_refused() {
    let session = open(FIXTURES[0].1);
    let field = session
        .decode(0, &DecodeOptions::default())
        .expect("decode");

    let mut bad_colormap = PaletteOptions::default();
    bad_colormap = bad_colormap.with_colormap(fieldglass::ColormapChoice::Named(
        "not-a-colormap".to_string(),
    ));
    assert_eq!(
        session
            .palette(&field, &bad_colormap)
            .expect_err("unknown colormap")
            .code(),
        "invalid_option"
    );

    // A scale is typed now (#1075): an unknown name cannot be built in Rust,
    // and a host's is refused as the options are read, naming the nearest.
    let bad_scale = serde_json::from_value::<PaletteOptions>(serde_json::json!({
        "scale": "log"
    }))
    .expect_err("unknown scale");
    assert!(
        bad_scale.to_string().contains("did you mean \"log10\"?"),
        "{bad_scale}"
    );
}

/// Bytes that are not a container this build knows are refused by code, so a
/// host can tell "wrong file" from "broken file".
#[test]
fn unknown_bytes_are_refused_by_code() {
    let Err(err) = Session::open(vec![0u8; 64]) else {
        panic!("64 zero bytes are not a container and must be refused");
    };
    assert_eq!(err.code(), "unsupported_format");
}

/// A boustrophedon field reaches a host in raster order, and is flipped exactly
/// once.
///
/// This crate used to undo alternate-row scanning itself, mirroring what
/// `fieldglass-napi` did, because `decode_message_values` did not (#541). It
/// does now — so the copy had to go, and applying it a second time here would
/// have flipped the rows straight back. That failure is invisible to every
/// other check in this file: the raster keeps its shape, its length, its mask
/// and its statistics, and only the position of each value changes. So compare
/// against the crate the session decodes through, which is pinned point for
/// point against eccodes' geoiterator in
/// `fieldglass-grib2/tests/decode_alternate_rows.rs`.
#[test]
fn an_alternate_row_grid_is_not_flipped_twice() {
    const PATH: &str = "../fieldglass-grib2/tests/fixtures/alternate_row_lambert.grib2";
    let bytes = std::fs::read(PATH).unwrap_or_else(|e| panic!("{PATH}: {e}"));

    let reader =
        fieldglass_grib2::Grib2Reader::from_bytes(bytes.clone()).expect("the fixture parses");
    assert_eq!(
        reader.messages()[0].gds().scanning_mode(),
        Some(80),
        "the fixture must still carry alternate-row scanning for this to test anything"
    );
    let want = reader.decode_message_values(0).expect("decode succeeds");

    let session = Session::open(bytes).expect("the fixture opens");
    let field = session
        .decode(0, &DecodeOptions::default())
        .expect("decode succeeds");

    let got: Vec<f64> = match &field.values {
        Values::F32(v) => v.iter().copied().map(f64::from).collect(),
        Values::F64(v) => v.clone(),
        // `Values` is `#[non_exhaustive]`; a width added later still has to
        // arrive in raster order, so make that a failure rather than a skip.
        other => panic!("unhandled value width: {other:?}"),
    };
    assert_eq!(got.len(), want.len());
    for (i, (&a, b)) in got.iter().zip(&want).enumerate() {
        let b = b.expect("the fixture carries no bitmap");
        assert!(
            (a - b).abs() < 1e-9,
            "point {i}: session gave {a}, the decoder gave {b} — the rows were flipped twice"
        );
    }
}

/// `Session::render` and `render::probe_pixel` agree about which grid row a
/// raster row is, for a grid stored south-to-north as well as one stored
/// north-down (#573).
///
/// Before this, `Session::render` passed the caller's `flip_y` straight to the
/// painter while `probe_pixel` and `overlay_polylines` first composed it with
/// `Scan::source_rows`. So a `jScansPositively` field rendered through
/// the wasm host drew south-up while the same field in VS Code drew north-up,
/// and the crate's own two spellings of "the source view" disagreed about the
/// row under a pixel. `Georef::scan` still hands the flag to a host — it is on
/// the DTO for that reason — but a host that composed it itself would now flip
/// twice, so the flag is applied here, in one place, and the hosts pass the
/// user's request straight through.
///
/// The two fixtures are the control pair: without the north-down one, an
/// implementation that flipped *everything* would pass.
#[cfg(feature = "grib1")]
#[test]
fn render_and_the_pixel_probe_agree_about_which_row_a_pixel_is() {
    // (fixture, whether the message says its rows run south to north)
    const CASES: [(&str, bool); 2] = [
        (
            "../fieldglass-grib1/tests/fixtures/cmc_wind_300_2010052400_p012.grib",
            true,
        ),
        (
            "../fieldglass-grib2/tests/fixtures/regular_latlon_surface.grib2",
            false,
        ),
    ];

    for (path, j_positive) in CASES {
        let session = open(path);
        let field = session
            .decode(0, &DecodeOptions::default())
            .expect("decode succeeds");
        assert_eq!(
            field.georef.scan.j_positive, j_positive,
            "{path}: the fixture no longer has the scan order this case is about"
        );

        let palette_options = PaletteOptions::default()
            .with_colormap(fieldglass::ColormapChoice::Named("viridis".into()));
        let raster = session
            .render(&field, &palette_options, fieldglass::Orientation::NorthUp)
            .expect("the source raster paints");
        let palette = session
            .palette(&field, &palette_options)
            .expect("the palette builds");

        // Which grid row the raster's first row must show: the last for a
        // south-to-north grid, the first otherwise. The *whole* row, not its
        // first pixel: two rows of a smooth field can share a color at column
        // zero, and an assertion that only looked there would pass either way.
        let top_row = if j_positive { field.nj - 1 } else { 0 };
        let start = (top_row as usize) * field.ni as usize;
        let expected: Vec<u8> = (0..field.ni as usize)
            .flat_map(|i| {
                let cell = start + i;
                palette.rgba(
                    field
                        .values
                        .get(cell)
                        .filter(|_| field.mask[cell] == 1)
                        .unwrap_or(f64::NAN),
                )
            })
            .collect();
        assert_eq!(
            &raster.rgba[..expected.len()],
            &expected[..],
            "{path}: the first painted row is not grid row {top_row}"
        );

        // And the pixel probe, asked about that same pixel of that same view,
        // must name the same row.
        let cells: Vec<Option<f64>> = (0..field.mask.len())
            .map(|k| (field.mask[k] == 1).then(|| field.values.get(k)).flatten())
            .collect();
        let source = field.source();
        let probe = fieldglass::render::probe_pixel(
            &source,
            &cells,
            &RenderOptions::new(
                fieldglass::Projection::Source,
                fieldglass::Resampling::Nearest,
            ),
            0,
            0,
        )
        .expect("the source view probes")
        .expect("pixel (0, 0) is on the raster");
        assert_eq!(
            probe.grid_j,
            Some(top_row as i32),
            "{path}: probe_pixel and render disagree about the row under pixel (0, 0)"
        );
    }
}

/// Every `Session` method in `render` forwards to the free function of the same
/// name, and forwards *every* argument.
///
/// The five exist because a host whose handle is not a `Session` calls the free
/// functions directly while one that does hold a session wants methods, and a
/// forwarder that dropped or reordered an argument would compile, type-check
/// and pass every other gate in the tree: nothing else in the workspace calls
/// them through `Session` at all. Asserting equality against the free function
/// rather than against a recorded value keeps this a forwarding test — it stays
/// true when the underlying answer changes, and false the moment the two paths
/// stop agreeing.
#[test]
fn every_session_render_method_forwards_to_its_free_function() {
    let session = open("../fieldglass-grib2/tests/fixtures/gfs_c255_latlon.grib2");
    let field = session
        .decode(0, &DecodeOptions::default())
        .expect("the lat/lon fixture decodes");
    let cells: Vec<Option<f64>> = (0..field.mask.len())
        .map(|k| (field.mask[k] == 1).then(|| field.values.get(k)).flatten())
        .collect();
    let source = field.source();
    let options = RenderOptions::new(
        fieldglass::Projection::Equirectangular,
        fieldglass::Resampling::Nearest,
    );

    let free = fieldglass::render::project(&source, &cells, &options).expect("projects");
    let method = session
        .project(&source, &cells, &options)
        .expect("projects");
    assert_eq!(
        (free.width, free.height, free.values, free.mask),
        (method.width, method.height, method.values, method.mask),
        "Session::project and render::project disagree"
    );

    // Deliberately far apart, and neither near the raster's diagonal: a
    // forwarder that swapped the two would answer for pixel (37, 2) here, and
    // the assertion has to be able to tell that apart.
    let (px, py) = (2, 37);
    let free = fieldglass::render::probe_pixel(&source, &cells, &options, px, py).expect("probes");
    let method = session
        .probe_pixel(&source, &cells, &options, px, py)
        .expect("probes");
    assert_eq!(
        free.map(|p| (p.grid_i, p.grid_j, p.value)),
        method.map(|p| (p.grid_i, p.grid_j, p.value)),
        "Session::probe_pixel and render::probe_pixel disagree — a swapped or \
         dropped pixel argument would look exactly like this"
    );

    let free = fieldglass::render::contour_polylines(&source, &cells, &options, None)
        .expect("contours project");
    let method = session
        .contour_polylines(&source, &cells, &options, None)
        .expect("contours project");
    assert_eq!(
        (free.xy.len(), free.seg_lengths.clone()),
        (method.xy.len(), method.seg_lengths.clone()),
        "Session::contour_polylines and render::contour_polylines disagree"
    );

    // A two-point ring, so `ring_lengths` is not the same value as the
    // coordinate count and a forwarder that passed one for the other shows up.
    let latlon = [10.0, 20.0, 30.0, 40.0];
    let rings = [2u32];
    let free = fieldglass::render::overlay_polylines(&source, &options, &latlon, &rings)
        .expect("the overlay projects");
    let method = session
        .overlay_polylines(&source, &options, &latlon, &rings)
        .expect("the overlay projects");
    assert_eq!(
        (free.xy, free.seg_lengths),
        (method.xy, method.seg_lengths),
        "Session::overlay_polylines and render::overlay_polylines disagree"
    );

    for format in [fieldglass::CsvFormat::Matrix, fieldglass::CsvFormat::Long] {
        let free = fieldglass::render::field_csv(&source, &cells, format).expect("csv");
        let method = session.field_csv(&source, &cells, format).expect("csv");
        assert_eq!(
            free, method,
            "Session::field_csv and render::field_csv disagree on {format:?}"
        );
    }
}

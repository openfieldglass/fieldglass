//! The default palettes of a difference and a direction (#1972), through the
//! real path: a committed file read by `Session`, the subject built from what
//! the session lists, `default_palette`, and a render with the options the
//! default filled in.
//!
//! The fixtures are `tests/fixtures/palette_defaults.grib2` (a wind direction,
//! two temperatures whose difference runs from -3 to 8, and an ensemble
//! spread, a standard deviation, an ensemble mean, a change over time and a
//! probability of the direction) and `palette_wind_from_direction.nc` (the
//! same direction named by its CF standard name, a current direction over
//! -180 to 180 by its packed `valid_range`, a wave direction with only a
//! `long_name`, and a standard deviation of the direction by its
//! `cell_methods`), built by `tools/build_palette_default_fixtures.py`.

// A build without one of these leaves out the tests that read it, and so
// leaves some helpers and fixtures here unused (#2429).
#![cfg_attr(
    not(all(feature = "grib2", feature = "netcdf")),
    allow(dead_code, unused_imports)
)]

use fieldglass::Selection;
use fieldglass::{
    DecodeOptions, Field, Orientation, PaletteDefault, PaletteOptions, PaletteReason,
    PaletteSubject, RangeSource, Session, VariableInfo, default_palette,
};

const GRIB: &[u8] = include_bytes!("fixtures/palette_defaults.grib2");
const NETCDF: &[u8] = include_bytes!("fixtures/palette_wind_from_direction.nc");

/// Messages of `palette_defaults.grib2`.
const DIRECTION: u32 = 0;
const TEMPERATURE_A: u32 = 1;
const TEMPERATURE_B: u32 = 2;
const DIRECTION_SPREAD: u32 = 3;
const DIRECTION_STANDARD_DEVIATION: u32 = 4;
const DIRECTION_MEAN: u32 = 5;
const DIRECTION_CHANGE: u32 = 6;
const DIRECTION_PROBABILITY: u32 = 7;

fn session() -> Session {
    Session::open(GRIB.to_vec()).expect("the fixture opens")
}

fn decode(s: &Session, index: u32) -> Field {
    s.decode(index, &DecodeOptions::default()).expect("decodes")
}

/// The subject a host builds for message `index` as read.
fn message_subject(s: &Session, index: u32) -> PaletteSubject {
    let m = s.message(index).expect("listed");
    let mut subject = PaletteSubject::default();
    if let Some(units) = m.units {
        subject = subject.with_units(units);
    }
    if let Some(parameter) = m.parameter {
        subject = subject.with_parameter(parameter);
    }
    subject.with_fingerprint(m.fingerprint)
}

/// The variable `name` of the NetCDF fixture, and the subject a host builds
/// for it.
fn variable_subject(s: &Session, name: &str) -> (VariableInfo, PaletteSubject) {
    let v = s
        .variables()
        .into_iter()
        .find(|v| v.name == name)
        .expect("listed");
    let mut subject = PaletteSubject::default();
    if let Some(units) = v.units.clone() {
        subject = subject.with_units(units);
    }
    if let Some(name) = v.standard_name.clone() {
        subject = subject.with_standard_name(name);
    }
    if let Some(name) = v.long_name.clone() {
        subject = subject.with_long_name(name);
    }
    if let Some(range) = v.valid_range {
        subject = subject.with_valid_range(range);
    }
    if let Some(methods) = v.cell_methods.clone() {
        subject = subject.with_cell_methods(methods);
    }
    (v, subject)
}

fn value(field: &Field, cell: usize) -> f64 {
    match &field.values {
        fieldglass::Values::F32(v) => f64::from(v[cell]),
        fieldglass::Values::F64(v) => v[cell],
        other => panic!("unexpected values {other:?}"),
    }
}

/// The RGB the raster painted cell `cell` with. The source raster is the
/// grid as stored, north up, and this grid is stored north to south.
fn rgb(rgba: &[u8], cell: usize) -> [i32; 3] {
    [0, 1, 2].map(|c| i32::from(rgba[cell * 4 + c]))
}

/// The largest per-channel step between two neighboring entries of a
/// palette's lookup table: what "adjacent colors" means here.
fn largest_neighbor_step(lut: &[u8]) -> i32 {
    (0..255)
        .map(|i| step(rgb(lut, i), rgb(lut, i + 1)))
        .max()
        .expect("256 entries")
}

fn step(a: [i32; 3], b: [i32; 3]) -> i32 {
    (0..3)
        .map(|c| (a[c] - b[c]).abs())
        .max()
        .expect("3 channels")
}

fn the_default(subject: &PaletteSubject) -> PaletteDefault {
    default_palette(subject)
        .expect("a known subject")
        .expect("this field has a default")
}

#[cfg(feature = "grib2")]
#[test]
fn a_wind_direction_message_is_drawn_cyclic_with_359_9_beside_0_1() {
    let s = session();
    let subject = message_subject(&s, DIRECTION);
    let default = the_default(&subject);
    assert_eq!(default.reason, PaletteReason::Direction, "{subject:?}");
    assert_eq!(default.colormap, "phase");

    let field = decode(&s, DIRECTION);
    // The fixture's first four cells, which the builder pinned.
    let cells = [0.0, 0.1, 359.9, 360.0];
    for (cell, want) in cells.iter().enumerate() {
        assert!((value(&field, cell) - want).abs() < 1e-6, "cell {cell}");
    }

    let options = default.apply_to_palette(PaletteOptions::default());
    let raster = s
        .render(&field, &options, Orientation::NorthUp)
        .expect("renders");
    assert_eq!(
        (raster.range.used_min, raster.range.used_max),
        (Some(0.0), Some(360.0))
    );
    assert_eq!(raster.range.range_source, RangeSource::Manual);
    let palette = s.palette(&field, &options).expect("a palette");
    let near = largest_neighbor_step(&palette.lut);
    let px = |cell| rgb(&raster.rgba, cell);
    // 0 and 360 are the same bearing, and 0.1 and 359.9 are 0.2° apart: each
    // pair paints colors no farther apart than two neighboring entries.
    assert!(
        step(px(0), px(3)) <= near,
        "0 vs 360: {:?} {:?}",
        px(0),
        px(3)
    );
    assert!(
        step(px(1), px(2)) <= near,
        "0.1 vs 359.9: {:?} {:?}",
        px(1),
        px(2)
    );

    // Viridis over the data's range, what this field got before, puts them
    // at opposite ends.
    let before = s
        .render(&field, &PaletteOptions::default(), Orientation::NorthUp)
        .expect("renders");
    let before_rgb = |cell| rgb(&before.rgba, cell);
    assert!(
        step(before_rgb(1), before_rgb(2)) > 100,
        "viridis spreads them apart"
    );
}

#[cfg(feature = "grib2")]
#[test]
fn a_difference_is_drawn_balance_symmetric_about_zero_with_zero_in_the_middle() {
    let s = session();
    let a = decode(&s, TEMPERATURE_A);
    let b = decode(&s, TEMPERATURE_B);
    // The subject of a Compare map is its operation, not either field.
    assert_eq!(
        default_palette(&message_subject(&s, TEMPERATURE_A)).expect("known"),
        None
    );
    let diff = s
        .combine(&a, &b, "a_minus_b".parse().expect("an op"))
        .expect("aligned");
    assert_eq!((diff.stats.min, diff.stats.max), (Some(-3.0), Some(8.0)));

    let default = the_default(&PaletteSubject::default().with_combine_op("a_minus_b".into()));
    assert_eq!(default.reason, PaletteReason::Difference);
    assert_eq!(default.colormap, "balance");
    let options = default.apply_to_palette(PaletteOptions::default());
    let raster = s
        .render(&diff, &options, Orientation::NorthUp)
        .expect("renders");
    // ±max|value|: the data runs -3 to 8, so the range is -8 to 8.
    assert_eq!(
        (
            raster.range.used_min,
            raster.range.used_max,
            raster.range.center
        ),
        (Some(-8.0), Some(8.0), Some(0.0))
    );

    // Zero takes the map's middle entry, and a cell of no change paints it.
    let palette = s.palette(&diff, &options).expect("a palette");
    assert_eq!(palette.index(0.0), Some(128));
    let zero = (0..diff.values.len())
        .find(|&c| diff.mask[c] == 1 && value(&diff, c) == 0.0)
        .expect("a cell of no change");
    assert_eq!(rgb(&raster.rgba, zero), rgb(&palette.lut, 128));
    // And +8 and -8 take the two ends.
    assert_eq!(palette.index(8.0), Some(255));
    assert_eq!(palette.index(-8.0), Some(0));
}

#[cfg(feature = "grib2")]
#[test]
fn the_user_overrides_the_colormap_and_the_range_of_either_default() {
    let s = session();
    let diff = s
        .combine(
            &decode(&s, TEMPERATURE_A),
            &decode(&s, TEMPERATURE_B),
            "a_minus_b".parse().expect("an op"),
        )
        .expect("aligned");
    let default = the_default(&PaletteSubject::default().with_combine_op("a_minus_b".into()));
    let chosen = PaletteOptions::default()
        .with_colormap(fieldglass::ColormapChoice::Named("viridis".into()))
        .with_min(-1.0)
        .with_max(2.0);
    let options = default.apply_to_palette(chosen.clone());
    assert_eq!(options, chosen, "nothing of the user's is replaced");
    let raster = s
        .render(&diff, &options, Orientation::NorthUp)
        .expect("renders");
    assert_eq!(
        (
            raster.range.used_min,
            raster.range.used_max,
            raster.range.center
        ),
        (Some(-1.0), Some(2.0), None)
    );

    // One end alone is the user's too: the other comes from the data.
    let options = default.apply_to_palette(PaletteOptions::default().with_max(4.0));
    assert_eq!(options.colormap.as_deref(), Some("balance"));
    let raster = s
        .render(&diff, &options, Orientation::NorthUp)
        .expect("renders");
    assert_eq!(
        (raster.range.used_min, raster.range.used_max),
        (Some(-3.0), Some(4.0))
    );

    let dir = decode(&s, DIRECTION);
    let default = the_default(&message_subject(&s, DIRECTION));
    let options = default.apply_to_palette(
        PaletteOptions::default().with_colormap(fieldglass::ColormapChoice::Named("plasma".into())),
    );
    assert_eq!(options.colormap.as_deref(), Some("plasma"));
    let raster = s
        .render(&dir, &options, Orientation::NorthUp)
        .expect("renders");
    assert_eq!(
        (raster.range.used_min, raster.range.used_max),
        (Some(0.0), Some(360.0))
    );
}

#[cfg(feature = "netcdf")]
#[test]
fn a_netcdf_direction_is_recognized_by_its_standard_name() {
    let s = Session::open(NETCDF.to_vec()).expect("opens");
    let var = s
        .variables()
        .into_iter()
        .find(|v| v.name == "wdir")
        .expect("listed");
    assert_eq!(var.standard_name.as_deref(), Some("wind_from_direction"));
    let mut subject =
        PaletteSubject::default().with_standard_name(var.standard_name.clone().expect("named"));
    if let Some(units) = var.units.clone() {
        subject = subject.with_units(units);
    }
    let default = the_default(&subject);
    assert_eq!(default.reason, PaletteReason::Direction);
    assert_eq!(default.colormap, "phase");
    // The coordinates are listed with no standard name of the wind's (`wdir_sd`,
    // its standard deviation, shares it on purpose).
    for v in s.variables() {
        if !["wdir", "wdir_sd"].contains(&v.name.as_str()) {
            assert_ne!(
                v.standard_name.as_deref(),
                Some("wind_from_direction"),
                "{}",
                v.name
            );
        }
    }
}

#[cfg(feature = "grib2")]
#[test]
fn a_statistic_of_a_direction_that_is_not_a_value_is_no_direction_and_a_mean_is() {
    let s = session();
    for index in [
        DIRECTION_SPREAD,
        DIRECTION_STANDARD_DEVIATION,
        DIRECTION_CHANGE,
        DIRECTION_PROBABILITY,
    ] {
        let m = s.message(index).expect("listed");
        // The template says what it is; the parameter and units don't.
        assert_eq!(m.parameter, s.message(DIRECTION).expect("listed").parameter);
        assert_eq!(m.units, s.message(DIRECTION).expect("listed").units);
        let subject = message_subject(&s, index);
        assert_eq!(
            default_palette(&subject).expect("known"),
            None,
            "message {index}"
        );
    }
    let mean = message_subject(&s, DIRECTION_MEAN);
    assert_eq!(the_default(&mean).reason, PaletteReason::Direction);
}

#[cfg(feature = "netcdf")]
#[test]
fn a_variable_whose_cell_methods_make_it_a_standard_deviation_is_no_direction() {
    let s = Session::open(NETCDF.to_vec()).expect("opens");
    let (var, subject) = variable_subject(&s, "wdir_sd");
    // Named and measured as the direction is; only its cell methods differ.
    assert_eq!(var.standard_name.as_deref(), Some("wind_from_direction"));
    assert_eq!(var.units.as_deref(), Some("degree"));
    assert_eq!(
        var.cell_methods.as_deref(),
        Some("time: standard_deviation")
    );
    assert_eq!(default_palette(&subject).expect("known"), None);
    let (wdir, _) = variable_subject(&s, "wdir");
    assert_eq!(wdir.cell_methods, None);
}

#[cfg(feature = "netcdf")]
#[test]
fn a_direction_declared_over_minus_180_to_180_is_drawn_over_it() {
    let s = Session::open(NETCDF.to_vec()).expect("opens");
    let (var, subject) = variable_subject(&s, "cdir");
    // The packed range, -18000 to 18000 at a `float` 0.01, unpacked: -180
    // to 180 to a few millionths of a degree.
    let near = |got: Option<f64>, want: f64| got.is_some_and(|g| (g - want).abs() < 1e-4);
    let [low, high] = var.valid_range.expect("declared");
    assert!(
        near(Some(low), -180.0) && near(Some(high), 180.0),
        "{low} {high}"
    );
    let default = the_default(&subject);
    assert_eq!(default.colormap, "phase");
    assert_eq!(
        (default.range_min, default.range_max),
        (Some(low), Some(high))
    );

    let field = s
        .decode_slice(
            var.index,
            var.default_y_dim,
            var.default_x_dim,
            &Selection::new(),
            &DecodeOptions::default(),
        )
        .expect("decodes");
    let cells = [-180.0, -179.9, 179.9, 180.0];
    for (cell, want) in cells.iter().enumerate() {
        assert!((value(&field, cell) - want).abs() < 1e-4, "cell {cell}");
    }
    let options = default.apply_to_palette(PaletteOptions::default());
    let raster = s
        .render(&field, &options, Orientation::NorthUp)
        .expect("renders");
    assert!(
        near(raster.range.used_min, -180.0) && near(raster.range.used_max, 180.0),
        "{:?}",
        raster.range
    );
    let palette = s.palette(&field, &options).expect("a palette");
    let near = largest_neighbor_step(&palette.lut);
    let px = |cell| rgb(&raster.rgba, cell);
    assert!(
        step(px(0), px(3)) <= near,
        "-180 vs 180: {:?} {:?}",
        px(0),
        px(3)
    );
    assert!(
        step(px(1), px(2)) <= near,
        "-179.9 vs 179.9: {:?} {:?}",
        px(1),
        px(2)
    );
    // Over 0 to 360, every negative bearing would take 0's color.
    let clamped = s
        .render(
            &field,
            &PaletteOptions::default()
                .with_colormap(fieldglass::ColormapChoice::Named("phase".into()))
                .with_min(0.0)
                .with_max(360.0),
            Orientation::NorthUp,
        )
        .expect("renders");
    assert_eq!(
        rgb(&clamped.rgba, 0),
        rgb(&clamped.rgba, 1),
        "clamped to one color"
    );
}

#[cfg(feature = "netcdf")]
#[test]
fn a_variable_with_only_a_long_name_is_recognized_by_it() {
    let s = Session::open(NETCDF.to_vec()).expect("opens");
    let (var, subject) = variable_subject(&s, "mwd");
    assert_eq!(var.standard_name, None);
    assert_eq!(var.long_name.as_deref(), Some("Mean wave direction"));
    assert_eq!(var.units.as_deref(), Some("Degree true"));
    let default = the_default(&subject);
    assert_eq!(
        (
            default.colormap.as_str(),
            default.range_min,
            default.range_max
        ),
        ("phase", Some(0.0), Some(360.0))
    );
}

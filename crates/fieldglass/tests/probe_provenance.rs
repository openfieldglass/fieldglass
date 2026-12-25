//! Every probe says how its value was obtained (#1973): the cell it read, how
//! it chose that cell, and how each field it read came from the file. Through
//! `Session` over committed fixtures, the path the browser host takes, and
//! through the pixel probe the Node addon builds its readout from.
//!
//! What is pinned is that the fact is the one the value came from: the cell
//! named is the cell whose value `value` is, a spectral field says the
//! truncation its values carry, a HEALPix field says it was resampled, and a
//! masked cell or operand says so.

// A build without one of these leaves out the tests that read it, and so
// leaves some helpers and fixtures here unused (#2429).
#![cfg_attr(
    not(all(feature = "grib1", feature = "grib2", feature = "netcdf")),
    allow(dead_code, unused_imports)
)]

use fieldglass::Selection;
use fieldglass::render::probe_pixel;
use fieldglass::{
    CombineOp, DecodeOptions, Dtype, Field, ProbeMethod, ProbeProvenance, ProbeSource, Projection,
    RenderOptions, Resampling, Session, ValueOrigin,
};

const GRIB1: &str = "../fieldglass-grib1/tests/fixtures";
const GRIB2: &str = "../fieldglass-grib2/tests/fixtures";

fn session(path: &str) -> Session {
    Session::open(std::fs::read(path).unwrap_or_else(|e| panic!("{path}: {e}"))).expect("open")
}

fn decode(session: &Session, index: u32) -> Field {
    session
        .decode(index, &DecodeOptions::new(Dtype::Auto))
        .expect("decodes")
}

/// The geographic point of cell `(i, j)` of message `index`, from the
/// geometry its field is placed on.
fn point_of(field: &Field, i: u32, j: u32) -> (f64, f64) {
    field
        .georef
        .geometry
        .forward(i, j)
        .unwrap_or_else(|| panic!("cell ({i}, {j}) has a position"))
}

/// The value the field holds at cell `(i, j)`, `None` where masked.
fn value_at(field: &Field, i: u32, j: u32) -> Option<f64> {
    let k = (j * field.ni + i) as usize;
    (field.mask[k] == 1).then(|| field.values.get(k)).flatten()
}

fn one(origin: ValueOrigin, masked: bool) -> Vec<ProbeSource> {
    vec![ProbeSource::new(origin, masked)]
}

/// A decoded grid names the cell it read, and that cell holds the value it
/// reports: the readout's `nearest cell (i, j)` is the cell, not a rounding
/// the host made up.
#[cfg(feature = "grib2")]
#[test]
fn a_decoded_grid_names_the_nearest_cell_it_read() {
    let s = session(&format!("{GRIB2}/ccsds_regular_latlon.grib2"));
    let field = decode(&s, 0);
    assert_eq!(field.origin, ValueOrigin::Decoded);
    let (ni, nj) = (field.ni, field.nj);
    for (i, j) in [(0, 0), (ni - 1, 0), (ni / 2, nj / 2), (1, nj - 1)] {
        let (lat, lon) = point_of(&field, i, j);
        let probe = s.probe(&field, lat, lon).expect("on the grid");
        assert_eq!(
            probe.provenance,
            ProbeProvenance::new(
                ProbeMethod::Nearest,
                Some([i, j]),
                one(ValueOrigin::Decoded, false)
            ),
            "cell ({i}, {j})"
        );
        assert_eq!(probe.value, value_at(&field, i, j), "cell ({i}, {j})");
        // `probe_message` reports the same reading.
        let by_index = s.probe_message(0, lat, lon).expect("probes").expect("hit");
        assert_eq!(by_index.provenance, probe.provenance);
    }
}

/// A NetCDF slice is decoded too, scale and offset applied or not.
#[cfg(feature = "netcdf")]
#[test]
fn a_netcdf_slice_is_decoded() {
    let s = session("../fieldglass-netcdf/tests/fixtures/goes16_abi_cmip.nc");
    let var = s
        .variables()
        .iter()
        .find(|v| v.name == "CMI")
        .expect("CMI")
        .clone();
    let (y, x) = (
        var.detected_y_dim.expect("y"),
        var.detected_x_dim.expect("x"),
    );
    let field = s
        .decode_slice(
            var.index,
            y,
            x,
            &Selection::new(),
            &DecodeOptions::default(),
        )
        .expect("decodes");
    assert_eq!(field.origin, ValueOrigin::Decoded);
    let (i, j) = (field.ni / 2, field.nj / 2);
    let (lat, lon) = point_of(&field, i, j);
    let probe = s.probe(&field, lat, lon).expect("on the disc");
    assert_eq!(probe.provenance.cell, Some([i, j]));
    assert_eq!(
        probe.provenance.sources,
        one(ValueOrigin::Decoded, probe.value.is_none())
    );
}

/// A spectral message's values are synthesized, at the truncation the map
/// carries: the declared one when the grid carries it all, the band limit
/// when it does not (#637). Both editions, which are separate decode arms.
#[cfg(all(feature = "grib1", feature = "grib2"))]
#[test]
fn a_spectral_field_is_synthesized_at_the_truncation_it_carries() {
    for (path, origin) in [
        (
            format!("{GRIB1}/spectral_simple_t63.grib1"),
            ValueOrigin::synthesized(63, 63),
        ),
        (
            format!("{GRIB2}/spectral_complex_t63.grib2"),
            ValueOrigin::synthesized(63, 63),
        ),
        (
            format!("{GRIB1}/spectral_simple_t383.grib1"),
            ValueOrigin::synthesized(359, 383),
        ),
        (
            format!("{GRIB2}/spectral_simple_t383.grib2"),
            ValueOrigin::synthesized(359, 383),
        ),
    ] {
        let s = session(&path);
        assert_eq!(s.message_origin(0).expect("a message"), origin, "{path}");
        let field = decode(&s, 0);
        assert_eq!(field.origin, origin, "{path}");
        let (lat, lon) = point_of(&field, 240, 89);
        let probe = s.probe_message(0, lat, lon).expect("probes").expect("hit");
        assert_eq!(
            probe.provenance,
            ProbeProvenance::new(ProbeMethod::Nearest, Some([240, 89]), one(origin, false)),
            "{path}"
        );
        // A band-limited map carries the full-detail value beside it; one the
        // grid carries does not.
        assert_eq!(
            probe.full_detail.is_some(),
            matches!(probe.provenance.sources[0].origin, ValueOrigin::Synthesized { truncation, declared, .. } if truncation < declared),
            "{path}"
        );
    }
}

/// A HEALPix field is resampled: each cell holds a pixel's value.
#[cfg(feature = "grib2")]
#[test]
fn a_healpix_field_is_resampled() {
    for name in ["healpix_n4_ring.grib2", "healpix_n2_nested.grib2"] {
        let s = session(&format!("{GRIB2}/{name}"));
        assert_eq!(
            s.message_origin(0).expect("a message"),
            ValueOrigin::Resampled
        );
        let field = decode(&s, 0);
        assert_eq!(field.origin, ValueOrigin::Resampled, "{name}");
        let (lat, lon) = point_of(&field, 3, 5);
        let probe = s.probe(&field, lat, lon).expect("on the globe");
        assert_eq!(
            probe.provenance,
            ProbeProvenance::new(
                ProbeMethod::Nearest,
                Some([3, 5]),
                one(ValueOrigin::Resampled, false)
            ),
            "{name}"
        );
    }
}

/// A masked cell says so, with the cell named; the cell beside it, present,
/// does not.
#[cfg(feature = "grib2")]
#[test]
fn a_masked_cell_says_so() {
    let s = session(&format!("{GRIB2}/spd2_bitmap_leading_masked.grib2"));
    let field = decode(&s, 0);
    // Cells 0, 1 and 2 are masked in scan order, 3 is not (the fixture's
    // `_expected.json`).
    for (k, masked) in [(0, true), (2, true), (3, false)] {
        let (i, j) = (k % field.ni, k / field.ni);
        assert_eq!(value_at(&field, i, j).is_none(), masked, "cell {k}");
        let (lat, lon) = point_of(&field, i, j);
        let probe = s.probe(&field, lat, lon).expect("on the grid");
        assert_eq!(probe.value.is_none(), masked, "cell {k}");
        assert_eq!(
            probe.provenance,
            ProbeProvenance::new(
                ProbeMethod::Nearest,
                Some([i, j]),
                one(ValueOrigin::Decoded, masked)
            ),
            "cell {k}"
        );
    }
}

/// A point outside a regional grid reads nothing, so there is no probe to
/// describe; a provenance with no cell lists no field.
#[cfg(feature = "grib2")]
#[test]
fn a_point_outside_the_grid_reads_no_field() {
    let s = session(&format!("{GRIB2}/hrrr_complex_spd_lambert.grib2"));
    let field = decode(&s, 0);
    assert!(s.probe(&field, -45.0, 0.0).is_none());
    assert!(s.probe_message(0, -45.0, 0.0).expect("probes").is_none());
    let nowhere =
        ProbeProvenance::new(ProbeMethod::Nearest, None, one(ValueOrigin::Decoded, false));
    assert!(nowhere.sources.is_empty(), "no cell is no field read");
}

/// A combined map lists both of its fields, each with whether it had a value
/// at the cell, which the combined value alone cannot say. A combined field
/// probed on its own says only that it is combined.
#[cfg(feature = "grib2")]
#[test]
fn a_combined_probe_says_how_each_side_was_obtained() {
    // Field 0 has a bitmap masking cells 1, 6 and 11; field 2 has none.
    let s = session(&format!("{GRIB2}/multi_field_bitmap_254.grib2"));
    let a = decode(&s, 0);
    let b = decode(&s, 2);
    for (k, a_masked) in [(1, true), (0, false)] {
        let (i, j) = (k % a.ni, k / a.ni);
        let (lat, lon) = point_of(&a, i, j);
        let probe = s
            .probe_combined(0, 2, CombineOp::Difference, lat, lon)
            .expect("aligned")
            .expect("hit");
        assert_eq!(probe.value.is_none(), a_masked, "cell {k}");
        assert_eq!(
            probe.provenance,
            ProbeProvenance::new(
                ProbeMethod::Nearest,
                Some([i, j]),
                vec![
                    ProbeSource::new(ValueOrigin::Decoded, a_masked),
                    ProbeSource::new(ValueOrigin::Decoded, false),
                ]
            ),
            "cell {k}"
        );
        // Swapped, the masked field is `b`.
        let swapped = s
            .probe_combined(2, 0, CombineOp::Difference, lat, lon)
            .expect("aligned")
            .expect("hit");
        assert_eq!(
            swapped.provenance.sources,
            vec![
                ProbeSource::new(ValueOrigin::Decoded, false),
                ProbeSource::new(ValueOrigin::Decoded, a_masked),
            ],
            "cell {k}"
        );

        let combined = s.combine(&a, &b, CombineOp::Difference).expect("aligned");
        assert_eq!(combined.origin, ValueOrigin::Combined);
        let probe = s.probe(&combined, lat, lon).expect("hit");
        assert_eq!(
            probe.provenance.sources,
            one(ValueOrigin::Combined, a_masked)
        );
    }

    // A spectral operand says it was synthesized, at its own truncation.
    let s = session(&format!("{GRIB2}/spectral_simple_t383.grib2"));
    let (lat, lon) = point_of(&decode(&s, 0), 240, 89);
    let probe = s
        .probe_combined(0, 0, CombineOp::Difference, lat, lon)
        .expect("aligned")
        .expect("hit");
    let synthesized = ValueOrigin::synthesized(359, 383);
    assert_eq!(
        probe.provenance.sources,
        vec![
            ProbeSource::new(synthesized.clone(), false),
            ProbeSource::new(synthesized, false),
        ]
    );
}

/// The probe reads the nearest cell's value on a map drawn with bilinear
/// resampling too, so its method says nearest: the readout never claims an
/// interpolation it did not make.
#[cfg(feature = "grib2")]
#[test]
fn a_bilinear_map_is_still_probed_at_the_nearest_cell() {
    let s = session(&format!("{GRIB2}/ccsds_regular_latlon.grib2"));
    let field = decode(&s, 0);
    let values: Vec<Option<f64>> = (0..field.mask.len())
        .map(|k| (field.mask[k] == 1).then(|| field.values.get(k)).flatten())
        .collect();
    for resampling in [Resampling::Nearest, Resampling::Bilinear] {
        let options = RenderOptions::new(Projection::Equirectangular, resampling);
        let mut hits = 0;
        for (px, py) in [(3, 5), (100, 40), (250, 200), (17, 300)] {
            let Some(probe) =
                probe_pixel(&field.source(), &values, &options, px, py).expect("probes")
            else {
                continue;
            };
            assert_eq!(probe.method, ProbeMethod::Nearest, "{resampling:?}");
            let (Some(i), Some(j)) = (probe.grid_i, probe.grid_j) else {
                continue;
            };
            assert_eq!(
                probe.value,
                value_at(&field, i as u32, j as u32),
                "{resampling:?} ({px}, {py}): the cell's own value"
            );
            hits += 1;
        }
        assert!(hits > 0, "{resampling:?}: some pixel lands on a cell");
    }
}

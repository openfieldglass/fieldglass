//! `Session::decode` on the families that carry no raster of their own (#580).
//!
//! Spectral coefficients and HEALPix pixels are not values on a grid, so the
//! reader puts them on one and `Session` hands back an ordinary `"latlon"`
//! field. The point of the tests here is **the routing seam, not the handler**:
//! #330 is the precedent — synthesis worked and every operation except render
//! still took the raw path — so every operation a `Field` reaches is exercised,
//! not only the one that motivated the change.
//!
//! The synthesized *values* have their own oracles in the format crates
//! (ECMWF's definitive spectral formula, eccodes' HEALPix pixel centers). What
//! is pinned here is that the umbrella routes to them, places them where it
//! says it does, and keeps the message list describing the file.

// A build without one of these leaves out the tests that read it, and so
// leaves some helpers and fixtures here unused (#2429).
#![cfg_attr(not(feature = "grib1"), allow(dead_code, unused_imports))]

use fieldglass::{DecodeOptions, Session, WarpOptions};
use fieldglass_core::GlobalGrid;

/// Every synthesis subject, with the grid its rule chooses.
///
/// Both GRIB editions' spectral path is here even though the conformance suite
/// carries only the GRIB2 one: the two are separate arms of `Session::decode`,
/// and 23 conformance cases apiece would cost several seconds of the workspace
/// test run for a second copy of the same answer.
const SUBJECTS: &[(&str, &str, (usize, usize))] = &[
    (
        "grib1 spectral (simple)",
        "../fieldglass-grib1/tests/fixtures/spectral_simple_t63.grib1",
        (720, 361),
    ),
    (
        "grib1 spectral (complex)",
        "../fieldglass-grib1/tests/fixtures/spectral_complex_t63.grib1",
        (720, 361),
    ),
    (
        "grib2 spectral (simple)",
        "../fieldglass-grib2/tests/fixtures/spectral_simple_t63.grib2",
        (720, 361),
    ),
    (
        "grib2 spectral (complex)",
        "../fieldglass-grib2/tests/fixtures/spectral_complex_t63.grib2",
        (720, 361),
    ),
    (
        // A different rule reaching a different grid: HEALPix samples at its
        // own pixel scale, so `Nside 4` is 26 × 14 rather than the spectral pin.
        "grib2 healpix (ring)",
        "../fieldglass-grib2/tests/fixtures/healpix_n4_ring.grib2",
        (26, 14),
    ),
    (
        "grib2 healpix (nested)",
        "../fieldglass-grib2/tests/fixtures/healpix_n2_nested.grib2",
        (14, 8),
    ),
    (
        // Turned 45 degrees west of the standard grid (#2061): the same grid,
        // so every operation must treat it no differently.
        "grib2 healpix (ring, Lo 0)",
        "../fieldglass-grib2/tests/fixtures/healpix_n4_ring_lo0.grib2",
        (26, 14),
    ),
];

fn session(path: &str) -> Session {
    Session::open(std::fs::read(path).unwrap_or_else(|e| panic!("{path}: {e}"))).expect("open")
}

/// The field lands on the grid the convention states, corner for corner.
///
/// The eastern corner is read back off [`GlobalGrid`] rather than respelled
/// here, so that this file states the convention once. That makes the equality
/// below a check of the *routing* — that `Session` declares the corner the grid
/// rule chose — and not of the rule: `lon_last()` moving would move both sides
/// together. Whether the rule itself is right is pinned in `fieldglass-core`
/// (`lon_last_is_bit_identical_to_the_final_longitude` and
/// `the_other_spelling_of_the_corner_really_does_disagree`). The independent
/// work here is the `< 360.0` assertion that follows, which catches a declared
/// corner at the seam — the shape that makes a warp read one column twice.
#[cfg(feature = "grib1")]
#[test]
fn a_synthesized_field_is_an_ordinary_latlon_field_on_the_declared_grid() {
    for &(name, path, (ni, nj)) in SUBJECTS {
        let session = session(path);
        let field = session
            .decode(0, &DecodeOptions::default())
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        let grid = GlobalGrid::new(ni, nj);

        assert_eq!((field.ni as usize, field.nj as usize), (ni, nj), "{name}");
        assert_eq!(field.values.to_f64().len(), grid.len(), "{name}");
        assert_eq!(field.mask.len(), grid.len(), "{name}");
        assert_eq!(field.georef.kind, "latlon", "{name}");
        assert!(
            field.georef.periodic_x,
            "{name}: a global grid closes on itself"
        );
        assert_eq!(
            field.georef.bounds_lonlat,
            Some([-90.0, 90.0, 0.0, grid.lon_last()]),
            "{name}: the declared corner must be the last longitude the field \
             was evaluated at"
        );
        assert!(
            field.georef.bounds_lonlat.expect("just asserted")[3] < 360.0,
            "{name}: no duplicated wrap column"
        );
        // Whatever the source scanned like, a synthesized grid runs west-to-east
        // from 0° and north-down from the pole: nothing of the source layout
        // survives an inverse transform or a resample.
        //
        // **This assertion does not currently discriminate**, and the guard
        // below says so rather than leaving it to be discovered: every
        // synthesis fixture in the committed corpus already declares a
        // north-down scan (the GRIB1 and GRIB2 spectral messages state no
        // scanning mode at all, and both HEALPix ones state `0`), so replacing
        // the rule with the message's own scan passes this file, the
        // conformance suite and the display golden alike — measured, not
        // assumed. It is asserted anyway because it is the contract; the guard
        // is what turns red the day a fixture can tell the two apart.
        assert!(!field.georef.scan.j_positive, "{name}");
        assert!(!field.georef.scan.i_negative, "{name}");
        assert!(!field.georef.scan.j_consecutive, "{name}");
        assert!(field.stats.valid_count > 0, "{name}: the field has values");
    }
}

/// The guard on the assertion above: no committed synthesis fixture declares a
/// scan that differs from the synthesized one.
///
/// While this passes, "a synthesized field is north-down" is a statement of
/// intent rather than a discriminating check. When it fails, a fixture has
/// arrived that *can* tell the two apart — make the assertion above compare the
/// declared scan with the synthesized one on that fixture, and delete this.
#[cfg(feature = "grib1")]
#[test]
fn no_committed_synthesis_fixture_can_tell_the_scan_rule_apart_yet() {
    for &(name, path, _) in SUBJECTS {
        let declared = session(path)
            .message(0)
            .expect("message")
            .grid
            .expect("a declared grid")
            .scan;
        assert!(
            !declared.j_positive && !declared.i_negative && !declared.j_consecutive,
            "{name} declares {declared:?}, which differs from the synthesized \
             north-down scan — this fixture can now discriminate the rule, so \
             assert on it above rather than keeping this guard"
        );
    }
}

/// Every operation, not only the one that motivated the change (#330).
#[cfg(feature = "grib1")]
#[test]
fn every_operation_runs_on_a_synthesized_field_with_no_special_case() {
    for &(name, path, _) in SUBJECTS {
        let session = session(path);
        let field = session
            .decode(0, &DecodeOptions::default())
            .unwrap_or_else(|e| panic!("{name}: {e}"));

        let warped = session
            .warp(&field, &WarpOptions::default())
            .unwrap_or_else(|e| panic!("{name}: warp: {e}"));
        assert_eq!(
            (warped.width, warped.height),
            (field.ni, field.nj),
            "{name}: warp"
        );
        assert!(
            warped.mask.contains(&1),
            "{name}: the warp landed no cells, so it proves nothing"
        );

        let raster = session
            .render(
                &field,
                &Default::default(),
                fieldglass::Orientation::NorthUp,
            )
            .unwrap_or_else(|e| panic!("{name}: render: {e}"));
        assert_eq!(
            raster.rgba.len(),
            field.ni as usize * field.nj as usize * 4,
            "{name}: render"
        );

        let probe = session
            .probe(&field, 45.0, 10.0)
            .unwrap_or_else(|| panic!("{name}: probe landed nowhere"));
        assert!(probe.value.is_some(), "{name}: probe read no value");

        let isolines = session
            .contours(&field, &[], &fieldglass::ContourOptions::default())
            .unwrap_or_else(|e| panic!("{name}: contours: {e}"));
        assert!(
            isolines.iter().any(|l| !l.segments.is_empty()),
            "{name}: the automatic levels drew nothing"
        );

        // Combine with itself: `a_minus_b` is zero everywhere present, which is
        // a value the difference map can be read against.
        let difference = session
            .combine(&field, &field, fieldglass_core::CombineOp::Difference)
            .unwrap_or_else(|e| panic!("{name}: combine: {e}"));
        assert_eq!(difference.stats.max, Some(0.0), "{name}: combine");
        assert_eq!(
            difference.stats.valid_count, field.stats.valid_count,
            "{name}: combine dropped cells"
        );
    }
}

/// The message list keeps describing the **file**, not the grid we chose for it.
///
/// A message view that reported only the synthesized raster would be describing
/// Fieldglass rather than the data (`docs/architecture/planned/03-composition.md`).
#[cfg(feature = "grib1")]
#[test]
fn the_message_list_still_reports_the_native_shape() {
    for (path, size_label, declared) in [
        (
            "../fieldglass-grib1/tests/fixtures/spectral_simple_t63.grib1",
            "T63",
            "spherical_harmonic",
        ),
        (
            "../fieldglass-grib2/tests/fixtures/spectral_simple_t63.grib2",
            "T63",
            "spherical_harmonic",
        ),
        (
            "../fieldglass-grib2/tests/fixtures/healpix_n4_ring.grib2",
            "Nside 4",
            "healpix",
        ),
    ] {
        let info = session(path).message(0).expect("message");
        assert_eq!(info.size_label.as_deref(), Some(size_label), "{path}");
        let grid = info.grid.as_ref().unwrap_or_else(|| panic!("{path}"));
        assert_eq!(grid.kind, "unsupported", "{path}: the declared grid");
        assert_eq!(grid.label, declared, "{path}: the declared grid");
    }
}

/// Bi-Fourier is rasterless too and still declines: there is no inverse
/// bi-Fourier transform, so it must not be swept into the synthesis path and
/// drawn from a grid nothing filled.
#[test]
fn a_bifourier_message_is_still_declined() {
    let err = session("../fieldglass-grib2/tests/fixtures/bifourier_ellipse_ieee32.grib2")
        .decode(0, &DecodeOptions::default())
        .expect_err("bi-Fourier has no grid to decode onto");
    assert_eq!(err.code(), "unsupported");
    assert!(
        err.message().contains("bi-Fourier"),
        "the refusal should name the family: {err}"
    );
}

/// A HEALPix grid whose `Lo` is not 45° is probed where it lands, not where the
/// standard grid would put it (#2061).
///
/// Every node of the resample grid is probed through `Session`, the path a
/// host's hover takes, and compared with the pixel healpy puts there. The
/// fixture holds a ramp, so the value read is the pixel's number. The format
/// crate checks the decoded field the same way
/// (`fieldglass-grib2/tests/healpix_rotation.rs`); this checks that the probe
/// reads that field rather than placing the pixels a second way.
#[test]
fn a_turned_healpix_grid_is_probed_where_it_lands() {
    let dir = "../fieldglass-grib2/tests/fixtures/";
    let name = "healpix_n4_ring_lo0.grib2";
    let oracle: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(format!("{dir}{name}.healpy.json")).expect("oracle"),
    )
    .expect("oracle parses");
    let session = session(&format!("{dir}{name}"));
    let ni = oracle["ni"].as_u64().expect("ni") as usize;
    let nj = oracle["nj"].as_u64().expect("nj") as usize;
    let grid = GlobalGrid::new(ni, nj);
    let (lats, lons) = grid.axes();
    let pixels = oracle["pixels"].as_array().expect("pixels");
    assert_eq!(pixels.len(), ni * nj);

    let mut wrong = Vec::new();
    for (j, &lat) in lats.iter().enumerate() {
        for (i, &lon) in lons.iter().enumerate() {
            let want = pixels[j * ni + i].as_f64().expect("pixel number");
            let got = session
                .probe_message(0, lat, lon)
                .expect("probes")
                .and_then(|p| p.value);
            if got != Some(want) {
                wrong.push((lat, lon, got, want));
            }
        }
    }
    assert!(
        wrong.is_empty(),
        "{} of {} probes read the wrong pixel, e.g. (lat, lon, got, healpy) {:?}",
        wrong.len(),
        ni * nj,
        &wrong[..wrong.len().min(5)]
    );
}

/// Pixel 0 lands at `Lo`, checked without the turn's formula (#2061).
///
/// WMO's note to `Lo` says the first point of the first rhomboid sits at that
/// longitude. Pixel 0's latitude comes from eccodes' own placement of the
/// standard grid (`fieldglass-core`'s coordinate goldens), where its longitude
/// is 45. So on a turned grid, a probe at that latitude and at `Lo` must read
/// pixel 0, whose ramp value is 0, and a probe at 45 must not.
#[test]
fn pixel_zero_lands_at_the_stated_longitude() {
    let g2 = "../fieldglass-grib2/tests/fixtures/";
    let coords = "../fieldglass-core/tests/fixtures/healpix/";
    for (fixture, golden, lo) in [
        (
            "healpix_n4_ring_lo0.grib2",
            "healpix_n4_ring.grib2.coords.json",
            0.0,
        ),
        (
            "healpix_n2_nested_lo100p5.grib2",
            "healpix_n2_nested.grib2.coords.json",
            100.5,
        ),
    ] {
        let golden: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(format!("{coords}{golden}")).expect("golden"),
        )
        .expect("golden parses");
        let first = &golden["coords"][0];
        let lat0 = first[0].as_f64().expect("lat");
        assert_eq!(first[1].as_f64(), Some(45.0), "{golden}: the standard grid");

        let session = session(&format!("{g2}{fixture}"));
        let read = |lon: f64| {
            session
                .probe_message(0, lat0, lon)
                .expect("probes")
                .and_then(|p| p.value)
        };
        assert_eq!(read(lo), Some(0.0), "{fixture}: pixel 0 at ({lat0}, {lo})");
        assert_ne!(read(45.0), Some(0.0), "{fixture}: pixel 0 has moved off 45");
    }
}

/// The standard Nside 4 ring fixture with `patch` written into its section 3
/// at octet `at`, counted from one at the section's start.
/// Where §3 starts in `healpix_n4_ring.grib2`.
fn healpix_s3() -> u64 {
    let bytes =
        std::fs::read("../fieldglass-grib2/tests/fixtures/healpix_n4_ring.grib2").expect("fixture");
    16 + u64::from(u32::from_be_bytes(
        bytes[16..20].try_into().expect("4 octets"),
    ))
}

fn healpix_edited(at: usize, patch: &[u8]) -> Session {
    let mut bytes =
        std::fs::read("../fieldglass-grib2/tests/fixtures/healpix_n4_ring.grib2").expect("fixture");
    // §3 follows §0 (16 octets) and §1.
    let s1 = u32::from_be_bytes(bytes[16..20].try_into().expect("4 octets")) as usize;
    let s3 = 16 + s1;
    assert_eq!(bytes[s3 + 4], 3, "section 3 starts here");
    bytes[s3 + at - 1..s3 + at - 1 + patch.len()].copy_from_slice(patch);
    Session::open(bytes).expect("opens")
}

/// A HEALPix message whose `Lo` is coded missing is refused rather than placed
/// at a guessed longitude, and its message says it is not placed, and why
/// (#2061, #2103).
#[test]
fn a_healpix_grid_with_no_lo_is_not_placed() {
    let session = healpix_edited(36, &u32::MAX.to_be_bytes());

    let err = session
        .decode(0, &DecodeOptions::default())
        .expect_err("no longitude to place it at");
    assert!(err.message().contains("missing"), "{err}");
    let info = session.message(0).expect("still listed");
    assert_eq!(info.placement, fieldglass::Placement::Refused);
    assert!(!info.reprojectable);
    let why = info.placement_refusal.as_deref().expect("says why");
    assert!(why.contains("codes Lo"), "{why}");
    assert_eq!(info.grid_turned, None);
}

/// Each statement #2061 refuses reports the placement value that names its
/// kind, not `no_raster`, which said the grid declares no points (#2103).
///
/// Damage (a value its code table reserves or codes missing) is `refused`
/// (#2119); a defined value this build does not place is `unsupported`. Both
/// say why in `placement_refusal`, in the words `decode`
/// refuses with, and nothing claims to draw them: no synthesis grid, no
/// source view, no reprojection. `place_message` answers as `message` does,
/// and so does the listing.
#[test]
fn a_refused_healpix_grid_reports_its_placement() {
    use fieldglass::Placement::{Refused, Unsupported};
    // (what, octet of §3, bytes, placement, what the reason must name)
    let cases: [(&str, usize, &[u8], fieldglass::Placement, &str); 8] = [
        // An ordering (code table 3.12) other than RING or NESTED is refused
        // here too, not when the file is opened (#2279): local use is valid
        // and not read, reserved and missing are damage.
        (
            "ordering 200",
            41,
            &[200],
            Unsupported,
            "ordering 200, which code table 3.12 reserves for local use",
        ),
        (
            "ordering 7",
            41,
            &[7],
            Refused,
            "ordering 7, which is neither ring (0) nor nested (1)",
        ),
        ("ordering 255", 41, &[255], Refused, "ordering 255"),
        ("Lo missing", 36, &[0xFF; 4], Refused, "codes Lo"),
        ("position 0", 40, &[0], Unsupported, "position 0"),
        ("position 255", 40, &[255], Refused, "position 255"),
        ("scan -i", 42, &[0x80], Unsupported, "0b10000000"),
        ("scan reserved", 42, &[0x01], Refused, "0b00000001"),
    ];
    for (what, at, patch, want, names) in cases {
        let session = healpix_edited(at, patch);
        let info = session.message(0).expect("listed");
        assert_eq!(info.placement, want, "{what}");
        assert!(!info.reprojectable, "{what}");
        assert_eq!(info.supports.source_view, Some(false), "{what}");
        assert!(!info.supports.long_csv, "{what}");
        let why = info.placement_refusal.as_deref().expect(what);
        assert!(why.contains(names), "{what}: {why}");
        assert_eq!(info.grid_turned, None, "{what}");
        // The declared grid is still the HEALPix one, with no raster.
        let grid = info.grid.as_ref().expect("declared");
        assert_eq!(grid.label, "healpix", "{what}");
        assert_eq!(grid.placement, fieldglass::Placement::NoRaster, "{what}");

        let placed = session.place_message(0).expect("places");
        assert_eq!(placed.placement, want, "{what}: place_message agrees");
        assert!(!placed.reprojectable, "{what}");
        assert_eq!(placed.supports, info.supports, "{what}");

        let listing = session.message_listing(0).expect("listed");
        assert_eq!(listing.placement, want, "{what}");
        assert_eq!(listing.placement_refusal.as_deref(), Some(why), "{what}");

        let err = session
            .decode(0, &DecodeOptions::default())
            .expect_err(what);
        assert!(err.message().contains(why), "{what}: {err} / {why}");
        // Every placement refusal says where the statement is: §3, as an
        // error from the open does (#2279).
        let at = err.location().expect("located");
        assert_eq!(
            (at.message_index, at.section, at.byte_offset),
            (Some(0), Some(3), Some(healpix_s3())),
            "{what}"
        );
    }
    // The octets as the fixture states them place as before, and say nothing.
    for (at, patch) in [(40, &[4u8][..]), (41, &[1][..]), (42, &[0][..])] {
        let info = healpix_edited(at, patch).message(0).expect("listed");
        assert_eq!(info.placement, fieldglass::Placement::Placed);
        assert_eq!(info.placement_refusal, None);
    }
}

/// A HEALPix ordering this build does not read refuses only its own message
/// (#2279). It used to be refused while the file was read, so `Session::open`
/// refused the whole file as `unsupported` and the messages around it were
/// lost. Now the file opens, the other messages decode, and the HEALPix one
/// is listed `unsupported` and refused when it is decoded, for the reason the
/// open gave.
#[test]
fn a_healpix_ordering_this_build_does_not_read_leaves_the_file_open() {
    let read = |p: &str| std::fs::read(format!("../fieldglass-grib2/tests/fixtures/{p}")).unwrap();
    let ring = read("healpix_n4_ring.grib2");
    let mut local = ring.clone();
    let s1 = u32::from_be_bytes(local[16..20].try_into().expect("4 octets")) as usize;
    let s3 = 16 + s1;
    assert_eq!(local[s3 + 4], 3, "section 3 starts here");
    assert_eq!(local[s3 + 40], 0, "octet 41 is the ordering, RING");
    local[s3 + 40] = 200;
    let mut file = read("regular_latlon_surface.grib2");
    file.extend_from_slice(&local);
    file.extend_from_slice(&ring);
    let session = Session::open(file).expect("the file opens");
    assert_eq!(session.count(), 3);
    for i in [0, 2] {
        assert_eq!(
            session.message(i).expect("listed").placement,
            fieldglass::Placement::Placed,
            "#{i}"
        );
        session
            .decode(i, &DecodeOptions::default())
            .unwrap_or_else(|e| panic!("#{i} decodes: {e}"));
    }
    let info = session.message(1).expect("listed");
    assert_eq!(info.placement, fieldglass::Placement::Unsupported);
    let why = info.placement_refusal.as_deref().expect("says why");
    assert_eq!(
        why,
        "GDS template 3.150 states ordering 200, which code table 3.12 reserves for \
         local use; only ring (0) and nested (1) are read"
    );
    let err = session
        .decode(1, &DecodeOptions::default())
        .expect_err("not drawn");
    assert_eq!(err.code(), "unsupported", "{err}");
    assert!(err.message().contains(why), "{err}");
    let at = err
        .location()
        .expect("located at §3, as the open's error was");
    let latlon = read("regular_latlon_surface.grib2").len() as u64;
    assert_eq!(
        (at.message_index, at.section, at.byte_offset),
        (Some(1), Some(3), Some(latlon + s3 as u64))
    );
}

/// NESTED on an `Nside` that is not a power of two describes no pixel order,
/// and the pixel count is still defined, so it too refuses only its own
/// message, as damage, where it is placed (#2279).
#[test]
fn a_nested_grid_on_an_nside_not_a_power_of_two_leaves_the_file_open() {
    let read = |p: &str| std::fs::read(format!("../fieldglass-grib2/tests/fixtures/{p}")).unwrap();
    let ring = read("healpix_n4_ring.grib2");
    let mut nested = read("healpix_n2_nested.grib2");
    let s1 = u32::from_be_bytes(nested[16..20].try_into().expect("4 octets")) as usize;
    let s3 = 16 + s1;
    assert_eq!(nested[s3 + 4], 3, "section 3 starts here");
    assert_eq!(nested[s3 + 40], 1, "octet 41 is the ordering, NESTED");
    // Nside, octets 32-35.
    assert_eq!(nested[s3 + 31..s3 + 35], 2u32.to_be_bytes());
    nested[s3 + 31..s3 + 35].copy_from_slice(&3u32.to_be_bytes());
    let mut file = ring.clone();
    file.extend_from_slice(&nested);
    let session = Session::open(file).expect("the file opens");
    assert_eq!(session.count(), 2);
    session
        .decode(0, &DecodeOptions::default())
        .expect("the ring message decodes");
    let info = session.message(1).expect("listed");
    assert_eq!(info.placement, fieldglass::Placement::Refused);
    let why = info.placement_refusal.as_deref().expect("says why");
    assert_eq!(
        why,
        "GDS template 3.150 states nested ordering with Nside 3, which is not a power of two"
    );
    let err = session
        .decode(1, &DecodeOptions::default())
        .expect_err("not drawn");
    assert_eq!(err.code(), "decode", "{err}");
    assert!(err.message().contains(why), "{err}");
    assert_eq!(err.rule(), Some("grib2.section.other"), "{err}");
    let at = err.location().expect("located");
    assert_eq!(
        (at.message_index, at.section, at.byte_offset),
        (Some(1), Some(3), Some((ring.len() + s3) as u64))
    );
}

/// The committed refused fixture, through `Session` (#2119): a `Lo` coded
/// missing and a grid point position code table 3.8 reserves are `refused`,
/// and position 0, which the table defines and this build does not place, is
/// still `unsupported`. Each has `placement_refusal` set, in the words of the
/// `decode` refusal, and the listing and `place_message` agree. Neither
/// kind is `unplaceable`, which renders in its own grid coordinates.
#[test]
fn the_refused_healpix_fixture_reports_refused_and_unsupported() {
    use fieldglass::Placement::{Refused, Unsupported};
    let session = session("../fieldglass-grib2/tests/fixtures/healpix_n4_ring_refused.grib2");
    assert_eq!(session.count(), 3);
    for (i, want, names, code) in [
        (
            0,
            Refused,
            "codes Lo, the longitude of the first rhomboid, as missing",
            "decode",
        ),
        (
            1,
            Refused,
            "grid point position 6, which code table 3.8 reserves",
            "decode",
        ),
        (
            2,
            Unsupported,
            "grid point position 0 (code table 3.8)",
            "unsupported",
        ),
    ] {
        let info = session.message(i).expect("listed");
        assert_eq!(info.placement, want, "#{i}");
        let why = info.placement_refusal.as_deref().expect("says why");
        assert!(why.contains(names), "#{i}: {why}");
        assert!(!info.reprojectable, "#{i}");
        assert_eq!(info.supports.source_view, Some(false), "#{i}");
        let declared = info.grid.as_ref().expect("declared");
        assert_eq!(
            declared.supports.source_view,
            Some(false),
            "#{i}: the declared grid too"
        );
        assert_eq!(declared.supports, info.supports, "#{i}");
        assert_eq!(info.grid_turned, None, "#{i}");

        let listing = session.message_listing(i).expect("listed");
        assert_eq!(listing.placement, want, "#{i}");
        assert_eq!(listing.placement_refusal.as_deref(), Some(why), "#{i}");

        let placed = session.place_message(i).expect("places");
        assert_eq!(placed.placement, want, "#{i}: place_message agrees");
        assert_eq!(placed.supports.source_view, Some(false), "#{i}");

        let err = session
            .decode(i, &DecodeOptions::default())
            .expect_err("nothing draws it");
        assert!(err.message().contains(why), "#{i}: {err} / {why}");
        assert_eq!(err.code(), code, "#{i}");

        // The wire carries the new value and the renamed key.
        let json = serde_json::to_value(&info).expect("serializes");
        assert_eq!(json["placement"], want.as_str(), "#{i}");
        assert_eq!(json["placementRefusal"], why, "#{i}");
        assert!(json.get("notPlaced").is_none(), "#{i}: the old key is gone");
    }
}

/// A HEALPix grid drawn turned from 45° says so through `Session`, and the
/// 0° case adds the eccodes-sample sentence (#2103). The standard grid, and
/// every message that is not HEALPix, says nothing.
#[test]
fn a_turned_healpix_grid_says_so() {
    let dir = "../fieldglass-grib2/tests/fixtures/";
    let lo0 = session(&format!("{dir}healpix_n4_ring_lo0.grib2"));
    let note = lo0.message(0).expect("listed").grid_turned.expect("Lo 0");
    assert!(note.contains("turned 45° west"), "{note}");
    assert!(note.contains("eccodes GRIB2 sample"), "{note}");
    assert_eq!(
        lo0.message_listing(0)
            .expect("listed")
            .grid_turned
            .as_deref(),
        Some(note.as_str())
    );

    let lo100 = session(&format!("{dir}healpix_n2_nested_lo100p5.grib2"));
    let info = lo100.message(0).expect("listed");
    let note = info.grid_turned.expect("Lo 100.5");
    assert!(note.contains("turned 55.5° east"), "{note}");
    assert!(!note.contains("eccodes"), "{note}");
    // Turned is still placed, and says nothing of a refusal.
    assert_eq!(info.placement, fieldglass::Placement::Placed);
    assert_eq!(info.placement_refusal, None);

    for path in [
        "healpix_n4_ring.grib2",
        "healpix_n2_nested.grib2",
        "spectral_simple_t63.grib2",
        "regular_latlon_surface.grib2",
    ] {
        let info = session(&format!("{dir}{path}")).message(0).expect("listed");
        assert_eq!(info.grid_turned, None, "{path}");
        assert_eq!(info.placement_refusal, None, "{path}");
    }
}

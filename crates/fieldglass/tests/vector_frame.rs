//! The frame a NetCDF or Zarr wind pair is drawn in when no CF
//! `standard_name` states it plainly (#2199): WRF output, whose winds run
//! along the model grid and carry no `standard_name`, and GRIB converted by
//! cfgrib, which copies the GRIB flag to `GRIB_uvRelativeToGrid` and names a
//! grid-relative u `eastward_wind` all the same.
//!
//! Both fixtures are on a Lambert domain whose western edge lies about 27° of
//! longitude from the cone's central meridian, so the two frames draw arrows
//! about 20° apart there (`tools/build_netcdf_vector_frame_fixtures.py`).

// A build without one of these leaves out the tests that read it, and so
// leaves some helpers and fixtures here unused (#2429).
#![cfg_attr(
    not(all(feature = "grib2", feature = "netcdf")),
    allow(dead_code, unused_imports)
)]

use fieldglass::render::{ARROW_VERTICES, VectorArrows, VectorOptions, vector_polylines};
use fieldglass::{
    ComponentFrame, DecodeOptions, Error, FrameBasis, RenderOptions, Selection, Session,
    VectorFrame,
};

/// Embedded rather than read, so the tests run under wasm32 too.
const WRF_WINDS: &[u8] =
    include_bytes!("../../fieldglass-netcdf/tests/fixtures/wrf_lambert_winds.nc");
const CFGRIB_WINDS: &[u8] =
    include_bytes!("../../fieldglass-netcdf/tests/fixtures/cfgrib_lambert_winds.nc");
const WRF_LATLON: &[u8] = include_bytes!("../../fieldglass-netcdf/tests/fixtures/wrf_latlon.nc");
const HRRR: &[u8] =
    include_bytes!("../../fieldglass-grib2/tests/fixtures/hrrr_complex_spd_lambert.grib2");

fn variable(session: &Session, name: &str) -> u32 {
    session
        .variables()
        .iter()
        .position(|v| v.name == name)
        .map(|i| i as u32)
        .unwrap_or_else(|| panic!("{name} is listed"))
}

/// The axes `name`'s image runs along: its last two.
fn image_axes(session: &Session, name: &str) -> (u32, u32) {
    let rank = session.variables()[variable(session, name) as usize]
        .dims
        .len() as u32;
    (rank - 2, rank - 1)
}

fn frame(session: &Session, u: &str, v: &str, requested: Option<ComponentFrame>) -> VectorFrame {
    session
        .vector_frame(variable(session, u), variable(session, v), requested)
        .expect("a frame")
}

/// The note `frame` puts beside arrows drawn over `name`'s grid.
fn note<'a>(session: &Session, frame: &'a VectorFrame, name: &str) -> Option<&'a str> {
    let (y, x) = image_axes(session, name);
    let placed = session
        .place_slice(variable(session, name), y, x)
        .expect("places");
    frame.note_on(placed.geometry())
}

/// The arrows of `u` and `v` at their first slice, drawn in `frame` on the
/// source view.
fn arrows(session: &Session, (u, v): (&str, &str), frame: ComponentFrame) -> VectorArrows {
    let read = |name: &str| {
        let index = variable(session, name);
        let (y, x) = image_axes(session, name);
        let dims = &session.variables()[index as usize].dims;
        let first =
            Selection::from_indices(dims, &[y, x], &vec![0; dims.len()]).expect("one index each");
        session
            .decode_slice(index, y, x, &first, &DecodeOptions::default())
            .expect("decodes")
    };
    let (fu, fv) = (read(u), read(v));
    let values = |f: &fieldglass::Field| -> Vec<Option<f64>> {
        (0..f.values.len()).map(|k| f.values.get(k)).collect()
    };
    let mut options = RenderOptions::new(
        "source".parse().expect("a projection"),
        fieldglass::Resampling::Nearest,
    );
    options.width = Some(400);
    options.height = Some(300);
    let vectors = VectorOptions::new()
        .with_component_frame(frame)
        .with_spacing(1);
    vector_polylines(
        &fu.source(),
        &values(&fu),
        &fv.source(),
        &values(&fv),
        &options,
        &vectors,
    )
    .expect("arrows")
}

/// The direction of every whole arrow's shaft on screen, in degrees.
fn directions(arrows: &VectorArrows) -> Vec<f64> {
    let p = &arrows.runs;
    let mut out = Vec::new();
    let mut at = 0usize;
    for &len in &p.seg_lengths {
        if len == ARROW_VERTICES {
            let (x0, y0, x1, y1) = (
                p.xy[at * 2],
                p.xy[at * 2 + 1],
                p.xy[at * 2 + 2],
                p.xy[at * 2 + 3],
            );
            out.push((y1 - y0).atan2(x1 - x0).to_degrees());
        }
        at += len as usize;
    }
    assert!(!out.is_empty(), "arrows are drawn");
    out
}

/// The largest turn between two sets of arrows from the same cells.
fn largest_turn(a: &[f64], b: &[f64]) -> f64 {
    assert_eq!(a.len(), b.len());
    a.iter()
        .zip(b)
        .map(|(x, y)| {
            let d = (x - y).rem_euclid(360.0);
            d.min(360.0 - d)
        })
        .fold(0.0, f64::max)
}

/// WRF writes `U10` and `V10` along the model grid with no `standard_name`.
/// They are read so, by WRF's convention, and the note says the file did not
/// state it. Before #2199 they were drawn as east and north with no note.
#[cfg(feature = "netcdf")]
#[test]
fn a_wrf_wind_is_read_along_the_model_grid_and_says_so() {
    let session = Session::open(WRF_WINDS.to_vec()).expect("opens");
    let f = frame(&session, "U10", "V10", None);
    assert_eq!(f.frame(), ComponentFrame::GridRelative);
    assert_eq!(f.basis(), FrameBasis::Convention);
    assert!(!f.is_requested());
    let said = note(&session, &f, "U10").expect("a note on a Lambert grid");
    assert!(
        said.contains("does not say") && said.contains("WRF") && said.contains("along the grid"),
        "{said}"
    );

    // The arrows are the grid-relative ones, and those are not east and
    // north here.
    let drawn = directions(&arrows(&session, ("U10", "V10"), f.frame()));
    let grid = directions(&arrows(
        &session,
        ("U10", "V10"),
        ComponentFrame::GridRelative,
    ));
    let earth = directions(&arrows(
        &session,
        ("U10", "V10"),
        ComponentFrame::EarthRelative,
    ));
    assert_eq!(drawn, grid);
    let turn = largest_turn(&grid, &earth);
    assert!(turn > 10.0, "the two frames differ by {turn:.1}° at most");

    // Asked for, the frame is the caller's, the basis stays the file's, and
    // there is nothing to say.
    let asked = frame(&session, "U10", "V10", Some(ComponentFrame::EarthRelative));
    assert_eq!(asked.frame(), ComponentFrame::EarthRelative);
    assert_eq!(asked.basis(), FrameBasis::Convention);
    assert!(asked.is_requested());
    assert_eq!(note(&session, &asked, "U10"), None);
}

/// On an unrotated WRF lat-lon domain the grid's axes run east and north, so
/// the two frames draw the same arrows and there is nothing to say.
#[cfg(feature = "netcdf")]
#[test]
fn a_frame_that_cannot_change_the_arrows_draws_no_note() {
    let session = Session::open(WRF_LATLON.to_vec()).expect("opens");
    let f = frame(&session, "T2", "T2", None);
    assert_eq!(f.basis(), FrameBasis::Convention);
    assert_eq!(note(&session, &f, "T2"), None);
}

/// cfgrib names a converted HRRR u `eastward_wind` from its parameter and
/// copies the GRIB flag, `GRIB_uvRelativeToGrid = 1`, beside it. The flag is
/// followed, and the note names both.
#[cfg(feature = "netcdf")]
#[test]
fn a_grib_flag_copied_by_cfgrib_is_followed_over_its_standard_name() {
    let session = Session::open(CFGRIB_WINDS.to_vec()).expect("opens");
    let f = frame(&session, "u10", "v10", None);
    assert_eq!(f.frame(), ComponentFrame::GridRelative);
    assert_eq!(f.basis(), FrameBasis::Repaired);
    let said = note(&session, &f, "u10").expect("a note");
    for part in [
        "u10: its standard_name says east and north, and its GRIB_uvRelativeToGrid says \
         along the grid's axes; the GRIB flag is followed.",
        "v10: its standard_name says east and north",
        "u and v are read along the grid's axes and turned to true north.",
    ] {
        assert!(said.contains(part), "{part:?} in {said:?}");
    }
    let drawn = directions(&arrows(&session, ("u10", "v10"), f.frame()));
    let grid = directions(&arrows(
        &session,
        ("u10", "v10"),
        ComponentFrame::GridRelative,
    ));
    let earth = directions(&arrows(
        &session,
        ("u10", "v10"),
        ComponentFrame::EarthRelative,
    ));
    assert_eq!(drawn, grid);
    assert!(largest_turn(&grid, &earth) > 10.0);

    // Asked for, the caller's frame is drawn and the repair is still said.
    let asked = frame(&session, "u10", "v10", Some(ComponentFrame::EarthRelative));
    assert_eq!(asked.frame(), ComponentFrame::EarthRelative);
    assert_eq!(asked.basis(), FrameBasis::Repaired);
    let said = note(&session, &asked, "u10").expect("the repair is said");
    assert!(
        said.ends_with("The arrows are drawn as east and north, as asked."),
        "{said}"
    );
}

/// A flag that agrees with the `standard_name` is a plain statement, and a
/// flag that is no flag value is not read and is said.
#[cfg(feature = "netcdf")]
#[test]
fn an_agreeing_flag_states_the_frame_and_a_bad_one_is_named() {
    let session = Session::open(CFGRIB_WINDS.to_vec()).expect("opens");
    let earth = frame(&session, "u10_earth", "v10_earth", None);
    assert_eq!(earth.frame(), ComponentFrame::EarthRelative);
    assert_eq!(earth.basis(), FrameBasis::Stated);
    assert_eq!(note(&session, &earth, "u10_earth"), None);

    let bad = frame(&session, "u10_bad", "v10_bad", None);
    assert_eq!(
        bad.frame(),
        ComponentFrame::EarthRelative,
        "the standard_name's"
    );
    assert_eq!(bad.basis(), FrameBasis::Repaired);
    let said = note(&session, &bad, "u10_bad").expect("a note");
    assert!(
        said.contains("u10_bad: its GRIB_uvRelativeToGrid is not 0 or 1, and is not read."),
        "{said}"
    );
}

/// A pair that states nothing at all is drawn as east and north, and says the
/// file did not state it; a field that states nothing takes its partner's
/// frame; and two that state different frames are refused.
#[cfg(feature = "netcdf")]
#[test]
fn an_unstated_pair_says_so_and_a_split_pair_is_refused() {
    let session = Session::open(CFGRIB_WINDS.to_vec()).expect("opens");
    let plain = frame(&session, "u_plain", "v_plain", None);
    assert_eq!(plain.frame(), ComponentFrame::EarthRelative);
    assert_eq!(plain.basis(), FrameBasis::Unstated);
    let said = note(&session, &plain, "u_plain").expect("a note");
    assert!(
        said.contains("does not say") && said.ends_with("drawn as east and north."),
        "{said}"
    );
    let asked = frame(
        &session,
        "u_plain",
        "v_plain",
        Some(ComponentFrame::GridRelative),
    );
    assert_eq!(asked.frame(), ComponentFrame::GridRelative);
    assert_eq!(note(&session, &asked, "u_plain"), None);

    let half = frame(&session, "u_plain", "v10_earth", None);
    assert_eq!(half.frame(), ComponentFrame::EarthRelative);
    assert_eq!(half.basis(), FrameBasis::Stated);

    let Err(Error::Unsupported { detail, .. }) = session.vector_frame(
        variable(&session, "u10"),
        variable(&session, "v10_earth"),
        None,
    ) else {
        panic!("a grid-relative u with an earth-relative v was accepted");
    };
    assert!(
        detail.contains("(u: grid-relative, v: earth-relative)"),
        "{detail}"
    );

    // A refusal says which attribute was not read, so the frame it names for
    // that component can be told from a stated one.
    let Err(Error::Unsupported { detail, .. }) = session.vector_frame(
        variable(&session, "u10_bad"),
        variable(&session, "v10"),
        None,
    ) else {
        panic!("an earth-relative u with a grid-relative v was accepted");
    };
    assert!(
        detail.contains("(u: earth-relative, v: grid-relative)")
            && detail
                .contains("u10_bad: its GRIB_uvRelativeToGrid is not 0 or 1, and is not read."),
        "{detail}"
    );

    let past = session.variables().len() as u32;
    assert!(matches!(
        session.vector_frame(0, past, None),
        Err(Error::NoSuchMessage { .. })
    ));
}

/// A GRIB message states its frame by its flag: HRRR's is along the grid.
#[cfg(feature = "grib2")]
#[test]
fn a_grib_message_states_its_frame() {
    let session = Session::open(HRRR.to_vec()).expect("opens");
    let f = session.vector_frame(0, 0, None).expect("a frame");
    assert_eq!(f.frame(), ComponentFrame::GridRelative);
    assert_eq!(f.basis(), FrameBasis::Stated);
    let field = session
        .decode(0, &DecodeOptions::default())
        .expect("decodes");
    let geometry = field.source().geometry.expect("placed").clone();
    assert_eq!(f.note_on(&geometry), None);
}

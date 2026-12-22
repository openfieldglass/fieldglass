//! Unstructured-grid coordinates by center and by point set (#2256, #2258).
//!
//! MeteoSwiss's ICON-CH2 horizontal constants (center 215) carry their own
//! CLAT and CLON, and are placed by them through `Session` (#2256). Four of
//! the file's 17 messages are committed unchanged
//! (`tests/fixtures/icon_ch2_constants.grib2`, built by
//! `tools/build_icon_ch2_fixture.py`; provenance in `tests/fixtures/NOTICE.md`):
//! the terrain height, a field stored as one constant, CLON and CLAT, in the
//! file's order. The oracle for the probed cells and their heights is
//! eccodes, which decodes the three messages' values: the nearest center to
//! each place by great-circle distance, and the height eccodes decodes there.
//!
//! DWD's edge midpoints (ELAT and ELON, reference 3) share their grid number
//! and UUID with the cell centers, and a refusal about them names the
//! reference rather than CLAT and CLON, which are the cell centers' (#2258).

use fieldglass::{DecodeOptions, Placement, Session};

const F: &str = "tests/fixtures/";
const G2: &str = "../fieldglass-grib2/tests/fixtures/";

/// ICON-CH2's cell count, section 3's `numberOfDataPoints`.
const CH2_CELLS: u32 = 283_876;

fn read(path: &str) -> Vec<u8> {
    std::fs::read(path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

fn ch2() -> Vec<u8> {
    read(&format!("{F}icon_ch2_constants.grib2"))
}

/// The messages of `bytes`, each by the length its section 0 states.
fn messages(bytes: &[u8]) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        let len = u64::from_be_bytes(bytes[at + 8..at + 16].try_into().expect("8")) as usize;
        out.push(bytes[at..at + len].to_vec());
        at += len;
    }
    out
}

/// The offset of section `number` of the one-message file `bytes`.
fn section(bytes: &[u8], number: u8) -> usize {
    let mut at = 16;
    while bytes[at + 4] != number {
        at += u32::from_be_bytes(bytes[at..at + 4].try_into().expect("4")) as usize;
    }
    at
}

/// The file opens with every message placed on ICON-CH2's grid, by the CLAT
/// and CLON in it (#2256 acceptance; the whole 17-message file was checked
/// the same way by hand, see the PR).
#[test]
fn meteoswiss_constants_are_placed_by_their_own_clat_and_clon() {
    let session = Session::open(ch2()).expect("opens");
    for index in 0..4 {
        let info = session.message(index).expect("message");
        assert_eq!(info.placement, Placement::Placed, "message {index}");
        let id = info.unstructured_grid.as_ref().expect("names its grid");
        assert_eq!(id.uuid, "bbbd5a09-8554-9924-3c7a-4aa4c8762920");
        assert_eq!(id.number_of_grid_used, 2);
        assert_eq!(id.number_of_grid_in_reference, 1);
        assert_eq!(id.points, CH2_CELLS);
        assert_eq!(id.model.as_deref(), Some("ICON-CH2"));
        assert_eq!(id.originating_centre_code, 215);
        let listed = session.message_listing(index).expect("lists");
        assert_eq!(listed.placement, Placement::Placed, "message {index}");
        assert_eq!(
            listed
                .unstructured_grid
                .as_ref()
                .map(|g| g.originating_centre_code),
            Some(215)
        );
    }
}

/// The terrain height probed at three places in Switzerland reads the cell
/// eccodes puts nearest to each, with eccodes' value of it, and a place far
/// outside the domain has no cell.
#[test]
fn the_terrain_height_probes_as_eccodes_reads_it() {
    let session = Session::open(ch2()).expect("opens");
    let field = session
        .decode(0, &DecodeOptions::default())
        .expect("decodes");
    // (place, latitude, longitude, eccodes' nearest cell, its height in m).
    for (place, lat, lon, cell, height) in [
        ("Zurich", 47.3769, 8.5417, 196_564, 418.989),
        ("Lugano", 46.0037, 8.9511, 189_725, 333.989),
        ("Jungfraujoch", 46.5475, 7.9853, 192_836, 3_413.989),
    ] {
        let probe = session.probe(&field, lat, lon).expect(place);
        assert_eq!((probe.i, probe.j), (f64::from(cell), 0.0), "{place}");
        let got = probe.value.expect("a value");
        assert!(
            (got - height).abs() < 1e-3,
            "{place}: {got} against {height}"
        );
    }
    assert!(session.probe(&field, 30.0, 60.0).is_none());
}

/// Attached from another file, MeteoSwiss's CLAT and CLON place its field
/// as DWD's do (#2256): the center is no part of the key.
#[test]
fn meteoswiss_clat_and_clon_attach_to_its_field() {
    let parts = messages(&ch2());
    let mut session = Session::open(parts[0].clone()).expect("opens");
    assert_eq!(
        session.message(0).expect("message").placement,
        Placement::GridUnresolved
    );
    session
        .attach_grid([parts[2].clone(), parts[3].clone()].concat())
        .expect("attaches");
    assert_eq!(
        session.message(0).expect("message").placement,
        Placement::Placed
    );
}

/// DWD's ICON-D2 CLAT and CLON and its 2 m temperature, moved to reference
/// 3 as DWD's ELAT and ELON are: the same grid number and UUID as the cell
/// centers, another point set.
fn on_edges(name: &str) -> Vec<u8> {
    let mut bytes = read(&format!("{G2}{name}"));
    let s3 = section(&bytes, 3);
    // §3.101 octet 19, numberOfGridInReference.
    bytes[s3 + 18] = 3;
    bytes
}

/// #2258: a refusal about coordinates on the edges names them by their axis
/// and the reference, never as the cell centers' CLAT and CLON. The same
/// refusals on the cell centers keep their words (`unstructured_attach.rs`).
#[test]
fn a_refusal_on_another_point_set_names_the_reference_not_clat_and_clon() {
    let lat = || on_edges("icon_d2_clat.grib2");
    let lon = || on_edges("icon_d2_clon.grib2");
    let mut session = Session::open(on_edges("icon_d2_t_2m.grib2")).expect("opens");
    let id = session
        .message_listing(0)
        .expect("lists")
        .unstructured_grid
        .expect("names its grid");
    assert_eq!(id.number_of_grid_in_reference, 3);
    assert_eq!(id.originating_centre_code, 78);

    // The latitudes a tenth of a degree further north: other values.
    let shifted = || {
        let mut shifted = lat();
        let s5 = section(&shifted, 5);
        let reference = f32::from_be_bytes(shifted[s5 + 11..s5 + 15].try_into().expect("4"));
        shifted[s5 + 11..s5 + 15].copy_from_slice(&(reference + 0.1).to_be_bytes());
        shifted
    };

    // One half twice in one file, with other values (#2257).
    let e = session
        .attach_grid([lat(), shifted()].concat())
        .expect_err("refused");
    let text = e.to_string();
    assert!(
        text.contains("hold the latitudes of grid 47, reference 3, 542040 points"),
        "{text}"
    );
    assert!(!text.contains("CLAT"), "{text}");

    // Other values for a half the session has.
    session.attach_grid(lat()).expect("attaches");
    let text = session
        .attach_grid(shifted())
        .expect_err("refused")
        .to_string();
    assert!(
        text.contains("other values for the latitudes of grid 47, reference 3,"),
        "{text}"
    );
    assert!(!text.contains("CLAT"), "{text}");

    // And the pair places the field it matches.
    session.attach_grid(lon()).expect("attaches");
    assert_eq!(
        session.message(0).expect("message").placement,
        Placement::Placed
    );
}

/// #2258: a coordinate message that gives no position is named by its axis
/// and reference too.
#[test]
fn a_message_on_another_point_set_that_gives_no_position_is_named_by_its_reference() {
    // The latitude message with every point masked: §6 indicator 0 and a
    // bitmap of zeros, §7 holding no values.
    let mut lat = on_edges("icon_d2_clat.grib2");
    let s5 = section(&lat, 5);
    let s5_len = u32::from_be_bytes(lat[s5..s5 + 4].try_into().expect("4")) as usize;
    let s6 = s5 + s5_len;
    let points = 542_040usize;
    let bitmap_len = 6 + points.div_ceil(8);
    let mut s6_bytes = (bitmap_len as u32).to_be_bytes().to_vec();
    s6_bytes.extend([6, 0]);
    s6_bytes.resize(bitmap_len, 0);
    // §5 octets 6-9: the number of values stored, none.
    lat[s5 + 5..s5 + 9].copy_from_slice(&0u32.to_be_bytes());
    let mut bytes = lat[..s6].to_vec();
    bytes.extend(s6_bytes);
    bytes.extend([0, 0, 0, 5, 7]);
    bytes.extend(b"7777");
    let total = bytes.len() as u64;
    bytes[8..16].copy_from_slice(&total.to_be_bytes());

    let mut session = Session::open(on_edges("icon_d2_t_2m.grib2")).expect("opens");
    let text = session.attach_grid(bytes).expect_err("refused").to_string();
    assert!(
        text.contains("the reference-3 latitude message's bitmap marks none of its 542040 points"),
        "{text}"
    );
}

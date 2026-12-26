//! An HDF5 dataset whose data layout message is of a version this reader
//! does not read is listed, and named undecodable with the refusal a read
//! gives (#2444).
//!
//! `hdf5_no_userblock_earliest.h5` has version-1 object headers, which carry
//! no checksum, so a layout message's version byte can be patched in the
//! test. `v` (4 x 5, on `y` and `x`) and its dimension scale `x` are given
//! layout message version 2, which the format defines and this reader does
//! not read (only 3 to 5). A version 2 message keeps its layout class in its
//! third byte, so that byte is set to 1, contiguous: left as the version 3
//! address byte, `x`'s would be class 112, which is damage (#2578). No other
//! dataset changes.

use fieldglass::{DecodeOptions, LeftOutCause, Selection, Session};

const EARLIEST: &[u8] =
    include_bytes!("../../fieldglass-netcdf/tests/fixtures/hdf5_no_userblock_earliest.h5");

/// The version byte of `v`'s and `x`'s data layout message bodies.
const V_LAYOUT_VERSION: usize = 920;
const X_LAYOUT_VERSION: usize = 6360;

/// What a read of either returns, and what the listing names it with.
const REFUSAL: &str =
    "unsupported: HDF5 data layout message version 2 is not read (only versions 3, 4, and 5 are)";

/// `EARLIEST` with both layout messages made version 2 and contiguous,
/// after checking what was there, so a rebuilt fixture fails here rather
/// than patching elsewhere.
fn patched() -> Vec<u8> {
    let mut file = EARLIEST.to_vec();
    for at in [V_LAYOUT_VERSION, X_LAYOUT_VERSION] {
        // A version-3 contiguous layout: version, then class 1.
        assert_eq!(file[at..at + 2], [3, 1], "the fixture's layout at {at}");
        file[at] = 2;
        file[at + 2] = 1;
    }
    file
}

#[test]
fn a_layout_version_not_read_is_named_undecodable_and_its_read_refused() {
    // Unpatched, nothing is named.
    let session = Session::open(EARLIEST.to_vec()).expect("opens");
    assert!(
        session.undecodable().is_empty(),
        "{:?}",
        session.undecodable()
    );

    let session = Session::open(patched()).expect("opens");
    assert!(session.left_out().is_empty(), "{:?}", session.left_out());
    let undecodable = session.undecodable();
    let named: Vec<&str> = undecodable.iter().map(|u| u.name.as_str()).collect();
    assert_eq!(named, ["v", "x"], "{undecodable:?}");
    for u in &undecodable {
        assert_eq!(u.cause, LeftOutCause::Unsupported, "{}", u.name);
        assert_eq!(u.reason, REFUSAL, "{}", u.name);
    }
    let variables = session.variables();
    let v = variables
        .iter()
        .find(|v| v.name == "v")
        .expect("v is listed");
    assert_eq!(
        v.unreadable.as_ref().map(|u| &u.cause),
        Some(&LeftOutCause::Unsupported)
    );
    let err = session
        .decode_slice(
            v.index,
            v.default_y_dim,
            v.default_x_dim,
            &Selection::new(),
            &DecodeOptions::default(),
        )
        .expect_err("the layout is not read");
    assert_eq!(err.code(), "unsupported", "{err:?}");
    assert!(err.message().starts_with(REFUSAL), "{}", err.message());
}

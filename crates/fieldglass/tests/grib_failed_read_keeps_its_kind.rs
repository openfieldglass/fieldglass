//! A read of a GRIB message the source fails, once the scan is done, is the
//! source's error, not an answer about the message (#2512).
//!
//! The scan keeps a GRIB1 message's sections but its GDS, PDS extension and
//! data section, which the message list and the groups read when asked. A
//! failed read of one used to be an answer: a packing of `None`, no count
//! note, a fingerprint without the extension, a message left ungrouped as
//! one whose grid description could not be read, or keyed without its
//! extension. A GRIB2 grid's §3, read when its flags tell two grids apart,
//! was left out of the group's label the same way.
//!
//! Each test opens a committed file cleanly, then fails every read of
//! listing its messages and grouping them in turn, with each way a source
//! fails, and holds what comes back to one of two answers: the source's
//! error, or (a read the listing never reached) the same listing as a clean
//! run.

#![cfg(any(feature = "grib1", feature = "grib2"))]

use std::sync::Arc;

use fieldglass::{Error, Session};
use fieldglass_core::FieldglassError;
use fieldglass_core::testing::{FailsOne, Failure};

/// Whether `err` is `how` as a `Session` reports it. An I/O error has no
/// code of its own there: it is a `decode` error whose source is the
/// reader's `Io`.
fn is(how: Failure, err: &Error) -> bool {
    match how {
        Failure::Io => {
            err.code() == "decode"
                && std::error::Error::source(err)
                    .and_then(|s| s.downcast_ref::<FieldglassError>())
                    .is_some_and(|e| how.is(e))
        }
        Failure::Short => err.code() == "short_read",
        Failure::NotFetched => err.code() == "not_fetched",
        Failure::Canceled => err.code() == "canceled",
        other => panic!("a failure this test does not know: {other:?}"),
    }
}

/// Every message's listing, then the groups.
fn listing(session: &Session) -> Result<String, Error> {
    let mut seen = String::new();
    for i in 0..session.count() {
        seen.push_str(&format!("{:?}\n", session.message(i)?));
    }
    seen.push_str(&format!("{:?}\n", session.message_groups()?));
    Ok(seen)
}

/// Every read of listing `path` and grouping its messages, failed in turn
/// with each failure, is that failure or is not needed. Returns how many
/// reads failed the listing.
fn every_failed_read_is_the_sources(path: &str, bytes: &[u8]) -> usize {
    let bytes = bytes.to_vec();
    let clean = listing(&Session::open(bytes.clone()).expect("opens")).expect("lists");
    let mut failed = 0;
    for &how in Failure::ALL {
        for k in 0.. {
            let source = Arc::new(FailsOne::new(bytes.clone(), usize::MAX, how));
            let session = Session::open_source(Arc::clone(&source)).expect("opens");
            let before = source.reads();
            source.arm(k);
            let got = listing(&session);
            if source.reads() - before <= k {
                // Read `k` was never asked for.
                assert_eq!(got.as_ref().ok(), Some(&clean), "{path}: {how:?} read {k}");
                break;
            }
            match got {
                Ok(seen) => panic!(
                    "{path}: {how:?} read {k} failed and it listed{}",
                    if seen == clean {
                        " the same"
                    } else {
                        " something else"
                    }
                ),
                Err(err) => {
                    assert!(
                        is(how, &err),
                        "{path}: {how:?} read {k}: {}: {}",
                        err.code(),
                        err.message()
                    );
                    failed += 1;
                }
            }
        }
    }
    failed
}

/// The data section's header (the packing), the PDS extension (the
/// fingerprint, and the group key with its ensemble member cleared) and the
/// GDS (the group key and its flags), over an ECMWF ensemble member.
#[cfg(feature = "grib1")]
#[test]
fn a_failed_read_listing_a_grib1_ensemble_member_is_the_sources_error() {
    let failed = every_failed_read_is_the_sources(
        "ensemble_member_ecmwf.grib1",
        include_bytes!("../../fieldglass-grib1/tests/fixtures/ensemble_member_ecmwf.grib1"),
    );
    assert!(
        failed >= 4 * 4,
        "only {failed} failed reads reached the listing"
    );
}

/// A spectral message: its count note reads the data section's header.
#[cfg(feature = "grib1")]
#[test]
fn a_failed_read_listing_a_grib1_spectral_message_is_the_sources_error() {
    let failed = every_failed_read_is_the_sources(
        "spectral_complex_t63.grib1",
        include_bytes!("../../fieldglass-grib1/tests/fixtures/spectral_complex_t63.grib1"),
    );
    assert!(failed > 0, "no failed read reached the listing");
}

/// Several messages, and a matrix one whose packing needs its whole data
/// section to tell.
#[cfg(feature = "grib1")]
#[test]
fn a_failed_read_listing_grib1_messages_is_the_sources_error() {
    for (name, bytes) in [
        (
            "cmc_wind_300_2010052400_p012.grib",
            &include_bytes!(
                "../../fieldglass-grib1/tests/fixtures/cmc_wind_300_2010052400_p012.grib"
            )[..],
        ),
        (
            "hand_matrix_of_values.grib1",
            &include_bytes!("../../fieldglass-grib1/tests/fixtures/hand_matrix_of_values.grib1")[..],
        ),
        (
            "j_consecutive_latlon.grib1",
            &include_bytes!("../../fieldglass-grib1/tests/fixtures/j_consecutive_latlon.grib1")[..],
        ),
    ] {
        let failed = every_failed_read_is_the_sources(name, bytes);
        assert!(failed > 0, "{name}: no failed read reached the listing");
    }
}

/// Two GRIB2 grids that differ only in their resolution and component
/// flags: grouping reads each one's §3 to number them as one geometry.
#[cfg(feature = "grib2")]
#[test]
fn a_failed_read_grouping_grib2_grids_by_their_flags_is_the_sources_error() {
    let failed = every_failed_read_is_the_sources(
        "uv_frames.grib2",
        include_bytes!("fixtures/uv_frames.grib2"),
    );
    assert!(failed > 0, "no failed read reached the groups");
}

//! A caller's request that a call refuses whatever the file holds is
//! `InvalidRequest`, not `Parse`, which says the file is damaged (#2667).
//! Each refusal is reached through the public entry point a caller uses.

use fieldglass_core::FieldglassError;
use fieldglass_core::bytes::{ByteRange, ObjectSource, PrefetchedObjects, find_forward};
use fieldglass_core::sht::{
    evaluate_spherical_harmonic, synthesize_band_limited, synthesize_map,
    synthesize_spherical_harmonic,
};

/// `err` is `InvalidRequest`, its text leads with `invalid request: ` and
/// says `said`, and it is not a failure of the source.
fn refused(err: FieldglassError, said: &str) {
    assert!(
        matches!(err.kind(), FieldglassError::InvalidRequest { .. }),
        "{err:?}"
    );
    let text = err.to_string();
    assert!(text.starts_with("invalid request: "), "{text}");
    assert!(text.contains(said), "{text}");
    assert!(!err.is_source_failure(), "{text}");
}

/// A grid the work budget refuses: one longitude at 200,000 latitudes
/// ("1 × 200000 points") at T383 is past it, the measurement on #2618. The
/// same grid at T63 is within it.
#[test]
fn a_grid_past_the_work_budget_is_the_callers() {
    let lats = vec![0.0; 200_000];
    let lons = [0.0];
    let t383 = vec![0.0; 384 * 385];
    let err = synthesize_spherical_harmonic(&t383, 383, &lats, &lons).unwrap_err();
    refused(err, "costs 29568000000 coefficient evaluations");
    let err = synthesize_band_limited(&t383, 383, 383, &lats, &lons).unwrap_err();
    refused(err, "costs");
    let t63 = vec![0.0; 64 * 65];
    assert!(synthesize_spherical_harmonic(&t63, 63, &lats, &lons).is_ok());
}

/// A grid the allocation budget refuses: 9000 × 9000 at T63.
#[test]
fn a_grid_past_the_allocation_budget_is_the_callers() {
    let axis = vec![0.0; 9_000];
    let t63 = vec![0.0; 64 * 65];
    let err = synthesize_spherical_harmonic(&t63, 63, &axis, &axis).unwrap_err();
    refused(err, "allocates 83349128 values");
    let err = synthesize_band_limited(&t63, 63, 63, &axis, &axis).unwrap_err();
    refused(err, "allocates");
}

/// A coefficient array of the wrong length, at each of the four entry
/// points that take one.
#[test]
fn a_coefficient_array_of_the_wrong_length_is_the_callers() {
    let five = [0.0; 5];
    let said = "got 5 coefficient values, expected (T+1)(T+2) = 6 for T=1";
    refused(
        synthesize_spherical_harmonic(&five, 1, &[0.0], &[0.0]).unwrap_err(),
        said,
    );
    refused(
        synthesize_band_limited(&five, 1, 1, &[0.0], &[0.0]).unwrap_err(),
        said,
    );
    refused(synthesize_map(&five, 1).unwrap_err(), said);
    refused(
        evaluate_spherical_harmonic(&five, 1, 0.0, 0.0).unwrap_err(),
        said,
    );
}

/// The host's ranges that disagree about their object, each refused with
/// nothing kept.
#[test]
fn ranges_that_disagree_are_the_callers() {
    let mut store = PrefetchedObjects::new();
    refused(
        store.insert_range("s", 4, 2, b"abc".to_vec()).unwrap_err(),
        "run past its stated size of 4",
    );
    // Nothing was kept: the key is still one the host never gave.
    assert_eq!(store.object_size("s").unwrap(), None);
    refused(
        store
            .insert_range("s", 4, u64::MAX, b"a".to_vec())
            .unwrap_err(),
        "run past its stated size",
    );
    store.insert_range("s", 4, 0, b"ab".to_vec()).unwrap();
    refused(
        store.insert_range("s", 5, 0, b"ab".to_vec()).unwrap_err(),
        "\"s\" was given as 4 bytes long, and now as 5",
    );
    assert_eq!(store.object_size("s").unwrap(), Some(4));
    store.insert("whole", b"abcd".to_vec());
    refused(
        store
            .insert_range("whole", 9, 0, b"ab".to_vec())
            .unwrap_err(),
        "\"whole\" was given as 4 bytes long, and now as 9",
    );
    store.insert_absent("gone");
    refused(
        store
            .insert_range("gone", 4, 0, b"ab".to_vec())
            .unwrap_err(),
        "\"gone\" was given as absent (a 404), and now with bytes",
    );
    assert!(store.get("gone").unwrap().is_none());
}

/// Bytes the host never gave are `NotFetched` naming the key, as
/// `unfetched` names it, so a host fetches it and calls again; a range past
/// the object's end is still a range no fetch can supply.
#[test]
fn bytes_never_given_are_not_fetched() {
    let mut store = PrefetchedObjects::new();
    store.insert_range("s", 20, 0, b"0123".to_vec()).unwrap();
    let keys = |err: FieldglassError| match err.kind() {
        FieldglassError::NotFetched { keys, .. } => keys.clone(),
        _ => panic!("{err:?}"),
    };
    assert_eq!(keys(store.get("s").unwrap_err()), ["s"]);
    assert_eq!(
        keys(store.get_range("s", ByteRange::new(8, 2)).unwrap_err()),
        ["s"]
    );
    assert_eq!(
        keys(store.get_range("t", ByteRange::new(0, 1)).unwrap_err()),
        ["t"]
    );
    let past = store.get_range("s", ByteRange::new(18, 4)).unwrap_err();
    assert!(matches!(past.kind(), FieldglassError::Parse(_)), "{past:?}");
}

/// A forward search for no bytes is the caller's bug.
#[test]
fn a_forward_search_of_no_bytes_is_the_callers() {
    let bytes = b"GRIB".to_vec();
    refused(
        find_forward(&bytes, 0, 0, |_| true).unwrap_err(),
        "a forward search needs a non-empty span",
    );
}

//! A coordinate the variable list's notes read, which the source fails to
//! give, is named beside the variable, not left out as a note with nothing
//! to say (#2575).
//!
//! `Session::variables()` reads each variable's 1-D coordinates for
//! `placed_by_name` and `not_placed`, places a slice when a coordinate holds
//! no degrees, and in a Zarr store reads which coordinate chunks the store
//! never wrote for `coordinates_not_written`. A short read, a key the source
//! was never given, a cancel or an I/O error there used to leave the note
//! out with no sign that the list was incomplete. The listing still does not
//! fail on them, since a Zarr host lists a store before it fetches the
//! coordinate chunks (plan-then-fetch): it names them in `notes_not_read`.
//!
//! Each test opens a source cleanly, fails one read of the listing in turn,
//! with each way a source fails, and holds every variable to one of two
//! answers: the clean run's notes, or a `notes_not_read` that names the
//! failure. A failed read that changes nothing of the list is not allowed
//! either, except where the reader is known to read more than it needs.

use std::sync::Arc;

use fieldglass::{Session, VariableInfo};
use fieldglass_core::FieldglassError;
use fieldglass_core::testing::{FailsOne, Failure};

/// Words each failure's text holds, as `notes_not_read` quotes it.
fn words(how: Failure) -> &'static str {
    match how {
        Failure::Io => Failure::IO_TEXT,
        Failure::Short => "the source served",
        Failure::NotFetched => "not fetched",
        Failure::Canceled => "canceled",
        other => panic!("a failure this test does not know: {other:?}"),
    }
}

/// The notes of `v`, without `notes_not_read`.
fn notes(v: &VariableInfo) -> (Option<&str>, Option<&str>, Option<&str>) {
    (
        v.placed_by_name.as_deref(),
        v.not_placed.as_deref(),
        v.coordinates_not_written.as_deref(),
    )
}

/// Holds the listing `got`, made while one read failed as `how`, to the
/// clean listing `clean`. Returns whether any variable named the failure.
///
/// Every variable either has the clean run's notes and names nothing, or
/// names the failure in its `notes_not_read`. A variable that names it may
/// also have lost a note; one that names nothing may not.
fn held_to_clean(what: &str, clean: &[VariableInfo], got: &[VariableInfo], how: Failure) -> bool {
    assert_eq!(got.len(), clean.len(), "{what}: the same variables");
    let mut named = false;
    for (c, g) in clean.iter().zip(got) {
        assert_eq!(c.name, g.name, "{what}");
        match &g.notes_not_read {
            None => assert_eq!(
                notes(g),
                notes(c),
                "{what}: {} lost a note and names no read",
                g.name
            ),
            Some(why) => {
                assert!(
                    why.contains(words(how)) && why.contains("was not"),
                    "{what}: {}: {why}",
                    g.name
                );
                named = true;
            }
        }
    }
    named
}

/// Fails each read of the listing over `bytes` in turn, with each failure.
/// With `strict`, every failed read the listing reached must be named; a
/// reader that reads windows larger than it needs may answer a short read in
/// full, so a short read there may leave the list as it was. Returns how
/// many failed reads were named.
fn every_failed_read_is_named(path: &str, bytes: &[u8], strict: bool) -> usize {
    let clean = Session::open(bytes.to_vec()).expect("opens").variables();
    assert!(
        clean.iter().all(|v| v.notes_not_read.is_none()),
        "{path}: a clean listing names nothing: {clean:?}"
    );
    let mut named = 0;
    for &how in Failure::ALL {
        let mut reached = 0;
        for k in 0.. {
            let source = Arc::new(FailsOne::new(bytes.to_vec(), usize::MAX, how));
            let session = Session::open_source(Arc::clone(&source)).expect("opens");
            let before = source.reads();
            source.arm(k);
            let got = session.variables();
            if source.reads() - before <= k {
                // Read `k` was never asked for: the clean listing.
                assert_eq!(got, clean, "{path}: {how:?} read {k} was not made");
                break;
            }
            reached += 1;
            let what = format!("{path}: {how:?} read {k}");
            if held_to_clean(&what, &clean, &got, how) {
                named += 1;
            } else {
                assert!(
                    !strict && how == Failure::Short,
                    "{what} failed and the list says nothing of it"
                );
            }
        }
        assert!(reached > 0, "{path}: the listing reads nothing");
    }
    named
}

const NETCDF: &str = "../fieldglass-netcdf/tests/fixtures";

/// A classic file whose `y`, `x` and `lat` hold values no latitude or
/// longitude can, so its listing places slices and names their values in
/// `not_placed`. Every read of the listing is a coordinate's, and each one
/// that fails is named.
#[test]
fn a_failed_read_of_a_classic_coordinate_is_named() {
    let bytes = std::fs::read(format!("{NETCDF}/netcdf_values_no_degrees.nc")).expect("fixture");
    let clean = Session::open(bytes.clone()).expect("opens").variables();
    assert!(
        clean.iter().any(|v| v.not_placed.is_some()),
        "the fixture has notes to lose: {clean:?}"
    );
    let named = every_failed_read_is_named("netcdf_values_no_degrees.nc", &bytes, true);
    assert!(named >= 4, "only {named} failed reads were named");
}

/// A NetCDF-4 file whose 1-D `lat` and `lon` are degrees. Its listing reads
/// both for `not_placed`, which has nothing to say of them; a failed read
/// is still named, since the values that were not read are what it would
/// have said something of.
#[test]
fn a_failed_read_of_a_netcdf4_coordinate_is_named() {
    let bytes = std::fs::read(format!("{NETCDF}/oisst_avhrr_v2.nc")).expect("fixture");
    let named = every_failed_read_is_named("oisst_avhrr_v2.nc", &bytes, false);
    assert!(named >= 3, "only {named} failed reads were named");
}

const V3_GROUP: &[u8] = b"{\"zarr_format\":3,\"node_type\":\"group\",\"attributes\":{}}";

/// A float64 v3 array chunked by `chunks`, with fill value `fill` (JSON).
fn v3(shape: &str, chunks: &str, fill: &str, dims: &str) -> Vec<u8> {
    format!(
        "{{\"zarr_format\":3,\"node_type\":\"array\",\"shape\":{shape},\"data_type\":\"float64\",\
         \"chunk_grid\":{{\"name\":\"regular\",\"configuration\":{{\"chunk_shape\":{chunks}}}}},\
         \"chunk_key_encoding\":{{\"name\":\"default\",\"configuration\":{{\"separator\":\"/\"}}}},\
         \"fill_value\":{fill},\"codecs\":[{{\"name\":\"bytes\",\"configuration\":{{\"endian\":\"little\"}}}}],\
         \"dimension_names\":{dims},\"attributes\":{{}}}}"
    )
    .into_bytes()
}

fn f8(values: &[f64]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_le_bytes()).collect()
}

/// `t(lat, lon)`, 2 × 2, whose `lat` holds 100 and 200, past the poles, and
/// whose `lon` is stored one value to a chunk under fill 0, with `lon/c/0`
/// never written. Its listing says both: `not_placed` names `lat`'s values,
/// and `coordinates_not_written` names `lon/c/0`.
fn store_objects() -> Vec<(String, Vec<u8>)> {
    vec![
        ("zarr.json".into(), V3_GROUP.to_vec()),
        (
            "lat/zarr.json".into(),
            v3("[2]", "[2]", "\"NaN\"", "[\"lat\"]"),
        ),
        ("lat/c/0".into(), f8(&[100.0, 200.0])),
        ("lon/zarr.json".into(), v3("[2]", "[1]", "0.0", "[\"lon\"]")),
        ("lon/c/1".into(), f8(&[90.0])),
        (
            "t/zarr.json".into(),
            v3("[2,2]", "[2,2]", "\"NaN\"", "[\"lat\",\"lon\"]"),
        ),
        ("t/c/0/0".into(), f8(&[1.0, 2.0, 3.0, 4.0])),
    ]
}

/// The store's one variable, `t`.
fn only_t(session: &Session) -> VariableInfo {
    let listed = session.variables();
    assert_eq!(listed.len(), 1, "{listed:?}");
    listed.into_iter().next().expect("lists t")
}

/// The store, fetched in full, lists `t` with both notes and names no read.
#[test]
fn a_store_fetched_in_full_names_no_read() {
    let session =
        Session::open_store(fieldglass::MemoryObjects::from_iter(store_objects())).expect("opens");
    let t = only_t(&session);
    assert_eq!(
        t.not_placed.as_deref(),
        Some(
            "\"lat\" holds latitudes from 100 to 200, past the poles, so the field is not \
             placed on the map by it"
        )
    );
    assert_eq!(
        t.coordinates_not_written.as_deref(),
        Some("the store holds no \"lon/c/0\", so those values of \"lon\" are its fill value, 0")
    );
    assert_eq!(t.notes_not_read, None);
    // A host reads it under its camelCase key, `null` for none.
    let wire = serde_json::to_value(&t).expect("serializes");
    assert!(wire["notesNotRead"].is_null(), "{wire}");
}

/// The store as a browser host has it before fetching coordinate chunks:
/// every metadata document and the data chunk, and neither coordinate's
/// chunks. The listing does not fail; it names both coordinates and the keys
/// not fetched. Before, it listed `t` with no note at all, as if `lat` held
/// degrees and every `lon` chunk was written.
#[test]
fn a_listing_before_the_coordinate_chunks_are_fetched_names_them() {
    let mut objects = fieldglass::PrefetchedObjects::new();
    for (key, bytes) in store_objects() {
        if !key.starts_with("lat/c/") && !key.starts_with("lon/c/") {
            objects.insert(key, bytes);
        }
    }
    let t = only_t(&Session::open_store(objects).expect("opens"));
    assert_eq!(t.not_placed, None);
    assert_eq!(t.coordinates_not_written, None);
    assert_eq!(
        t.notes_not_read.as_deref(),
        Some(
            "\"lat\" was not read, so a note about it may be missing: 1 key is not fetched: \
             \"lat/c/0\"; \"lon\" was not read, so a note about it may be missing: 2 keys \
             are not fetched: \"lon/c/0\", \"lon/c/1\""
        )
    );
    let wire = serde_json::to_value(&t).expect("serializes");
    assert_eq!(wire["notesNotRead"], serde_json::json!(t.notes_not_read));

    // Fetched, with `lon/c/0` answered absent as a 404 is: listed again, the
    // notes are the full store's and nothing is named.
    let mut objects = fieldglass::PrefetchedObjects::new();
    for (key, bytes) in store_objects() {
        objects.insert(key, bytes);
    }
    objects.insert_absent("lon/c/0");
    let fetched = only_t(&Session::open_store(objects).expect("opens"));
    let full = only_t(
        &Session::open_store(fieldglass::MemoryObjects::from_iter(store_objects())).expect("opens"),
    );
    assert_eq!(fetched, full);
}

/// A chunk a coordinate's notes need that is the only one not fetched: `lat`
/// in hand, `lon/c/1` given and `lon/c/0` not. `lat`'s note is said, and
/// `lon` is named, since `lon/c/0` may be a chunk the store never wrote.
#[test]
fn one_coordinate_chunk_not_fetched_is_named_alone() {
    let mut objects = fieldglass::PrefetchedObjects::new();
    for (key, bytes) in store_objects() {
        objects.insert(key, bytes);
    }
    let t = only_t(&Session::open_store(objects).expect("opens"));
    assert!(t.not_placed.is_some(), "{t:?}");
    assert_eq!(t.coordinates_not_written, None);
    assert_eq!(
        t.notes_not_read.as_deref(),
        Some(
            "\"lon\" was not read, so a note about it may be missing: 1 key is not fetched: \"lon/c/0\""
        )
    );
}

/// A Zarr store's objects, with call number `fail` of `get` or `get_range`
/// (counted from 0, across keys) failing as `how`.
struct FailsOneGet {
    objects: fieldglass::MemoryObjects,
    how: Failure,
    fail: Arc<std::sync::atomic::AtomicUsize>,
    calls: Arc<std::sync::atomic::AtomicUsize>,
}

impl FailsOneGet {
    fn call(&self, key: &str) -> Result<(), FieldglassError> {
        use std::sync::atomic::Ordering;
        let n = self.calls.fetch_add(1, Ordering::Relaxed);
        if n != self.fail.load(Ordering::Relaxed) {
            return Ok(());
        }
        Err(match self.how {
            Failure::Io => std::io::Error::other(Failure::IO_TEXT).into(),
            Failure::Short => FieldglassError::ShortRead {
                at: 0,
                got: 4,
                wanted: 8,
            },
            Failure::NotFetched => FieldglassError::not_fetched(vec![key.to_string()]),
            Failure::Canceled => FieldglassError::Canceled,
            other => panic!("a failure this test does not know: {other:?}"),
        })
    }
}

impl fieldglass::ObjectSource for FailsOneGet {
    fn get(&self, key: &str) -> Result<Option<std::borrow::Cow<'_, [u8]>>, FieldglassError> {
        self.call(key)?;
        self.objects.get(key)
    }

    fn list(&self, prefix: &str) -> Result<Vec<String>, FieldglassError> {
        self.objects.list(prefix)
    }

    fn get_range(
        &self,
        key: &str,
        range: fieldglass_core::bytes::ByteRange,
    ) -> Result<Option<std::borrow::Cow<'_, [u8]>>, FieldglassError> {
        self.call(key)?;
        self.objects.get_range(key, range)
    }
}

/// Every `get` the listing makes of the store, failed in turn with each
/// failure: `lat`'s chunk for its values, `lon`'s for its values and for
/// which the store wrote, and the fill read of the unwritten one. Each is
/// named, and a variable that names nothing keeps its notes.
#[test]
fn a_failed_get_of_a_zarr_coordinate_is_named() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let clean = Session::open_store(fieldglass::MemoryObjects::from_iter(store_objects()))
        .expect("opens")
        .variables();
    let mut named = 0;
    for &how in Failure::ALL {
        for k in 0.. {
            let (fail, calls) = (
                Arc::new(AtomicUsize::new(usize::MAX)),
                Arc::new(AtomicUsize::new(0)),
            );
            let session = Session::open_store(FailsOneGet {
                objects: fieldglass::MemoryObjects::from_iter(store_objects()),
                how,
                fail: Arc::clone(&fail),
                calls: Arc::clone(&calls),
            })
            .expect("opens");
            let before = calls.load(Ordering::Relaxed);
            fail.store(before + k, Ordering::Relaxed);
            let got = session.variables();
            if calls.load(Ordering::Relaxed) - before <= k {
                assert_eq!(got, clean, "{how:?} get {k} was not made");
                assert!(k >= 3, "{how:?}: only {k} gets made");
                break;
            }
            let what = format!("{how:?} get {k}");
            assert!(
                held_to_clean(&what, &clean, &got, how),
                "{what} failed and the list says nothing of it"
            );
            named += 1;
        }
    }
    assert!(named >= 4 * 3, "only {named} failed gets were named");
}

/// `t(row, col)` over two 1-D coordinates that are neither latitude nor
/// longitude, so no note reads their values, with `col/c/0` not fetched.
/// Whether the store wrote it is still what `coordinates_not_written` would
/// say, so `col` is named.
#[test]
fn a_chunk_not_fetched_of_a_coordinate_no_placement_reads_is_named() {
    let mut objects = fieldglass::PrefetchedObjects::new();
    objects.insert("zarr.json", V3_GROUP.to_vec());
    objects.insert("row/zarr.json", v3("[2]", "[2]", "\"NaN\"", "[\"row\"]"));
    objects.insert("row/c/0", f8(&[0.0, 1.0]));
    objects.insert("col/zarr.json", v3("[2]", "[1]", "0.0", "[\"col\"]"));
    objects.insert("col/c/1", f8(&[1.0]));
    objects.insert(
        "t/zarr.json",
        v3("[2,2]", "[2,2]", "\"NaN\"", "[\"row\",\"col\"]"),
    );
    objects.insert("t/c/0/0", f8(&[1.0, 2.0, 3.0, 4.0]));
    let t = only_t(&Session::open_store(objects).expect("opens"));
    assert_eq!(
        (t.placed_by_name.as_deref(), t.not_placed.as_deref()),
        (None, None)
    );
    assert_eq!(t.coordinates_not_written, None);
    assert_eq!(
        t.notes_not_read.as_deref(),
        Some(
            "\"col\" was not read, so a note about it may be missing: 1 key is not fetched: \"col/c/0\""
        )
    );
}

/// A coordinate whose bytes were read but do not decode is the file's
/// fault, not the source's, and is not named: `lat/c/0` holds 3 bytes where
/// two float64 values take 16. `lon` holds 5000, no longitude, so the slice
/// is placed, and placing it reads `lat` again and fails the same way. The
/// list passes over both as before: no `not_placed` for `lat`, and nothing
/// in `notes_not_read`.
#[test]
fn a_coordinate_that_does_not_decode_is_not_named() {
    let mut objects = store_objects();
    for (key, bytes) in &mut objects {
        match key.as_str() {
            "lat/c/0" => *bytes = vec![0, 0, 0],
            "lon/c/1" => *bytes = f8(&[5000.0]),
            _ => {}
        }
    }
    let session =
        Session::open_store(fieldglass::MemoryObjects::from_iter(objects)).expect("opens");
    // The bytes are read, and fail as the file's.
    let err = session.axis_values(0, 0).map(|a| a.coordinates);
    assert!(!matches!(&err, Ok(Some(_))), "lat does not decode: {err:?}");
    let t = only_t(&session);
    assert!(
        t.not_placed
            .as_deref()
            .is_some_and(|n| n.contains("\"lon\"")),
        "the slice was placed for lon's values: {t:?}"
    );
    assert_eq!(t.notes_not_read, None, "{t:?}");
}

/// `lon` stored through a codec this build does not decode, with its first
/// chunk never written. Reading that chunk's fill fails as the build's, not
/// the source's, so the fill is left out of `coordinates_not_written` and
/// nothing is named in `notes_not_read`.
#[test]
fn a_fill_read_this_build_refuses_is_not_named() {
    let lon = String::from_utf8(v3("[2]", "[1]", "0.0", "[\"lon\"]"))
        .expect("text")
        .replace(
            "\"codecs\":[{\"name\":\"bytes\",\"configuration\":{\"endian\":\"little\"}}]",
            "\"codecs\":[{\"name\":\"bytes\",\"configuration\":{\"endian\":\"little\"}},\
             {\"name\":\"numcodecs.bz2\",\"configuration\":{\"level\":1}}]",
        );
    let mut objects = store_objects();
    for (key, bytes) in &mut objects {
        if key == "lon/zarr.json" {
            *bytes = lon.clone().into_bytes();
        }
    }
    let session =
        Session::open_store(fieldglass::MemoryObjects::from_iter(objects)).expect("opens");
    assert!(
        session.undecodable().iter().any(|u| u.name == "lon"),
        "lon is undecodable: {:?}",
        session.undecodable()
    );
    let t = only_t(&session);
    assert_eq!(
        t.coordinates_not_written.as_deref(),
        Some("the store holds no \"lon/c/0\", so those values of \"lon\" are its fill value")
    );
    assert_eq!(t.notes_not_read, None, "{t:?}");
}

/// A source that answers one key with a refusal of its own, not a failure
/// to serve it: a reference the source cannot resolve, as a kerchunk
/// document's bad entry is.
struct RefusesKey {
    objects: fieldglass::MemoryObjects,
    key: &'static str,
}

impl RefusesKey {
    fn check(&self, key: &str) -> Result<(), FieldglassError> {
        if key == self.key {
            return Err(FieldglassError::Parse(format!("no reference for {key}")));
        }
        Ok(())
    }
}

impl fieldglass::ObjectSource for RefusesKey {
    fn get(&self, key: &str) -> Result<Option<std::borrow::Cow<'_, [u8]>>, FieldglassError> {
        self.check(key)?;
        self.objects.get(key)
    }

    fn list(&self, prefix: &str) -> Result<Vec<String>, FieldglassError> {
        self.objects.list(prefix)
    }

    fn get_range(
        &self,
        key: &str,
        range: fieldglass_core::bytes::ByteRange,
    ) -> Result<Option<std::borrow::Cow<'_, [u8]>>, FieldglassError> {
        self.check(key)?;
        self.objects.get_range(key, range)
    }
}

/// `lon/c/1` refused by the source as the file's, not failed: asking which
/// chunks the store wrote fails, and so does reading `lon`'s values. Neither
/// is a failure of the source, so nothing is named, and the clause about
/// `lon/c/0` is left out as one that cannot be told.
#[test]
fn a_key_the_source_refuses_as_the_files_is_not_named() {
    let session = Session::open_store(RefusesKey {
        objects: fieldglass::MemoryObjects::from_iter(store_objects()),
        key: "lon/c/1",
    })
    .expect("opens");
    let t = only_t(&session);
    assert_eq!(t.coordinates_not_written, None, "{t:?}");
    assert_eq!(t.notes_not_read, None, "{t:?}");
}

//! A read of a coordinate that the source fails is the source's error, not a
//! coordinate that does not decode (#2522).
//!
//! A `Session` answers without a coordinate that does not decode: a §3.101
//! grid whose CLAT or CLON message does not decode stays `grid_unresolved`,
//! and an axis whose coordinate array does not decode comes back without
//! values. A short read, keys the source was never given, or an I/O error
//! said nothing about the coordinate, and each used to be answered the same
//! way, where the host should have been told to fetch or read again. Only a
//! cancel was passed up (#2324, #2337).
//!
//! The GRIB2, NetCDF and BUFR tests open a committed file cleanly, then fail
//! every read of the call in turn, with each way a source fails, and hold
//! what comes back to one of two answers: the source's error, or (a read the
//! call never reached) the same answer as a clean run. The Zarr tests fail
//! each object read of a store built here in turn, as an I/O error, and open
//! one whose coordinate chunk the host has not fetched yet. A GeoTIFF has no
//! coordinate array to read: its axes are placed by its tags.

use std::sync::Arc;

use fieldglass::{Error, Session};
use fieldglass_core::FieldglassError;
use fieldglass_core::testing::{FailsOne, Failure};

/// Whether `err` is `how` as a `Session` reports it. An I/O error has no
/// code of its own there: it is a `decode` error whose source is the
/// reader's `Io`.
#[allow(dead_code)]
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

/// Every read of `call` over a session on `bytes`, failed in turn with each
/// failure, is that failure or is not needed. Returns how many reads failed
/// the call.
#[allow(dead_code)]
fn every_failed_read_is_the_sources(
    path: &str,
    bytes: &[u8],
    call: impl Fn(&Session) -> Result<String, Error>,
) -> usize {
    failed_reads(path, bytes, call, false)
}

/// [`every_failed_read_is_the_sources`], for a reader that reads windows
/// larger than what it needs, as the HDF5 reader reads a header: a short
/// read may still hold every byte it needed, and then the same answer as a
/// clean run is the right one. Any other failure is still held to its error.
#[allow(dead_code)]
fn every_failed_read_is_the_sources_or_more_than_was_needed(
    path: &str,
    bytes: &[u8],
    call: impl Fn(&Session) -> Result<String, Error>,
) -> usize {
    failed_reads(path, bytes, call, true)
}

#[allow(dead_code)]
fn failed_reads(
    path: &str,
    bytes: &[u8],
    call: impl Fn(&Session) -> Result<String, Error>,
    windowed: bool,
) -> usize {
    let bytes = bytes.to_vec();
    let clean = call(&Session::open(bytes.clone()).expect("opens")).expect("answers");
    let mut failed = 0;
    for &how in Failure::ALL {
        for k in 0.. {
            let source = Arc::new(FailsOne::new(bytes.clone(), usize::MAX, how));
            let session = Session::open_source(Arc::clone(&source)).expect("opens");
            let before = source.reads();
            source.arm(k);
            let got = call(&session);
            if source.reads() - before <= k {
                // Read `k` was never asked for.
                assert_eq!(got.as_ref().ok(), Some(&clean), "{path}: {how:?} read {k}");
                break;
            }
            match got {
                Ok(seen) if windowed && how == Failure::Short && seen == clean => {}
                Ok(seen) => panic!(
                    "{path}: {how:?} read {k} failed and it answered{}",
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

/// Every message's metadata, which places a §3.101 grid from its
/// coordinates, and where each message is placed.
#[cfg(feature = "grib2")]
fn listed_and_placed(session: &Session) -> Result<String, Error> {
    let mut seen = String::new();
    for i in 0..session.count() {
        seen.push_str(&format!("{:?}\n", session.message(i)?));
        seen.push_str(&format!("{:?}\n", session.place_message(i)?));
    }
    Ok(seen)
}

/// Every message of the file `bytes` is placed on its §3.101 grid by the
/// file's own coordinates, on a clean run.
#[cfg(feature = "grib2")]
fn assert_placed(bytes: &[u8]) {
    let session = Session::open(bytes.to_vec()).expect("opens");
    for i in 0..session.count() {
        let placed = session.place_message(i).expect("places");
        assert_eq!(placed.kind, "lookup", "message {i}: {:?}", placed.label);
    }
}

/// An ICON grid's CLAT and CLON in the file, each twice, as the coordinate
/// of two ensemble members. Placing the grid reads both copies of each half:
/// the first decoded, the second compared with it byte for byte. Before, a
/// failed read of either left the grid `grid_unresolved`.
#[cfg(feature = "grib2")]
#[test]
fn a_failed_read_of_a_coordinate_message_is_the_sources_error() {
    let bytes = include_bytes!("fixtures/icon_synthetic_two_members.grib2");
    assert_placed(bytes);
    let failed = every_failed_read_is_the_sources(
        "icon_synthetic_two_members.grib2",
        bytes,
        listed_and_placed,
    );
    assert!(
        failed >= 4 * 4,
        "only {failed} failed reads reached the placement"
    );
}

/// Two point sets in one file, each with its CLAT and CLON once.
#[cfg(feature = "grib2")]
#[test]
fn a_failed_read_of_either_grids_coordinates_is_the_sources_error() {
    let bytes = include_bytes!("fixtures/icon_synthetic_two_point_sets.grib2");
    assert_placed(bytes);
    let failed = every_failed_read_is_the_sources(
        "icon_synthetic_two_point_sets.grib2",
        bytes,
        listed_and_placed,
    );
    assert!(
        failed >= 4 * 4,
        "only {failed} failed reads reached the placement"
    );
}

/// The coordinate values of every axis of every variable of the file
/// `bytes`, each variable and axis by its position. The variables are listed
/// from a session of their own, so the reads counted are the coordinates'
/// alone: the listing reads coordinates for its notes too, and names one
/// that does not read in `notes_not_read` (#2575,
/// `listing_names_a_failed_read.rs`).
#[cfg(feature = "netcdf")]
fn every_axis(bytes: &[u8]) -> impl Fn(&Session) -> Result<String, Error> {
    let axes: Vec<(u32, u32)> = Session::open(bytes.to_vec())
        .expect("opens")
        .variables()
        .iter()
        .flat_map(|v| (0..v.dims.len()).map(|d| (v.index, u32::try_from(d).expect("a small rank"))))
        .collect();
    move |session| {
        let mut seen = String::new();
        for &(v, d) in &axes {
            seen.push_str(&format!("{:?}\n", session.axis_values(v, d)?));
        }
        Ok(seen)
    }
}

/// A classic NetCDF file's coordinate variables, read for each axis. Before,
/// a failed read of one came back as an axis without coordinates.
#[cfg(feature = "netcdf")]
#[test]
fn a_failed_read_of_a_classic_coordinate_variable_is_the_sources_error() {
    let failed = every_failed_read_is_the_sources(
        "netcdf_numeric_calendar.nc",
        include_bytes!("../../fieldglass-netcdf/tests/fixtures/netcdf_numeric_calendar.nc"),
        every_axis(include_bytes!(
            "../../fieldglass-netcdf/tests/fixtures/netcdf_numeric_calendar.nc"
        )),
    );
    assert!(failed > 0, "no failed read reached a coordinate");
}

/// The same over a NetCDF-4 file, whose `x` and `y` are coordinate
/// variables.
#[cfg(feature = "netcdf")]
#[test]
fn a_failed_read_of_a_netcdf4_coordinate_variable_is_the_sources_error() {
    let failed = every_failed_read_is_the_sources_or_more_than_was_needed(
        "goes_geostationary.nc",
        include_bytes!("../../fieldglass-netcdf/tests/fixtures/goes_geostationary.nc"),
        every_axis(include_bytes!(
            "../../fieldglass-netcdf/tests/fixtures/goes_geostationary.nc"
        )),
    );
    assert!(failed > 0, "no failed read reached a coordinate");
}

/// A Zarr store whose `lon` chunk the host has not fetched: `t(lat, lon)`,
/// 2 × 2, with every other object given.
#[cfg(feature = "zarr")]
fn store_without_lon() -> Session {
    use fieldglass::PrefetchedObjects;
    fn v3(shape: &str, dims: &str) -> Vec<u8> {
        format!(
            "{{\"zarr_format\":3,\"node_type\":\"array\",\"shape\":{shape},\"data_type\":\"float64\",\
             \"chunk_grid\":{{\"name\":\"regular\",\"configuration\":{{\"chunk_shape\":{shape}}}}},\
             \"chunk_key_encoding\":{{\"name\":\"default\",\"configuration\":{{\"separator\":\"/\"}}}},\
             \"fill_value\":\"NaN\",\"codecs\":[{{\"name\":\"bytes\",\"configuration\":{{\"endian\":\"little\"}}}}],\
             \"dimension_names\":{dims},\"attributes\":{{}}}}"
        )
        .into_bytes()
    }
    fn f8(values: &[f64]) -> Vec<u8> {
        values.iter().flat_map(|v| v.to_le_bytes()).collect()
    }
    let mut objects = PrefetchedObjects::new();
    objects.insert(
        "zarr.json",
        b"{\"zarr_format\":3,\"node_type\":\"group\",\"attributes\":{}}".to_vec(),
    );
    objects.insert("lat/zarr.json", v3("[2]", "[\"lat\"]"));
    objects.insert("lat/c/0", f8(&[10.0, 20.0]));
    objects.insert("lon/zarr.json", v3("[2]", "[\"lon\"]"));
    objects.insert("t/zarr.json", v3("[2,2]", "[\"lat\",\"lon\"]"));
    objects.insert("t/c/0/0", f8(&[1.0, 2.0, 3.0, 4.0]));
    Session::open_store(objects).expect("opens")
}

/// An axis whose coordinate chunk was never fetched is that chunk's key to
/// fetch, not an axis without coordinates. Before, the host was told `lon`
/// has no values, and had no way to know it should fetch `lon/c/0`.
#[cfg(feature = "zarr")]
#[test]
fn an_unfetched_coordinate_chunk_is_named_to_fetch() {
    let session = store_without_lon();
    let t = session
        .variables()
        .into_iter()
        .find(|v| v.name == "t")
        .expect("lists t");
    let lon = u32::try_from(t.dims.iter().position(|d| d.name == "lon").expect("on lon"))
        .expect("a small rank");
    let lat = 1 - lon;
    // The axis that was fetched still has its values.
    let fetched = session.axis_values(t.index, lat).expect("lat reads");
    assert_eq!(fetched.coordinates, Some(vec![10.0, 20.0]), "{fetched:?}");
    match session.axis_values(t.index, lon) {
        Err(Error::NotFetched { keys, .. }) => assert_eq!(keys, ["lon/c/0"]),
        other => panic!("{other:?}"),
    }
}

/// Every report's elements, then the points of the first element listed,
/// as a BUFR host reads them. A failed read of a message there was always
/// passed up; this pins it now that the classifier is the core's.
#[cfg(feature = "bufr")]
fn reports(session: &Session) -> Result<String, Error> {
    let elements = session.report_elements()?;
    let mut seen = format!("{elements:?}\n");
    if let Some(first) = elements.elements.first() {
        let request = fieldglass::PointsRequest::new(first.element.clone());
        seen.push_str(&format!("{:?}\n", session.points(&request)?));
    }
    Ok(seen)
}

/// A DWD SYNOP file's reports.
#[cfg(feature = "bufr")]
#[test]
fn a_failed_read_of_a_bufr_report_is_the_sources_error() {
    let failed = every_failed_read_is_the_sources(
        "dwd_synop.bufr",
        include_bytes!("../../fieldglass-bufr/tests/fixtures/dwd_synop.bufr"),
        reports,
    );
    assert!(failed > 0, "no failed read reached a report");
}

/// A Zarr store's objects, with call number `fail` of `get` or `get_range`
/// (counted from 0, across keys) failing as an I/O error: the one way an
/// object source fails that a store fetched in full can still show.
#[cfg(feature = "zarr")]
struct FailsOneGet {
    objects: fieldglass::MemoryObjects,
    fail: Arc<std::sync::atomic::AtomicUsize>,
    calls: Arc<std::sync::atomic::AtomicUsize>,
}

#[cfg(feature = "zarr")]
impl FailsOneGet {
    fn call(&self) -> Result<(), FieldglassError> {
        use std::sync::atomic::Ordering;
        let n = self.calls.fetch_add(1, Ordering::Relaxed);
        if n == self.fail.load(Ordering::Relaxed) {
            return Err(std::io::Error::other(Failure::IO_TEXT).into());
        }
        Ok(())
    }
}

#[cfg(feature = "zarr")]
impl fieldglass::ObjectSource for FailsOneGet {
    fn get(&self, key: &str) -> Result<Option<std::borrow::Cow<'_, [u8]>>, FieldglassError> {
        self.call()?;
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
        self.call()?;
        self.objects.get_range(key, range)
    }
}

/// `t(lat, lon)`, 2 × 2, over the latitudes 10 and 20 and the "longitudes"
/// `lon` holds, which state no units.
#[cfg(feature = "zarr")]
fn store_objects(lon: [f64; 2]) -> Vec<(String, Vec<u8>)> {
    fn v3(shape: &str, dims: &str) -> Vec<u8> {
        format!(
            "{{\"zarr_format\":3,\"node_type\":\"array\",\"shape\":{shape},\"data_type\":\"float64\",\
             \"chunk_grid\":{{\"name\":\"regular\",\"configuration\":{{\"chunk_shape\":{shape}}}}},\
             \"chunk_key_encoding\":{{\"name\":\"default\",\"configuration\":{{\"separator\":\"/\"}}}},\
             \"fill_value\":\"NaN\",\"codecs\":[{{\"name\":\"bytes\",\"configuration\":{{\"endian\":\"little\"}}}}],\
             \"dimension_names\":{dims},\"attributes\":{{}}}}"
        )
        .into_bytes()
    }
    fn f8(values: &[f64]) -> Vec<u8> {
        values.iter().flat_map(|v| v.to_le_bytes()).collect()
    }
    vec![
        (
            "zarr.json".into(),
            b"{\"zarr_format\":3,\"node_type\":\"group\",\"attributes\":{}}".to_vec(),
        ),
        ("lat/zarr.json".into(), v3("[2]", "[\"lat\"]")),
        ("lat/c/0".into(), f8(&[10.0, 20.0])),
        ("lon/zarr.json".into(), v3("[2]", "[\"lon\"]")),
        ("lon/c/0".into(), f8(&lon)),
        ("t/zarr.json".into(), v3("[2,2]", "[\"lat\",\"lon\"]")),
        ("t/c/0/0".into(), f8(&[1.0, 2.0, 3.0, 4.0])),
    ]
}

/// Every `get` of `call` over a store of `objects`, failed in turn, is that
/// failure or is not needed. Returns how many failed the call.
#[cfg(feature = "zarr")]
fn every_failed_get_is_the_sources(
    what: &str,
    objects: &[(String, Vec<u8>)],
    call: impl Fn(&Session) -> Result<String, Error>,
) -> usize {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let clean = call(
        &Session::open_store(fieldglass::MemoryObjects::from_iter(objects.to_vec()))
            .expect("opens"),
    )
    .expect("answers");
    let mut failed = 0;
    for k in 0.. {
        let (fail, calls) = (
            Arc::new(AtomicUsize::new(usize::MAX)),
            Arc::new(AtomicUsize::new(0)),
        );
        let session = Session::open_store(FailsOneGet {
            objects: fieldglass::MemoryObjects::from_iter(objects.to_vec()),
            fail: Arc::clone(&fail),
            calls: Arc::clone(&calls),
        })
        .expect("opens");
        let before = calls.load(Ordering::Relaxed);
        fail.store(before + k, Ordering::Relaxed);
        let got = call(&session);
        if calls.load(Ordering::Relaxed) - before <= k {
            assert_eq!(got.as_ref().ok(), Some(&clean), "{what}: get {k}");
            break;
        }
        match got {
            Ok(seen) => panic!(
                "{what}: get {k} failed and it answered{}",
                if seen == clean {
                    " the same"
                } else {
                    " something else"
                }
            ),
            Err(err) => {
                assert!(
                    is(Failure::Io, &err),
                    "{what}: get {k}: {}: {}",
                    err.code(),
                    err.message()
                );
                failed += 1;
            }
        }
    }
    failed
}

/// A window planned over a slice whose `lon` holds values no longitude can,
/// so the plan is refused, naming the values it read for the refusal. A
/// failed read of `lon` there used to refuse without them.
#[cfg(feature = "zarr")]
#[test]
fn a_failed_read_of_a_coordinate_a_window_refusal_names_is_the_sources_error() {
    let plan = |session: &Session| -> Result<String, Error> {
        match session.plan_window(&fieldglass::WindowRequest::new(
            0,
            0,
            1,
            [-90.0, 90.0, -180.0, 180.0],
            fieldglass::Selection::new(),
        )) {
            Ok(plan) => Ok(format!("{plan:?}")),
            Err(e) if e.code() == "unsupported" => Ok(e.message()),
            Err(e) => Err(e),
        }
    };
    let objects = store_objects([1000.0, 2000.0]);
    let clean = plan(
        &Session::open_store(fieldglass::MemoryObjects::from_iter(objects.clone())).expect("opens"),
    )
    .expect("refuses as unsupported");
    assert!(clean.contains("1000"), "{clean}");
    let failed = every_failed_get_is_the_sources("lon past any degree", &objects, plan);
    assert!(failed > 0, "no failed get reached the plan");
}

/// The coordinate values of both axes of `t`, over a store fetched in full.
#[cfg(feature = "zarr")]
#[test]
fn a_failed_read_of_a_zarr_coordinate_is_the_sources_error() {
    let failed =
        every_failed_get_is_the_sources("axis values", &store_objects([30.0, 40.0]), |session| {
            Ok(format!(
                "{:?}\n{:?}",
                session.axis_values(0, 0)?,
                session.axis_values(0, 1)?
            ))
        });
    assert!(
        failed >= 2,
        "only {failed} failed gets reached a coordinate"
    );
}

/// Attaching a grid's CLAT and CLON to a session whose own file holds the
/// same halves reads the file's copies to compare them with. A failed read
/// of the session's own source there is that failure, not a half the file
/// does not have.
#[cfg(feature = "grib2")]
#[test]
fn a_failed_read_of_the_files_own_coordinates_fails_an_attach() {
    let own = include_bytes!("fixtures/icon_synthetic_two_members.grib2").to_vec();
    let attached = include_bytes!("fixtures/icon_synthetic_clat_clon.grib2").to_vec();
    let clean = Session::open(own.clone())
        .expect("opens")
        .attach_grid(attached.clone())
        .map(|a| format!("{a:?}"))
        .expect("attaches");
    let mut failed = 0;
    for &how in Failure::ALL {
        for k in 0.. {
            let source = Arc::new(FailsOne::new(own.clone(), usize::MAX, how));
            let mut session = Session::open_source(Arc::clone(&source)).expect("opens");
            let before = source.reads();
            source.arm(k);
            let got = session
                .attach_grid(attached.clone())
                .map(|a| format!("{a:?}"));
            if source.reads() - before <= k {
                assert_eq!(got.as_ref().ok(), Some(&clean), "{how:?} read {k}");
                break;
            }
            match got {
                Ok(seen) => panic!(
                    "{how:?} read {k} failed and it attached{}",
                    if seen == clean {
                        " the same"
                    } else {
                        " something else"
                    }
                ),
                Err(err) => {
                    assert!(
                        is(how, &err),
                        "{how:?} read {k}: {}: {}",
                        err.code(),
                        err.message()
                    );
                    failed += 1;
                }
            }
        }
    }
    assert!(failed >= 4, "only {failed} failed reads reached the attach");
}

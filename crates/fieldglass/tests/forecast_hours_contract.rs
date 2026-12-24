//! `MessageInfo.forecast_hours` keeps one contract in both GRIB editions
//! (#1684): the hours from the reference time to the start of what the
//! message describes, rounded to the nearest hour, 0 for a lead of 0 in any
//! unit that is not missing, and `None` where no number of hours is defined.
//!
//! Before 0.7.0 it was GRIB1's P1 in hours whatever the time range said, and
//! GRIB2's forecast time truncated toward zero with no hours for a lead of 0
//! months; the start was a second field, `offset_hours`, which is gone. Each
//! case reads a committed fixture, some restamped, through
//! [`Session::message`], the path every host takes.

// A build without one of these leaves out the tests that read it, and so
// leaves some helpers and fixtures here unused (#2394).
#![cfg_attr(
    not(all(feature = "grib1", feature = "grib2")),
    allow(dead_code, unused_imports)
)]
// Every test here reads a GRIB message, of either edition.
#![cfg(any(feature = "grib1", feature = "grib2"))]

use fieldglass::{MessageInfo, Session};

const GRIB1: &[u8] =
    include_bytes!("../../fieldglass-grib1/tests/fixtures/j_consecutive_latlon.grib1");
const GRIB2: &[u8] =
    include_bytes!("../../fieldglass-grib2/tests/fixtures/complex_regular_latlon.grib2");
/// A template 4.44 message whose forecast time is 70,000 minutes, 1166⅔
/// hours: the one committed fixture whose lead is not whole hours.
const GRIB2_70000_MIN: &[u8] =
    include_bytes!("../../fieldglass-grib2/tests/fixtures/constituent_4_44_four_octet_time.grib2");

/// DWD, whose Code Table 5 names code 13.
const CENTRE_DWD: u8 = 78;

fn message(bytes: Vec<u8>) -> MessageInfo {
    Session::open(bytes)
        .expect("opens")
        .message(0)
        .expect("message 0")
}

/// The GRIB1 fixture with PDS octets 5 (center) and 18-21 (unit, P1, P2,
/// time range) restamped. Section 0 is 8 octets, so PDS octet n sits at
/// 8 + n - 1.
fn grib1(centre: u8, unit: u8, p1: u8, p2: u8, time_range: u8) -> MessageInfo {
    let mut bytes = GRIB1.to_vec();
    bytes[8 + 5 - 1] = centre;
    bytes[8 + 18 - 1] = unit;
    bytes[8 + 19 - 1] = p1;
    bytes[8 + 20 - 1] = p2;
    bytes[8 + 21 - 1] = time_range;
    message(bytes)
}

/// The GRIB2 fixture, template 4.0, with its unit of time range (§4 octet
/// 18) and forecast time (octets 19-22) restamped.
fn grib2(unit: u8, forecast_time: u32) -> MessageInfo {
    let mut bytes = GRIB2.to_vec();
    let s4 = section_start(&bytes, 4);
    assert_eq!(
        (bytes[s4 + 7], bytes[s4 + 8]),
        (0, 0),
        "fixture precondition: template 4.0"
    );
    bytes[s4 + 17] = unit;
    bytes[s4 + 18..s4 + 22].copy_from_slice(&forecast_time.to_be_bytes());
    message(bytes)
}

/// The byte offset of GRIB2 section `number`, walking the section lengths
/// from the end of the 16-octet §0.
fn section_start(bytes: &[u8], number: u8) -> usize {
    let mut at = 16;
    loop {
        let len = u32::from_be_bytes(bytes[at..at + 4].try_into().unwrap()) as usize;
        if bytes[at + 4] == number {
            return at;
        }
        at += len;
    }
}

/// GRIB1: where the product starts, by its time-range indicator, as GRIB2
/// states it. An analysis is 0 whatever P1 holds, a period that starts
/// before the reference time is negative, and a code no Code Table 5 names
/// has no hours, since its P1 means what its producer says.
#[cfg(feature = "grib1")]
#[test]
fn grib1_forecast_hours_is_where_the_product_starts() {
    // (what, center, time range, P1, P2, forecast_hours)
    let cases = [
        ("unnamed 8", 98u8, 8u8, 6u8, 18u8, None),
        ("unnamed 200", 98, 200, 12, 0, None),
        ("WMO 123 with P2 = 0", 98, 123, 6, 0, None),
        ("WMO 1, an analysis", 98, 1, 6, 0, Some(0)),
        ("WMO 51, a climatological mean", 98, 51, 6, 0, Some(0)),
        ("WMO 4, a 0–6h accumulation", 98, 4, 0, 6, Some(0)),
        ("WMO 3, a 12–36h average", 98, 3, 12, 36, Some(12)),
        ("WMO 6, from −P1 to −P2", 98, 6, 18, 6, Some(-18)),
        ("WMO 7, from −P1 to +P2", 98, 7, 6, 18, Some(-6)),
        ("DWD 13, an analysis", CENTRE_DWD, 13, 6, 0, Some(0)),
        ("WMO 0, a forecast", 98, 0, 24, 0, Some(24)),
    ];
    for (what, centre, code, p1, p2, hours) in cases {
        let info = grib1(centre, 1, p1, p2, code);
        assert_eq!(info.forecast_hours, hours, "{what}");
    }
}

/// A calendar unit gives a defined answer in both editions: 0 at the
/// reference time, and `None` for any other lead, never a number of hours
/// made up for a month. The text keeps the producer's number and unit.
#[cfg(all(feature = "grib1", feature = "grib2"))]
#[test]
fn a_calendar_unit_is_zero_at_the_reference_time_and_none_elsewhere_in_both() {
    for unit in [3u8, 4, 5, 6, 7] {
        assert_eq!(grib1(98, unit, 0, 0, 0).forecast_hours, Some(0), "{unit}");
        assert_eq!(grib2(unit, 0).forecast_hours, Some(0), "{unit}");
        assert_eq!(grib1(98, unit, 6, 0, 0).forecast_hours, None, "{unit}");
        assert_eq!(grib2(unit, 6).forecast_hours, None, "{unit}");
    }
    assert_eq!(grib1(98, 3, 6, 0, 0).forecast.as_deref(), Some("+6 month"));
    assert_eq!(grib2(3, 6).forecast.as_deref(), Some("+6 month"));
    // The missing unit says nothing about what the number counts.
    assert_eq!(grib1(98, 255, 0, 0, 0).forecast_hours, None);
    assert_eq!(grib2(255, 0).forecast_hours, None);
}

/// Both editions round a sub-hour lead to the nearest hour, a half hour away
/// from zero: GRIB1's 15-minute and 30-minute units, GRIB2's minutes.
#[cfg(all(feature = "grib1", feature = "grib2"))]
#[test]
fn a_sub_hour_lead_rounds_the_same_in_both() {
    // (GRIB1 unit, P1, GRIB2 minutes, hours)
    for (unit1, p1, minutes, hours) in [
        (13u8, 1u8, 15u32, 0),
        (14, 1, 30, 1),
        (13, 6, 90, 2),
        (14, 3, 90, 2),
    ] {
        assert_eq!(
            grib1(98, unit1, p1, 0, 0).forecast_hours,
            Some(hours),
            "GRIB1 unit {unit1} P1 {p1}"
        );
        assert_eq!(
            grib2(0, minutes).forecast_hours,
            Some(hours),
            "GRIB2 {minutes} minutes"
        );
    }
    // The committed fixture as it is: 0.6 reported 1166.
    let info = message(GRIB2_70000_MIN.to_vec());
    assert_eq!(info.forecast.as_deref(), Some("+70000min"));
    assert_eq!(info.forecast_hours, Some(1_167));
}

/// Code Table 4.4 units of a fixed length, in seconds, for the oracle below.
fn table_4_4_seconds(unit: u64) -> Option<i64> {
    Some(match unit {
        0 => 60,
        1 => 3_600,
        2 => 86_400,
        10 => 3 * 3_600,
        11 => 6 * 3_600,
        12 => 12 * 3_600,
        13 => 1,
        _ => return None,
    })
}

/// Every committed GRIB2 fixture with an eccodes 2.34.1 snapshot: the
/// snapshot's `forecastTime` in its `indicatorOfUnitOfTimeRange`, rounded to
/// the nearest hour, is the message's `forecast_hours`. For a statistic, the
/// snapshot's `forecastTime` is the start of its interval, as Template 4.8
/// Note 2 defines it.
#[cfg(feature = "grib2")]
#[test]
fn grib2_forecast_hours_matches_the_eccodes_forecast_time() {
    let dir = "../fieldglass-grib2/tests/fixtures";
    let mut paths: Vec<_> = std::fs::read_dir(dir)
        .unwrap_or_else(|e| panic!("{dir} is the committed corpus: {e}"))
        .map(|e| e.expect("entry").path())
        .filter(|p| p.to_string_lossy().ends_with(".eccodes.ref.json"))
        .collect();
    paths.sort();
    let (mut compared, mut sub_hour) = (0usize, 0usize);
    for snapshot in paths {
        let name = snapshot.to_string_lossy();
        let grib = std::path::PathBuf::from(name.trim_end_matches(".eccodes.ref.json"));
        let Ok(bytes) = std::fs::read(&grib) else {
            continue;
        };
        let json: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&snapshot).expect("reads")).expect("JSON");
        let messages = json["messages"].as_array().expect("messages");
        let Ok(session) = Session::open(bytes) else {
            continue;
        };
        // A message of several fields is several entries; compare only where
        // entries and the snapshot's messages pair one to one.
        if usize::try_from(session.count()).ok() != Some(messages.len()) {
            continue;
        }
        for (index, keys) in messages.iter().enumerate() {
            let (Some(unit), Some(time)) = (
                keys["indicatorOfUnitOfTimeRange"].as_u64(),
                keys["forecastTime"].as_i64(),
            ) else {
                continue;
            };
            let Some(per) = table_4_4_seconds(unit) else {
                continue;
            };
            let seconds = time * per;
            let rounded = (seconds + seconds.signum() * 1_800) / 3_600;
            let info = session
                .message(u32::try_from(index).expect("fits"))
                .expect("message");
            assert_eq!(
                info.forecast_hours,
                Some(i32::try_from(rounded).expect("fits")),
                "{} message {index}: forecastTime {time} in unit {unit}",
                grib.display()
            );
            compared += 1;
            sub_hour += usize::from(seconds % 3_600 != 0);
        }
    }
    assert!(compared >= 60, "compared {compared} messages");
    assert!(sub_hour >= 1, "no sub-hour lead was compared");
}

/// `forecastHours` crosses the wire, `offsetHours` no longer does, and the
/// sub-center's number does.
#[cfg(feature = "grib1")]
#[test]
fn the_wire_carries_one_hours_number() {
    let info = grib1(98, 1, 6, 0, 1);
    let json = serde_json::to_value(&info).expect("serializes");
    assert_eq!(json["forecastHours"], 0);
    assert!(json.get("offsetHours").is_none(), "{json}");
    assert_eq!(json["subCentreCode"], 0);
    // A `MessageInfo` a 0.6 host kept, with `offsetHours` and without
    // `subCentreCode`, still reads.
    let mut old = json;
    let map = old.as_object_mut().expect("object");
    map.insert("offsetHours".into(), 0.into());
    map.remove("subCentreCode");
    let back: MessageInfo = serde_json::from_value(old).expect("reads");
    assert_eq!(back.sub_centre_code, None);
}

/// `lead_hours.grib1`, the conformance suite's fixture for the hours, is
/// what `tools/build_conformance_lead_time_fixture.py` writes: the GRIB1
/// fixture twice, restamped to an analysis at P1 6 and to the unnamed time
/// range 200 at P1 12. Its messages read as the suite records them.
#[cfg(feature = "grib1")]
#[test]
fn the_lead_hours_fixture_is_the_builders_output() {
    let restamp = |p1: u8, time_range: u8| {
        let mut bytes = GRIB1.to_vec();
        bytes[8 + 19 - 1] = p1;
        bytes[8 + 21 - 1] = time_range;
        bytes
    };
    let built = [restamp(6, 1), restamp(12, 200)].concat();
    let committed = include_bytes!("fixtures/lead_hours.grib1");
    assert_eq!(
        built, committed,
        "rerun tools/build_conformance_lead_time_fixture.py"
    );

    let session = Session::open(committed.to_vec()).expect("opens");
    assert_eq!(session.count(), 2);
    assert_eq!(
        session.message(0).expect("message 0").forecast_hours,
        Some(0)
    );
    assert_eq!(session.message(1).expect("message 1").forecast_hours, None);
}

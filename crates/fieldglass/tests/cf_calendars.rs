//! A CF time counted on the calendar its file names (#1033).
//!
//! `AxisValues::dates` and `Line::coordinate_dates` give each coordinate of a
//! time axis as a date on the axis's own calendar, so every host writes the
//! same date. The dates here are cftime's (`tools/cf_calendar_oracle.py`,
//! cftime 1.6.5); `fieldglass_core::cf::time` holds the full oracle table.

// A build without one of these leaves out the tests that read it, and so
// leaves some helpers and fixtures here unused (#2394).
#![cfg_attr(not(feature = "netcdf"), allow(dead_code, unused_imports))]

use fieldglass::Selection;
use fieldglass::{DecodeOptions, Session};

const NETCDF: &str = "../fieldglass-netcdf/tests/fixtures";

fn netcdf(name: &str) -> Session {
    Session::open(std::fs::read(format!("{NETCDF}/{name}")).expect(name)).expect("opens")
}

/// The position of a variable in `Session::variables`.
fn variable(session: &Session, name: &str) -> u32 {
    session
        .variables()
        .iter()
        .position(|v| v.name == name)
        .map(|i| i as u32)
        .unwrap_or_else(|| panic!("{name} is renderable"))
}

/// A Zarr v2 store with a `time(time)` of `values` and a `t(time, y, x)` over
/// it, `time` carrying the attributes given as JSON object members beside
/// its `_ARRAY_DIMENSIONS`.
fn zarr_time(attributes: &str, values: &[f64]) -> Session {
    let f64s = |v: &[f64]| v.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>();
    let array = |shape: String| {
        format!(
            r#"{{"zarr_format":2,"shape":{shape},"chunks":{shape},"dtype":"<f8","compressor":null,"fill_value":null,"order":"C","filters":null}}"#
        )
        .into_bytes()
    };
    let n = values.len();
    Session::open_store(fieldglass::MemoryObjects::from_iter(vec![
        (".zgroup".to_string(), br#"{"zarr_format":2}"#.to_vec()),
        ("time/.zarray".to_string(), array(format!("[{n}]"))),
        (
            "time/.zattrs".to_string(),
            format!(r#"{{"_ARRAY_DIMENSIONS":["time"],{attributes}}}"#).into_bytes(),
        ),
        ("time/0".to_string(), f64s(values)),
        ("t/.zarray".to_string(), array(format!("[{n},2,2]"))),
        (
            "t/.zattrs".to_string(),
            br#"{"_ARRAY_DIMENSIONS":["time","y","x"],"units":"K"}"#.to_vec(),
        ),
        ("t/0.0.0".to_string(), f64s(&vec![1.0; 4 * n])),
    ]))
    .expect("opens")
}

/// The dates of `t`'s time axis, from `axis_values` and from a line along it,
/// which must agree.
fn time_dates(session: &Session) -> Option<Vec<String>> {
    let t = variable(session, "t");
    let axis = session.axis_values(t, 0).expect("time");
    let line = session
        .decode_line(
            t,
            0,
            &first_steps(session, t, &[0]),
            &DecodeOptions::default(),
        )
        .expect("a line along time");
    assert_eq!(
        line.coordinate_dates, axis.dates,
        "the line and the axis agree"
    );
    axis.dates
}

/// Midnight on each day given.
fn midnights(days: &[&str]) -> Option<Vec<String>> {
    Some(days.iter().map(|d| format!("{d}T00:00:00")).collect())
}

/// `360 days since 2000-01-01` is 2001-01-01 on `360_day`, the acceptance
/// case of #1033, and never the Gregorian 2000-12-26. Each calendar's leap
/// rule shows at the end of February, in any letter case of its name.
#[cfg(feature = "netcdf")]
#[test]
fn a_time_is_dated_on_its_own_calendar() {
    let values = [0.0, 59.0, 360.0];
    let units = r#""units":"days since 2000-01-01""#;
    let cases: [(&str, [&str; 3]); 9] = [
        ("360_day", ["2000-01-01", "2000-02-30", "2001-01-01"]),
        ("noleap", ["2000-01-01", "2000-03-01", "2000-12-27"]),
        ("365_DAY", ["2000-01-01", "2000-03-01", "2000-12-27"]),
        ("all_leap", ["2000-01-01", "2000-02-29", "2000-12-26"]),
        ("julian", ["2000-01-01", "2000-02-29", "2000-12-26"]),
        ("standard", ["2000-01-01", "2000-02-29", "2000-12-26"]),
        ("Gregorian", ["2000-01-01", "2000-02-29", "2000-12-26"]),
        (
            "proleptic_gregorian",
            ["2000-01-01", "2000-02-29", "2000-12-26"],
        ),
        ("  ", ["2000-01-01", "2000-02-29", "2000-12-26"]),
    ];
    for (calendar, want) in cases {
        let session = zarr_time(&format!(r#"{units},"calendar":"{calendar}""#), &values);
        assert_eq!(time_dates(&session), midnights(&want), "{calendar:?}");
    }
    // No calendar at all is `standard`.
    let session = zarr_time(units, &values);
    assert_eq!(
        time_dates(&session),
        midnights(&["2000-01-01", "2000-02-29", "2000-12-26"])
    );
    // The leap rules part in 1900 and 2100: leap years on the Julian rule
    // only, which `all_leap` keeps too and `noleap` and `standard` do not.
    for (calendar, want) in [
        ("julian", ["1900-02-29", "2100-02-29"]),
        ("all_leap", ["1900-02-29", "2100-02-29"]),
        ("standard", ["1900-03-01", "2100-03-01"]),
        ("noleap", ["1900-03-01", "2100-03-01"]),
    ] {
        for (reference, day) in [("1900-02-28", want[0]), ("2100-02-28", want[1])] {
            let session = zarr_time(
                &format!(r#""units":"days since {reference}","calendar":"{calendar}""#),
                &[1.0],
            );
            assert_eq!(
                time_dates(&session),
                midnights(&[day]),
                "{calendar} {reference}"
            );
        }
    }

    // ERSST v5, a real `360_day` file, through its NetCDF reader.
    let ersst = netcdf("ersst_v5_187001_cdf1.nc");
    let sst = variable(&ersst, "sst");
    let time = ersst.axis_values(sst, 0).expect("time");
    assert_eq!(time.dates, midnights(&["1870-01-01"]));
    let json = serde_json::to_value(&time).expect("serializes");
    assert_eq!(json["dates"][0], "1870-01-01T00:00:00", "{json}");
    let line = ersst
        .decode_line(
            sst,
            0,
            &first_steps(&ersst, sst, &[0]),
            &DecodeOptions::default(),
        )
        .expect("a line along time");
    assert_eq!(line.coordinate_dates, time.dates);
    let json = serde_json::to_value(&line).expect("serializes");
    assert_eq!(json["coordinateDates"][0], "1870-01-01T00:00:00", "{json}");
    for dim in [1, 2, 3] {
        let axis = ersst.axis_values(sst, dim).expect("an axis");
        assert_eq!(axis.dates, None, "dim {dim}");
    }
}

/// The mixed calendar of `standard` is Julian before 1582-10-15, so
/// NCEP/NCAR's `-15769752 hours since 1800-01-01` is 0001-01-01 (#1574). On
/// `standard` CF makes negative years invalid, and year 0 marks a deprecated
/// climatology, so a time before year 1 has no date, as does one past year
/// 9999. One value with no date leaves the whole axis without
/// dates, so a host labels it with numbers from end to end (#1593).
#[test]
fn an_axis_is_dated_from_end_to_end_or_not_at_all() {
    let units = r#""units":"hours since 1800-01-01","calendar":"standard""#;
    let session = zarr_time(units, &[-15_769_752.0, 0.0, 1.5]);
    assert_eq!(
        time_dates(&session),
        Some(vec![
            "0001-01-01T00:00:00".to_string(),
            "1800-01-01T00:00:00".to_string(),
            "1800-01-01T01:30:00".to_string(),
        ])
    );
    for undated in [-15_769_752.0 - 24.0, 1e9] {
        let session = zarr_time(units, &[0.0, undated]);
        assert_eq!(time_dates(&session), None, "{undated}");
    }
}

/// A calendar CF names but Fieldglass does not count (`none`, `utc`, `tai`),
/// one a file names for itself, units that are no time, and a reference that
/// is no date of its calendar give no dates, and no note: the host shows the
/// number (#1033).
#[test]
fn a_calendar_not_counted_gives_no_dates() {
    for attributes in [
        r#""units":"days since 2000-01-01","calendar":"none""#,
        r#""units":"days since 2000-01-01","calendar":"utc""#,
        r#""units":"days since 2000-01-01","calendar":"tai""#,
        r#""units":"days since 2000-01-01","calendar":"126 kyr B.P.""#,
        r#""units":"days since 2001-02-29","calendar":"noleap""#,
        r#""units":"days since 2000-02-31","calendar":"360_day""#,
        r#""units":"days since 1582-10-10","calendar":"standard""#,
        r#""units":"days since 0000-01-01","calendar":"julian""#,
        r#""units":"days since whenever""#,
        r#""units":"m""#,
    ] {
        let session = zarr_time(attributes, &[0.0, 360.0]);
        assert_eq!(time_dates(&session), None, "{attributes}");
        let t = variable(&session, "t");
        let axis = session.axis_values(t, 0).expect("time");
        assert_eq!(axis.not_dated, None, "{attributes}");
    }
}

/// A calendar a file defines with `month_lengths` (CF 1.12 §4.4.5) is not
/// counted. With no `calendar` it used to read as `standard` and be dated on
/// the Gregorian calendar, and with a CF name beside it a host would date it
/// on that. Either way the time now gets no dates and says why (#1033).
#[test]
fn a_calendar_defined_by_month_lengths_is_not_dated_and_says_so() {
    let note =
        Some("not shown as a date: its calendar is one the file defines with month_lengths".into());
    let lengths = r#""month_lengths":[30,30,30,30,30,30,30,30,30,30,30,35]"#;
    for calendar in [
        "",
        r#","calendar":"126 kyr B.P.""#,
        r#","calendar":"noleap""#,
    ] {
        let session = zarr_time(
            &format!(r#""units":"days since 2000-01-01",{lengths}{calendar}"#),
            &[0.0, 360.0],
        );
        assert_eq!(time_dates(&session), None, "{calendar}");
        let t = variable(&session, "t");
        let axis = session.axis_values(t, 0).expect("time");
        assert_eq!(axis.not_dated, note, "{calendar}");
        let line = session
            .decode_line(
                t,
                0,
                &first_steps(&session, t, &[0]),
                &DecodeOptions::default(),
            )
            .expect("a line");
        assert_eq!(line.coordinate_not_dated, note, "{calendar}");
    }
    // On an axis that is no time it says nothing.
    let session = zarr_time(&format!(r#""units":"m",{lengths}"#), &[0.0, 1.0]);
    let t = variable(&session, "t");
    assert_eq!(session.axis_values(t, 0).expect("depth").not_dated, None);
}

/// A time that carries a note saying it is not a date has no dates beside
/// it: a numeric calendar (#1645), and a calendar of several strings
/// (#1570). The `noleap` NC_STRING calendar of #1549 is dated on `noleap`.
#[cfg(feature = "netcdf")]
#[test]
fn a_time_with_a_note_has_no_dates() {
    let numeric = netcdf("netcdf_numeric_calendar.nc");
    for name in ["t", "u", "v"] {
        let index = variable(&numeric, name);
        let time = numeric.axis_values(index, 0).expect("time");
        assert!(
            time.not_dated.is_some() || time.calendar_not_dated.is_some(),
            "{name}"
        );
        assert_eq!(time.dates, None, "{name}");
    }
    let lists = netcdf("netcdf4_string_lists.nc");
    let tas = variable(&lists, "tas");
    let time = lists.axis_values(tas, 0).expect("time");
    assert!(time.not_dated.is_some(), "{time:?}");
    assert_eq!(time.dates, None);

    let strings = netcdf("netcdf4_string_attributes.nc");
    let temperature = variable(&strings, "temperature");
    let time = strings.axis_values(temperature, 0).expect("time");
    assert_eq!(
        time.dates,
        midnights(&["2000-01-01", "2000-01-02", "2000-01-03"])
    );
}

/// Every axis of `variable` but the `drawn` ones held at its first step.
fn first_steps(session: &Session, variable: u32, drawn: &[u32]) -> Selection {
    let dims = &session.variables()[variable as usize].dims;
    Selection::from_indices(dims, drawn, &vec![0; dims.len()]).expect("one index per axis")
}

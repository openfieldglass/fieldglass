//! `Session::find_messages` and `Session::variable`: messages and variables
//! found by name, through the real readers (#1071).
//!
//! The filter follows `grib_ls -w`: `key=a/b` keeps a message whose key is
//! one of the values, `key!=a/b` one whose key is none of them, and a message
//! is kept when it meets every condition. The first test replays eccodes
//! 2.34.1 on `uv_mismatch.grib1`, a file where eccodes' `shortName`, `level`
//! and `step` and this crate's `abbreviation`, `level` and `forecast_hours`
//! agree, so its answers are an oracle for the matching rules.
//!
//! The ambiguities a name filter meets in real files (#1071, 2026-12-10) are
//! each a test below. The filter answers with every message it keeps, so a
//! caller sees them; the variable lookup refuses a name that could mean more
//! than one variable, with the candidates.

// A build without one of these leaves out the tests that read it, and so
// leaves some helpers and fixtures here unused (#2394).
#![cfg_attr(
    not(all(feature = "grib1", feature = "grib2", feature = "netcdf")),
    allow(dead_code, unused_imports)
)]

use fieldglass::{Error, KeyCondition, MessageFilter, Session, variable_named};

const UV1: &[u8] = include_bytes!("fixtures/uv_mismatch.grib1");
const UV2: &[u8] = include_bytes!("fixtures/uv_mismatch.grib2");
const MEMBERS: &[u8] = include_bytes!("fixtures/uv_members.grib2");
const LEAD_HOURS: &[u8] = include_bytes!("fixtures/lead_hours.grib1");
const DERIVED: &[u8] = include_bytes!("fixtures/uv_derived.grib2");
const MN2T3: &[u8] = include_bytes!("fixtures/ecmwf_ifs_0p25_mn2t3.grib2");
const MX2T3: &[u8] = include_bytes!("fixtures/ecmwf_ifs_0p25_mx2t3.grib2");
const DERIVED_MAX: &[u8] =
    include_bytes!("../../fieldglass-grib2/tests/fixtures/derived_max_4_12.grib2");
const PERCENTILE_MIN: &[u8] =
    include_bytes!("../../fieldglass-grib2/tests/fixtures/percentile_min_4_10.grib2");
const APCP: &[u8] = include_bytes!("fixtures/nbm_core_co_apcp.grib2");
const APCP_PROB: &[u8] = include_bytes!("fixtures/nbm_core_co_apcp_prob.grib2");
const TPG100: &[u8] = include_bytes!("fixtures/ecmwf_ifs_0p25_tpg100.grib2");
const MONTHLY_ANALYSES: &[u8] = include_bytes!("fixtures/monthly_mean_of_analyses.grib2");
const MONTHLY_ACCUMS: &[u8] = include_bytes!("fixtures/monthly_mean_of_6h_accums.grib2");
const SAME_NAME: &[u8] = include_bytes!("fixtures/netcdf4_same_name_in_groups.nc");
const GROUPED: &[u8] = include_bytes!("../../fieldglass-netcdf/tests/fixtures/netcdf4_grouped.nc");
const ERSST: &[u8] =
    include_bytes!("../../fieldglass-netcdf/tests/fixtures/ersst_v5_187001_cdf1.nc");

fn open(parts: &[&[u8]]) -> Session {
    Session::open(parts.concat()).expect("the fixture opens")
}

fn one_of(values: &[&str]) -> KeyCondition {
    KeyCondition::one_of(values.iter().copied())
}

fn none_of(values: &[&str]) -> KeyCondition {
    KeyCondition::none_of(values.iter().copied())
}

fn found(session: &Session, filter: &MessageFilter) -> Vec<u32> {
    session
        .find_messages(filter)
        .expect("a filter over messages")
}

/// The same where-clauses as `grib_ls -w` on the same file, with eccodes'
/// answers. eccodes counts from 1 and this from 0. Recorded with eccodes
/// 2.34.1:
///
/// ```text
/// $ grib_ls -p count,shortName,typeOfLevel,level,step uv_mismatch.grib1
/// 1  10u  heightAboveGround  10   0
/// 2  10v  heightAboveGround  10   0
/// 3  10v  isobaricInhPa      850  0
/// 4  10v  heightAboveGround  10   6
/// 5  10v  isobaricInhPa      850  6
/// 6  10v  surface            0    0
/// 7  10v  surface            5    0
/// 8  10v  unknown            0    0
/// $ grib_ls -w '<clause>' -p count uv_mismatch.grib1
/// ```
///
/// Messages 6 to 8 are at a surface, or a level type no table names, whose
/// GRIB1 level octets are not a level: eccodes still computes a `level` of 0
/// or 5 for them, and [`fieldglass::MessageInfo::level`] is `null`. No clause
/// below names 0 or 5, so the two agree on every one.
#[cfg(feature = "grib1")]
#[test]
fn a_filter_keeps_what_grib_ls_keeps() {
    let session = open(&[UV1]);
    let cases: [(&str, MessageFilter, &[u32]); 9] = [
        (
            "shortName=10v",
            MessageFilter::new().abbreviation(one_of(&["10v"])),
            &[2, 3, 4, 5, 6, 7, 8],
        ),
        (
            "shortName=10v,level=850",
            MessageFilter::new()
                .abbreviation(one_of(&["10v"]))
                .level(one_of(&["850"])),
            &[3, 5],
        ),
        (
            "shortName=10v,level=850/10",
            MessageFilter::new()
                .abbreviation(one_of(&["10v"]))
                .level(one_of(&["850", "10"])),
            &[2, 3, 4, 5],
        ),
        (
            "shortName!=10v",
            MessageFilter::new().abbreviation(none_of(&["10v"])),
            &[1],
        ),
        (
            "level!=850/10",
            MessageFilter::new().level(none_of(&["850", "10"])),
            &[6, 7, 8],
        ),
        (
            "shortName=10v,step=6",
            MessageFilter::new()
                .abbreviation(one_of(&["10v"]))
                .step(one_of(&["6"])),
            &[4, 5],
        ),
        (
            "level=850,step!=6",
            MessageFilter::new()
                .level(one_of(&["850"]))
                .step(none_of(&["6"])),
            &[3],
        ),
        (
            "shortName=10u/10v,level!=10",
            MessageFilter::new()
                .abbreviation(one_of(&["10u", "10v"]))
                .level(none_of(&["10"])),
            &[3, 5, 6, 7, 8],
        ),
        // No clause: every message, as `grib_ls` without `-w`.
        ("", MessageFilter::new(), &[1, 2, 3, 4, 5, 6, 7, 8]),
    ];
    for (clause, filter, eccodes) in cases {
        let from_one: Vec<u32> = eccodes.iter().map(|count| count - 1).collect();
        assert_eq!(found(&session, &filter), from_one, "-w {clause}");
    }
}

/// Every key, and each way a value is compared, on GRIB2: text exactly, a
/// number numerically, and `missing` as the key stated as `null`.
///
/// `typeOfLevel` and `level` as eccodes 2.34.1 reads them on the same file
/// (`grib_ls -p count,typeOfLevel,level uv_mismatch.grib2`, from 0 here):
///
/// ```text
/// 0 1 3 5 6   heightAboveGround  10     2 4   isobaricInhPa  850
/// 7 8         heightAboveGround  0.3, which eccodes rounds to 0
/// 9           surface 0          10    unknown (surface type 255), 0
/// 11          heightAboveGround, value coded missing, which eccodes reads as 0
/// 12 13       unknown (a layer from 10 m to the ground), 10
/// ```
#[cfg(feature = "grib2")]
#[test]
fn each_key_compares_text_numbers_and_missing() {
    let session = open(&[UV2]);
    // `level` in eccodes' units: hectopascals for an isobaric surface,
    // which GRIB2 states in pascals.
    let level = |values: &[&str]| found(&session, &MessageFilter::new().level(one_of(values)));
    assert_eq!(level(&["850"]), [2, 4]);
    assert_eq!(level(&["85000"]), [] as [u32; 0]);
    // A number is compared as a number: `10.0` and `1e1` are the level `10`,
    // and `0.30` the level `0.3`, which messages 7 and 8 write as 3 x 10^-1
    // and 30 x 10^-2.
    assert_eq!(level(&["10"]), [0, 1, 3, 5, 6, 12, 13]);
    assert_eq!(level(&["10.0"]), level(&["10"]));
    assert_eq!(level(&["1e1"]), level(&["10"]));
    assert_eq!(level(&["0.30"]), [7, 8]);
    // A ground surface that states 0 is at 0.
    assert_eq!(level(&["0"]), [9]);
    // `missing`: the message states no level, a surface coded missing (10)
    // or a value coded missing (11).
    assert_eq!(level(&["missing"]), [10, 11]);
    assert_eq!(level(&["MISSING"]), [10, 11]);
    assert_eq!(level(&["Missing"]), [10, 11]);

    let type_of_level = |values: &[&str]| {
        found(
            &session,
            &MessageFilter::new().type_of_level(one_of(values)),
        )
    };
    assert_eq!(type_of_level(&["isobaricInhPa"]), [2, 4]);
    assert_eq!(type_of_level(&["surface"]), [9]);
    assert_eq!(
        type_of_level(&["heightAboveGround"]),
        [0, 1, 3, 5, 6, 7, 8, 11]
    );
    // eccodes names no layer from a height to the ground, nor a surface
    // coded missing.
    assert_eq!(type_of_level(&["unknown"]), [10, 12, 13]);
    // Every message here has a surface to name.
    assert_eq!(type_of_level(&["missing"]), [] as [u32; 0]);

    let step = |values: &[&str]| found(&session, &MessageFilter::new().step(one_of(values)));
    assert_eq!(step(&["210"]), [3, 4]);
    assert_eq!(step(&["198", "210"]), [3, 4, 6]);
    assert_eq!(step(&["210.0"]), [3, 4]);
    assert_eq!(step(&["210h"]), [3, 4]);
    // Text is the forecast as a message list words it.
    assert_eq!(step(&["+198h"]), [6]);
    assert_eq!(step(&["missing"]), [] as [u32; 0]);

    let abbreviation =
        |values: &[&str]| found(&session, &MessageFilter::new().abbreviation(one_of(values)));
    assert_eq!(abbreviation(&["UGRD"]), [0, 7, 12]);
    // Exactly, case and all, as eccodes compares a string key.
    assert_eq!(abbreviation(&["ugrd"]), [] as [u32; 0]);
    assert_eq!(abbreviation(&["missing"]), [] as [u32; 0]);

    // Every condition at once, and a `noneOf` beside a `oneOf`.
    let all = MessageFilter::new()
        .abbreviation(one_of(&["VGRD"]))
        .type_of_level(one_of(&["heightAboveGround"]))
        .level(none_of(&["0.3"]))
        .step(one_of(&["204"]));
    // 11 states no height, so its level is not 0.3.
    assert_eq!(found(&session, &all), [1, 5, 11]);
}

/// A message that states no value for a key never equals a value: `oneOf`
/// does not keep it and `noneOf` does, as `grib_ls -w` treats a string key it
/// cannot get. The GRIB1 file's surface messages state no level.
#[cfg(feature = "grib1")]
#[test]
fn a_key_a_message_does_not_state_equals_nothing() {
    let session = open(&[UV1]);
    let none_of_ten = found(&session, &MessageFilter::new().level(none_of(&["10"])));
    assert_eq!(none_of_ten, [2, 4, 5, 6, 7]);
    let missing = found(&session, &MessageFilter::new().level(one_of(&["missing"])));
    assert_eq!(missing, [5, 6, 7]);
    let stated = found(&session, &MessageFilter::new().level(none_of(&["missing"])));
    assert_eq!(stated, [0, 1, 2, 3, 4]);
}

/// A step is stated by its hours, not its text. The second message of
/// `lead_hours.grib1` has a time range (200) Fieldglass describes but
/// cannot put hours on, so its step is missing even though it has text.
/// The text is not a step a filter takes (#2053).
#[cfg(feature = "grib1")]
#[test]
fn a_step_with_text_but_no_hours_is_missing() {
    let session = open(&[LEAD_HOURS]);
    let hours: Vec<Option<i32>> = (0..2)
        .map(|i| session.message(i).expect("a message").forecast_hours)
        .collect();
    assert_eq!(hours, [Some(0), None]);
    let missing = MessageFilter::new().step(one_of(&["missing"]));
    assert_eq!(found(&session, &missing), [1]);
    let stated = MessageFilter::new().step(none_of(&["missing"]));
    assert_eq!(found(&session, &stated), [0]);
    let text = MessageFilter::new().step(one_of(&["time range 200, P1 12h, P2 0h"]));
    let err = session.find_messages(&text).expect_err("display text");
    assert_eq!(err.code(), "invalid_option", "{err}");
}

/// RAP writes `WEASD:surface` under four step texts (#1071). The same shape
/// built from committed messages: temperature at 2 m as a 0–3h minimum and
/// maximum, a 0–6h maximum of an ensemble, and a 6–12h minimum of a
/// percentile. Name and level keep all four; the step tells them apart.
#[cfg(feature = "grib2")]
#[test]
fn one_name_and_level_under_four_step_texts_are_four_messages() {
    let session = open(&[MN2T3, MX2T3, DERIVED_MAX, PERCENTILE_MIN]);
    let texts: Vec<Option<String>> = (0..4)
        .map(|i| session.message(i).expect("a message").forecast)
        .collect();
    assert_eq!(
        texts,
        ["0–3h min", "0–3h max", "0–6h max", "6–12h min"].map(|t| Some(t.to_string()))
    );
    let name_and_level = MessageFilter::new()
        .abbreviation(one_of(&["TMP"]))
        .level(one_of(&["2"]));
    assert_eq!(found(&session, &name_and_level), [0, 1, 2, 3]);
    // A number is where each period ends, and `a-b` the period, as
    // `grib_ls -w` reads them on the same four messages (eccodes 2.34.1):
    //
    //   $ grib_ls -p shortName,startStep,endStep,step,stepRange four.grib2
    //   mn2t3  0  3   3   0-3
    //   mx2t3  0  3   3   0-3
    //   mx2t6  0  6   6   0-6
    //   mn2t6  6  12  12  6-12
    //   step=0: none   step=3: 1 2   step=6: 3   step=12: 4
    //   step=6/12: 3 4   step!=6: 1 2 4   stepRange=0-6: 3
    //
    // `step=0-6` keeps nothing in eccodes, whose `step` is a number; here
    // `a-b` is its `stepRange`.
    let step = |values: &[&str]| found(&session, &name_and_level.clone().step(one_of(values)));
    assert_eq!(step(&["0"]), [] as [u32; 0]);
    assert_eq!(step(&["3"]), [0, 1]);
    assert_eq!(step(&["6"]), [2]);
    assert_eq!(step(&["12"]), [3]);
    assert_eq!(step(&["6", "12"]), [2, 3]);
    assert_eq!(step(&["0-6"]), [2]);
    assert_eq!(step(&["0-3"]), [0, 1]);
    assert_eq!(step(&["6-12"]), [3]);
    assert_eq!(step(&["0-12", "3-6"]), [] as [u32; 0]);
    assert_eq!(
        found(&session, &name_and_level.clone().step(none_of(&["6"]))),
        [0, 1, 3]
    );
    // The step does not tell a minimum from a maximum over one period, and
    // the text a message list words that with is display wording, which a
    // filter does not compare (#2053): it is refused.
    for text in ["0–3h max", "0-3h max"] {
        let err = session
            .find_messages(&name_and_level.clone().step(one_of(&[text])))
            .expect_err("display text");
        assert_eq!(err.code(), "invalid_option", "{text}: {err}");
    }
}

/// An accumulation's step is where it ends, as `grib_ls -w` reads it: the
/// NBM's 0–1h precipitation and its probability at `1`, ECMWF's 12–36h
/// `tpg100` at `36` and not at `12`. Recorded with eccodes 2.34.1 on the three
/// messages concatenated:
///
/// ```text
/// $ grib_ls -p shortName,startStep,endStep,stepRange acc.grib2
/// tp      0   1   0-1
/// tp      0   1   0-1
/// tpg100  12  36  12-36
/// step=1: 1 2   step=0: none   step=36: 3   step=12: none
/// stepRange=0-1: 1 2   stepRange=12-36: 3   step!=1: 3   step=1/36: 1 2 3
/// ```
#[cfg(feature = "grib2")]
#[test]
fn an_accumulation_is_at_the_hour_it_ends() {
    let session = open(&[APCP, APCP_PROB, TPG100]);
    let step = |condition: KeyCondition| found(&session, &MessageFilter::new().step(condition));
    let cases: [(&str, KeyCondition, &[u32]); 8] = [
        ("step=1", one_of(&["1"]), &[1, 2]),
        ("step=0", one_of(&["0"]), &[]),
        ("step=36", one_of(&["36"]), &[3]),
        ("step=12", one_of(&["12"]), &[]),
        ("stepRange=0-1", one_of(&["0-1"]), &[1, 2]),
        ("stepRange=12-36", one_of(&["12-36"]), &[3]),
        ("step!=1", none_of(&["1"]), &[3]),
        ("step=1/36", one_of(&["1", "36"]), &[1, 2, 3]),
    ];
    for (clause, condition, eccodes) in cases {
        let from_one: Vec<u32> = eccodes.iter().map(|count| count - 1).collect();
        assert_eq!(step(condition), from_one, "-w {clause}");
    }
}

/// GRIB1's period is P1 to P2 of time-range indicators 2 to 5. Six messages
/// of `uv_mismatch.grib1` with PDS octets 19-21 rewritten, byte for byte what
/// `grib_set -s timeRangeIndicator=…,P1=…,P2=…` writes, and eccodes 2.34.1's
/// answers on them:
///
/// ```text
/// $ grib_ls -p timeRangeIndicator,P1,P2,startStep,endStep,stepRange g1.grib1
/// 4  0  6   0  6   0-6
/// 1  6  0   6  6   6
/// 3  6  12  6  12  6-12
/// 4  6  6   6  6   6
/// 2  0  12  0  12  0-12
/// 5  6  24  6  24  6-24
/// step=0: none   step=6: 1 2 4   step=12: 3 5   step=24: 6
/// stepRange=0-6: 1   stepRange=6-12: 3   stepRange=0-12: 5
/// stepRange=6-24: 6   step!=6: 3 5 6
/// ```
///
/// One difference, on purpose: an analysis (indicator 1) is at the
/// reference time whatever P1 holds (FM 92 Code Table 5), so the second
/// message is at `0` here, where eccodes puts it at P1.
#[cfg(feature = "grib1")]
#[test]
fn a_grib1_period_runs_from_p1_to_p2() {
    let session = Session::open(grib1_periods()).expect("the patched messages open");
    let step = |condition: KeyCondition| found(&session, &MessageFilter::new().step(condition));
    // `-0` is the number 0, at either end of a period too.
    assert_eq!(step(one_of(&["-0"])), step(one_of(&["0"])));
    assert_eq!(step(one_of(&["-0-6", "-0.0-12"])), [0, 4]);
    assert_eq!(
        step(one_of(&["0"])),
        [1],
        "the analysis, which eccodes puts at 6"
    );
    assert_eq!(step(one_of(&["6"])), [0, 3], "eccodes adds the analysis");
    assert_eq!(step(one_of(&["12"])), [2, 4]);
    assert_eq!(step(one_of(&["24"])), [5]);
    assert_eq!(step(one_of(&["0-6"])), [0]);
    assert_eq!(step(one_of(&["6-12"])), [2]);
    assert_eq!(step(one_of(&["0-12"])), [4]);
    assert_eq!(step(one_of(&["6-24"])), [5]);
    // A period that starts where it ends is written as one number.
    assert_eq!(step(one_of(&["6-6"])), [] as [u32; 0]);
    assert_eq!(step(none_of(&["6"])), [1, 2, 4, 5]);
}

/// A statistic over successive runs (Code Table 4.11 type 1) is at its
/// forecast time, and of two time ranges the one within a run (type 2) is
/// the period, as eccodes' `endStep` reads them. eccodes 2.34.1:
///
/// ```text
/// $ grib_ls -p stepType,startStep,endStep,step,stepRange <file>
/// monthly_mean_of_analyses.grib2   avgd   0  0  0  0
/// monthly_mean_of_6h_accums.grib2  accum  0  6  6  0-262800
/// ```
///
/// The first is a 720-hour mean of analyses at the reference time; the second
/// a month of 6-hour accumulations, whose `stepRange` eccodes writes from the
/// month (`0-262800`) while its `endStep` is 6. Here `0-6` is that period.
///
/// Two copies with section 4 rewritten, byte for byte what `grib_set` writes,
/// reach the two rules about units. With the mean's range made one within a
/// run and counted in months (`typeOfTimeIncrement=2,
/// indicatorOfUnitForTimeRange=3`), its end is 720 months on: eccodes counts
/// a month as 30 days and puts it at 518400; a month has no fixed length in
/// hours, so here it has no number. With the accumulations' forecast time
/// counted in months (`indicatorOfUnitOfTimeRange=3`), it is still 0, which
/// is no time in any unit, and eccodes and this both put the end at 6.
#[cfg(feature = "grib2")]
#[test]
fn a_statistic_over_runs_is_at_its_forecast_time() {
    let analyses = open(&[MONTHLY_ANALYSES]);
    let accums = open(&[MONTHLY_ACCUMS]);
    let step = |session: &Session, values: &[&str]| {
        found(session, &MessageFilter::new().step(one_of(values)))
    };
    assert_eq!(step(&analyses, &["0"]), [0]);
    assert_eq!(step(&analyses, &["720", "0-720"]), [] as [u32; 0]);
    assert_eq!(step(&accums, &["6"]), [0]);
    assert_eq!(step(&accums, &["0-6"]), [0]);
    assert_eq!(step(&accums, &["0"]), [] as [u32; 0]);

    // Section 4 starts at octet 127 in both files.
    let section_4 = 126;
    let rewrite = |bytes: &[u8], octets: &[(usize, u8, u8)]| {
        let mut bytes = bytes.to_vec();
        for &(octet, was, now) in octets {
            assert_eq!(bytes[section_4 + octet - 1], was, "octet {octet}");
            bytes[section_4 + octet - 1] = now;
        }
        Session::open(bytes).expect("the rewritten message opens")
    };
    let in_months = rewrite(MONTHLY_ANALYSES, &[(48, 1, 2), (49, 1, 3)]);
    for value in ["0", "720", "518400", "0-518400", "missing"] {
        assert_eq!(step(&in_months, &[value]), [] as [u32; 0], "step={value}");
    }
    let from_zero_months = rewrite(MONTHLY_ACCUMS, &[(18, 1, 3)]);
    assert_eq!(step(&from_zero_months, &["6"]), [0]);
}

/// Six messages of `uv_mismatch.grib1` with P1, P2 and the time-range
/// indicator (PDS octets 19-21) rewritten, as `a_grib1_period_runs_from_p1_to_p2`
/// describes: periods 0-6, an analysis, 6-12, 6-6, 0-12 and 6-24.
fn grib1_periods() -> Vec<u8> {
    let messages = grib1_messages(UV1);
    [
        (0, 0, 6, 4),
        (1, 6, 0, 1),
        (2, 6, 12, 3),
        (3, 6, 6, 4),
        (4, 0, 12, 2),
        (5, 6, 24, 5),
    ]
    .iter()
    .flat_map(|&(i, p1, p2, time_range)| {
        let mut message = messages[i].to_vec();
        // PDS octets 19, 20 and 21, after the 8-octet indicator section.
        message[8 + 18..8 + 21].copy_from_slice(&[p1, p2, time_range]);
        message
    })
    .collect()
}

/// The messages of a GRIB1 file, each by the length its indicator section
/// states (octets 5-7).
fn grib1_messages(bytes: &[u8]) -> Vec<&[u8]> {
    let mut messages = Vec::new();
    let mut rest = bytes;
    while !rest.is_empty() {
        let length = usize::from(rest[4]) << 16 | usize::from(rest[5]) << 8 | usize::from(rest[6]);
        let (message, after) = rest.split_at(length);
        messages.push(message);
        rest = after;
    }
    messages
}

/// RRFS writes `COLMD` four times under `anl`, once per aerosol (#1071), and
/// two members of an ensemble are the same shape: nothing a filter reads tells
/// them apart. Both are kept, never one of them.
#[cfg(feature = "grib2")]
#[test]
fn fields_a_filter_cannot_tell_apart_are_all_kept() {
    let session = open(&[MEMBERS]);
    let filter = MessageFilter::new()
        .abbreviation(one_of(&["VGRD"]))
        .level(one_of(&["2"]))
        .step(one_of(&["0"]));
    assert_eq!(found(&session, &filter), [1, 2]);
    let members: Vec<Option<u8>> = [1, 2]
        .iter()
        .map(|&i| session.message(i).expect("a message").ensemble_member)
        .collect();
    assert_eq!(members, [Some(1), Some(7)]);

    // An ensemble's member and its derived products (#1850) likewise.
    let session = open(&[DERIVED]);
    let at_analysis = MessageFilter::new()
        .abbreviation(one_of(&["VGRD"]))
        .level(one_of(&["2"]))
        .step(one_of(&["+0h"]));
    assert_eq!(found(&session, &at_analysis), [1, 2, 3, 4]);
}

/// An RRFS probability field has eight lines of one name and level (#1071).
/// The NBM's precipitation and its probability of exceeding a threshold are
/// the same: one name, level and step, two fields. Both are kept.
#[cfg(feature = "grib2")]
#[test]
fn a_field_and_its_probability_are_both_kept() {
    let session = open(&[APCP, APCP_PROB]);
    let filter = MessageFilter::new()
        .abbreviation(one_of(&["APCP"]))
        .type_of_level(one_of(&["surface"]))
        .step(one_of(&["1"]));
    assert_eq!(found(&session, &filter), [0, 1]);
    // They are two fields: their identities differ.
    let identity = |i| session.message(i).expect("a message").fingerprint;
    assert_ne!(identity(0), identity(1));
}

/// A condition with no values, or an empty one, is refused, as `grib_ls -w
/// level=` is: it could only ever keep nothing or everything.
#[cfg(feature = "grib1")]
#[test]
fn a_condition_with_nothing_to_compare_is_refused() {
    let session = open(&[UV1]);
    for filter in [
        MessageFilter::new().abbreviation(one_of(&[])),
        MessageFilter::new().level(none_of(&[])),
        MessageFilter::new().step(one_of(&["6", ""])),
        MessageFilter::new().type_of_level(none_of(&[""])),
    ] {
        let err = session.find_messages(&filter).expect_err("refused");
        assert_eq!(err.code(), "invalid_option", "{filter:?}: {err}");
    }
    // The refusal names the key.
    let err = session
        .find_messages(&MessageFilter::new().level(one_of(&[])))
        .expect_err("refused");
    assert!(err.to_string().contains("`level`"), "{err}");
}

/// A GRIB2 soil layer is compared by its bottom, as eccodes'
/// `template.4.horizontal.def` gives `level` for a layer whose two surfaces
/// are both soil, snow, sea ice or ocean levels (ECC-854). ECMWF open data
/// writes soil layers that way. Recorded with eccodes 2.34.1:
///
/// ```text
/// $ grib_ls -p typeOfLevel,level,topLevel,bottomLevel FILE
/// ecmwf_ifs_0p25_vsw_sol1.grib2   soilLayer  1  0  1
/// ecmwf_ifs_0p25_sot_sol3.grib2   soilLayer  3  2  3
/// level=0: none  level=1: vsw  level=2: none  level=3: sot
/// ```
#[cfg(feature = "grib2")]
#[test]
fn a_grib2_soil_layer_is_compared_by_its_bottom() {
    let session = open(&[
        include_bytes!("fixtures/ecmwf_ifs_0p25_vsw_sol1.grib2"),
        include_bytes!("fixtures/ecmwf_ifs_0p25_sot_sol3.grib2"),
    ]);
    let level = |l: &str| found(&session, &MessageFilter::new().level(one_of(&[l])));
    assert_eq!(level("0"), [] as [u32; 0]);
    assert_eq!(level("1"), [0]);
    assert_eq!(level("2"), [] as [u32; 0]);
    assert_eq!(level("3"), [1]);
    let soil = MessageFilter::new().type_of_level(one_of(&["soilLayer"]));
    assert_eq!(found(&session, &soil), [0, 1]);
}

/// A step that is neither hours, a number with a unit, a period nor
/// `missing` is refused, as a `level` that is not a number is (#2053); text
/// ending in a character of more than one byte is refused too, not a panic.
#[cfg(feature = "grib2")]
#[test]
fn a_step_that_names_no_step_is_refused() {
    let session = open(&[UV2]);
    for text in [
        "6hr",
        "6d",
        "NaN",
        "inf",
        "1é",
        "é",
        "€",
        "6日",
        "0-é",
        "é-6",
        "+204h max",
    ] {
        let err = session
            .find_messages(&MessageFilter::new().step(one_of(&[text])))
            .expect_err("not a step");
        assert_eq!(err.code(), "invalid_option", "{text}: {err}");
        assert!(err.to_string().contains("`step`"), "{text}: {err}");
    }
    for text in ["6", "0.5", "30m", "90s", "6h", "0-6", "15m-45m", "missing"] {
        session
            .find_messages(&MessageFilter::new().step(one_of(&[text])))
            .unwrap_or_else(|e| panic!("{text}: {e}"));
    }
}

/// A value its key never has is refused rather than keeping nothing: a
/// `level` that is not a number, which is how a surface was named before
/// `typeOfLevel` (#2053), and a `typeOfLevel` eccodes never gives, with the
/// name it is nearest to.
#[cfg(all(feature = "grib2", any(feature = "render", feature = "analysis")))]
#[test]
fn a_value_no_message_can_have_is_refused() {
    let session = open(&[UV2]);
    for text in ["Mean sea level", "NaN", "inf", "10 hPa", "mIssing"] {
        let err = session
            .find_messages(&MessageFilter::new().level(none_of(&["10", text])))
            .expect_err("not a number");
        assert_eq!(err.code(), "invalid_option", "{text}: {err}");
        assert!(err.to_string().contains("`typeOfLevel`"), "{err}");
    }
    let err = session
        .find_messages(&MessageFilter::new().type_of_level(one_of(&["surface", "isobaricInHpa"])))
        .expect_err("not a name eccodes gives");
    assert_eq!(err.code(), "invalid_option");
    assert!(
        err.to_string()
            .starts_with("unknown typeOfLevel \"isobaricInHpa\"; did you mean \"isobaricInhPa\"?"),
        "{err}"
    );
    // A name only one center's table gives is still a name, and so is
    // `missing`.
    for name in ["atmosphereSingleLayer", "synSat", "unknown", "missing"] {
        let filter = MessageFilter::new().type_of_level(one_of(&[name]));
        assert!(session.find_messages(&filter).is_ok(), "{name}");
    }
}

/// On the wire: camelCase keys, a condition of one key, and an unknown or
/// misspelt key refused rather than dropped, which would keep every message.
#[test]
fn the_filter_reads_from_json_strictly() {
    let filter: MessageFilter = serde_json::from_str(
        r#"{"abbreviation":{"oneOf":["10v"]},"typeOfLevel":{"oneOf":["surface"]},
            "level":{"noneOf":["10"]},"step":{"oneOf":["0"]}}"#,
    )
    .expect("a filter");
    assert_eq!(
        filter,
        MessageFilter::new()
            .abbreviation(one_of(&["10v"]))
            .type_of_level(one_of(&["surface"]))
            .level(none_of(&["10"]))
            .step(one_of(&["0"]))
    );
    assert_eq!(
        serde_json::from_str::<MessageFilter>("{}").expect("empty"),
        MessageFilter::new()
    );
    for refused in [
        r#"{"abreviation":{"oneOf":["10v"]}}"#,
        r#"{"abbreviation":{"oneof":["10v"]}}"#,
        r#"{"abbreviation":{"oneOf":["10v"],"noneOf":["10u"]}}"#,
        r#"{"abbreviation":["10v"]}"#,
        r#"{"abbreviation":{"oneOf":[10]}}"#,
        // The keys 0.7.0 renamed (#2053).
        r#"{"shortName":{"oneOf":["10v"]}}"#,
        r#"{"levelType":{"oneOf":["Isobaric surface (Pa)"]}}"#,
    ] {
        assert!(
            serde_json::from_str::<MessageFilter>(refused).is_err(),
            "{refused} should be refused"
        );
    }
}

/// Each lookup belongs to one addressing mode, and the other one is refused
/// with the call to make instead.
#[cfg(all(feature = "grib1", feature = "netcdf"))]
#[test]
fn each_lookup_refuses_the_other_addressing() {
    let messages = open(&[UV1]);
    let err = messages.variable("10v").expect_err("a message stream");
    assert_eq!(err.code(), "wrong_addressing");
    assert!(err.to_string().contains("find_messages"), "{err}");

    let variables = Session::open(ERSST.to_vec()).expect("opens");
    let err = variables
        .find_messages(&MessageFilter::new())
        .expect_err("a variable dataset");
    assert_eq!(err.code(), "wrong_addressing");
    assert!(err.to_string().contains("`variable`"), "{err}");
}

/// Two variables of one name in two groups (#1071): the end of the name could
/// mean either, so it is refused with both, and each is found by its whole
/// name. A root variable whose whole name is also the end of a nested one's
/// is found by it.
#[cfg(feature = "netcdf")]
#[test]
fn a_name_in_two_groups_is_refused_with_both() {
    let session = Session::open(SAME_NAME.to_vec()).expect("opens");
    let names: Vec<String> = session.variables().into_iter().map(|v| v.name).collect();
    assert_eq!(
        names,
        ["analysis/t2m", "forecast/msl", "forecast/t2m", "msl"]
    );

    let err = session.variable("t2m").expect_err("ambiguous");
    assert_eq!(err.code(), "ambiguous_variable");
    let Error::AmbiguousVariable {
        variable,
        candidates,
        ..
    } = &err
    else {
        panic!("expected ambiguous_variable, got {err:?}");
    };
    assert_eq!(variable, "t2m");
    assert_eq!(candidates, &["analysis/t2m", "forecast/t2m"]);
    assert!(err.help().is_some());
    // Each candidate is a name that finds its variable.
    for candidate in candidates {
        assert_eq!(
            &session.variable(candidate).expect("whole name").name,
            candidate
        );
    }
    // A leading `/` is the root: a whole path from it finds its variable,
    // and a name from it is never the end of a longer path.
    assert_eq!(
        session.variable("/forecast/t2m").expect("found").name,
        "forecast/t2m"
    );
    assert_eq!(session.variable("/msl").expect("at the root").name, "msl");
    let rooted = session.variable("/t2m").expect_err("no t2m at the root");
    assert_eq!(rooted.code(), "no_such_variable");
    assert_eq!(
        session.variable("/forecast/msl").expect("found").name,
        "forecast/msl"
    );
    assert_eq!(
        session.variable("/msl/x").expect_err("nothing").code(),
        "no_such_variable"
    );

    // `msl` is the root variable's whole name and the end of `forecast/msl`.
    assert_eq!(session.variable("msl").expect("whole name").name, "msl");
    assert_eq!(session.variable("forecast/msl").expect("found").index, 1);

    // On the wire, the candidates are data a host can offer.
    let wire = serde_json::to_value(&err).expect("serializes");
    assert_eq!(
        wire,
        serde_json::json!({
            "code": "ambiguous_variable",
            "variable": "t2m",
            "candidates": ["analysis/t2m", "forecast/t2m"],
        })
    );
}

/// The end of a nested name finds the one variable it ends: its last part or
/// any trailing run of its parts, compared part by part and exactly.
#[cfg(feature = "netcdf")]
#[test]
fn the_end_of_a_name_finds_the_one_variable_it_ends() {
    let session = Session::open(GROUPED.to_vec()).expect("opens");
    let found = |name: &str| session.variable(name).map(|v| v.name);
    assert_eq!(found("qa_value").as_deref(), Ok("PRODUCT/qa_value"));
    assert_eq!(
        found("surface_altitude").as_deref(),
        Ok("PRODUCT/SUPPORT_DATA/surface_altitude")
    );
    assert_eq!(
        found("SUPPORT_DATA/surface_altitude").as_deref(),
        Ok("PRODUCT/SUPPORT_DATA/surface_altitude")
    );
    // Part by part: `altitude` is not a part of `surface_altitude`.
    for absent in [
        "altitude", "ALTITUDE", "Qa_value", "PRODUCT", "", "/", "time",
    ] {
        let err = session.variable(absent).expect_err(absent);
        assert_eq!(err.code(), "no_such_variable", "{absent:?}");
        let Error::NoSuchVariable { variable, .. } = &err else {
            panic!("{err:?}");
        };
        assert_eq!(variable, absent);
    }
}

/// `variable(v.name)` is `v`, for every variable of every array fixture here:
/// a whole name always finds its variable.
#[cfg(feature = "netcdf")]
#[test]
fn every_variable_is_found_by_its_own_name() {
    for bytes in [SAME_NAME, GROUPED, ERSST] {
        let session = Session::open(bytes.to_vec()).expect("opens");
        let variables = session.variables();
        assert!(!variables.is_empty());
        for v in &variables {
            assert_eq!(&session.variable(&v.name).expect("its own name"), v);
            assert_eq!(
                &variable_named(&variables, &[], &v.name).expect("its own name"),
                v
            );
        }
    }
}

/// The filter reads each message once and compares a handful of strings, so a
/// stream of thousands of messages is filtered in time linear in its length.
///
/// Timed as a scaling: a stream eight times as long is filtered in under 24
/// times the time. A quadratic scan is 64.
#[cfg(feature = "grib1")]
#[test]
fn a_long_stream_is_filtered_in_linear_time() {
    let filter = MessageFilter::new()
        .abbreviation(one_of(&["10v"]))
        .level(one_of(&["850", "10"]));
    let (small, big) = (
        Session::open(UV1.repeat(250)).expect("opens"),
        Session::open(UV1.repeat(2_000)).expect("opens"),
    );
    assert_eq!(found(&small, &filter).len(), 4 * 250);
    assert_eq!(found(&big, &filter).len(), 4 * 2_000);
    let (small, big) = alternating(9, 36, || found(&small, &filter), || found(&big, &filter));
    assert_scales_linearly("a stream of messages", 8, small, big);
}

/// The least of `runs` timings each of `small` and `big`, taken alternately
/// (small, big, small, big, ...), so a burst of load on the machine falls on
/// both sides and not on one. The least is the run a busy runner, or a
/// coverage build, disturbed least.
/// If the least big run so far, after the second round or any later one, is
/// already over `give_up` times the least small run (taken as at least 2 ms),
/// the rounds stop there:
/// the caller's assertion fails on those timings at once, instead of the
/// remaining rounds running a regression that takes minutes each, which under
/// a slow coverage job would end in the job's timeout and not in the
/// assertion.
fn alternating<S, B>(
    runs: u32,
    give_up: u32,
    mut small: impl FnMut() -> S,
    mut big: impl FnMut() -> B,
) -> (std::time::Duration, std::time::Duration) {
    use std::time::{Duration, Instant};
    let (mut least_small, mut least_big) = (Duration::MAX, Duration::MAX);
    for round in 1..=runs {
        let start = Instant::now();
        std::hint::black_box(small());
        least_small = least_small.min(start.elapsed());
        let start = Instant::now();
        std::hint::black_box(big());
        least_big = least_big.min(start.elapsed());
        if round >= 2 && least_big > least_small.max(Duration::from_millis(2)) * give_up {
            break;
        }
    }
    (least_small, least_big)
}

/// Work on `k` times the input must not cost much more than `k` times the
/// time: a linear cost gives a ratio near `k` and a quadratic one near
/// `k * k`, so the ceiling is three times `k`. The ratio is of two timings
/// from this run on this machine, so a slow or instrumented runner moves
/// both. The 2 ms floor on the small timing keeps a case too quick to measure
/// from making the ratio noise; the failure message prints the ceiling that
/// was used.
#[track_caller]
fn assert_scales_linearly(
    what: &str,
    k: u32,
    small: std::time::Duration,
    big: std::time::Duration,
) {
    let ceiling = small.max(std::time::Duration::from_millis(2)) * (3 * k);
    println!(
        "margin {}: {:.2}",
        what,
        ceiling.as_secs_f64() / big.as_secs_f64()
    );
    assert!(
        big <= ceiling,
        "{what}: {k}x the input took {big:?} against {small:?} for the first, over the \
         {ceiling:?} that three times a linear cost allows"
    );
}

/// A long list of values costs each message a lookup, not a pass over the
/// list (#1071 review: a million values over 16,000 messages took 78 s). Here
/// 16,200 messages, most with a period, against 600,000 values on each of two
/// keys; for the step, a third each hours, minutes and periods. Testing every value against
/// every message is billions of comparisons, tens of seconds in a debug build
/// for any one of the three kinds; looked up in sets it is about two seconds
/// here, most of it reading the values.
#[cfg(feature = "grib1")]
#[test]
fn a_long_list_of_values_is_looked_up_not_scanned() {
    let copies = 2_700;
    let session = Session::open(grib1_periods().repeat(copies)).expect("opens");
    // A filter on level and step with `values` of each. Whatever the count,
    // it keeps level 850 and a step other than 6.
    let filter = |values: usize| {
        let many = |extra: &str| -> Vec<String> {
            (0..values)
                .map(|i| match i % 3 {
                    0 => format!("{i}.5"),
                    1 => format!("{i}m"),
                    _ => format!("{}-{}", i + 100, i + 101),
                })
                .chain([extra.to_string()])
                .collect()
        };
        // A level is a number or `missing` (#2053), so its list is numbers alone.
        let levels = (0..values)
            .map(|i| format!("{i}.5"))
            .chain(["850.0".to_string()]);
        MessageFilter::new()
            .level(KeyCondition::one_of(levels))
            .step(KeyCondition::none_of(many("6")))
    };
    let (short, long) = (filter(1), filter(600_000));
    let kept = found(&session, &long);
    // Level 850 and a step other than 6: the 6-12h and 0-12h periods, the
    // third and fifth message of each copy.
    assert_eq!(kept.len(), 2 * copies);
    assert!(
        kept.iter().all(|i| i % 6 == 2 || i % 6 == 4),
        "{:?}",
        &kept[..4]
    );
    assert_eq!(found(&session, &short), kept);
    // Timed against the same session and the same two keys with one value
    // each, in the same run, alternately, five runs each, the least of each, so a
    // burst of load falls on both and a slow or instrumented runner moves
    // both. The 600,000 values are read once into sets, which costs a few times the
    // 16,200 messages' own filtering; a scan of them per message is
    // thousands of times it.
    let (cheap, dear) = alternating(5, 60, || found(&session, &short), || found(&session, &long));
    println!("long list {dear:?}, short list {cheap:?}");
    let ceiling = cheap.max(std::time::Duration::from_millis(2)) * 40;
    println!(
        "margin long list: {:.2}",
        ceiling.as_secs_f64() / dear.as_secs_f64()
    );
    assert!(
        dear <= ceiling,
        "a list of 600,000 values took {dear:?}, over the {ceiling:?} that 40 times the \
         {cheap:?} for one value each (at least 2 ms) allows"
    );
}

const FILTER1: &[u8] = include_bytes!("fixtures/message_filter.grib1");
const FILTER2: &[u8] = include_bytes!("fixtures/message_filter.grib2");
const FILTER_ORACLE: &str = include_str!("fixtures/message_filter.eccodes.ref.json");

/// A `grib_ls -w` clause as a filter: `key=a/b` and `key!=a/b`, joined by
/// `,`, with eccodes' `stepRange` read by `step`.
fn clause(text: &str) -> MessageFilter {
    let mut filter = MessageFilter::new();
    for part in text.split(',') {
        let (key, values, negated) = match part.split_once("!=") {
            Some((key, values)) => (key, values, true),
            None => {
                let (key, values) = part.split_once('=').expect("key=value");
                (key, values, false)
            }
        };
        let values: Vec<&str> = values.split('/').collect();
        let condition = if negated {
            none_of(&values)
        } else {
            one_of(&values)
        };
        filter = match key {
            "typeOfLevel" => filter.type_of_level(condition),
            "level" => filter.level(condition),
            "step" | "stepRange" => filter.step(condition),
            other => panic!("no clause key {other}"),
        };
    }
    filter
}

/// `level`, `typeOfLevel` and a sub-hour `step` keep what `grib_ls -w` keeps
/// on the fixtures built for them (#2053), except where eccodes 2.34.1
/// rounds, or reads a key it cannot get as 0; each such clause is listed with
/// what this keeps and why. The answers are eccodes', recorded by
/// `tools/build_message_filter_fixtures.py` in
/// `message_filter.eccodes.ref.json`; the messages are listed in its
/// docstring and in the fixtures' `NOTICE.md`.
#[cfg(all(feature = "grib1", feature = "grib2"))]
#[test]
fn level_type_of_level_and_step_keep_what_grib_ls_keeps() {
    let oracle: serde_json::Value = serde_json::from_str(FILTER_ORACLE).expect("the oracle reads");
    // (edition, clause, what this keeps, why it differs from eccodes)
    let divergences: &[(&str, &str, &[u32], &str)] = &[
        (
            "grib2",
            "step=0.5",
            &[1],
            "a number is hours, so 0.5 is 30 minutes",
        ),
        (
            "grib2",
            "step=30",
            &[],
            "a number is hours; eccodes reads it in the message's unit",
        ),
        (
            "grib2",
            "level=10",
            &[],
            "1050 Pa is 10.5 hPa; eccodes truncates it to 10",
        ),
        ("grib2", "level=10.5", &[6], "1050 Pa is 10.5 hPa"),
        (
            "grib2",
            "level=0.995",
            &[7],
            "9950 x 10^-4 is 0.995; eccodes divides by 10 four times",
        ),
        (
            "grib2",
            "level=1",
            &[],
            "the sigma level is 0.995; eccodes rounds it to 1",
        ),
        (
            "grib2",
            "level=0",
            &[],
            "0-3, 11, 12 and 14 state no value, which eccodes reads as 0; 9's is 0.1, which \
             eccodes rounds to 0",
        ),
        (
            "grib1",
            "step=0",
            &[3, 4, 5, 6, 7, 8, 9],
            "0 and 1 are 30 minutes out; eccodes cannot read them in hours and reads 0",
        ),
        (
            "grib1",
            "step=30m",
            &[0, 1],
            "P1 30 in minutes, and 2 in quarter hours, are 30 minutes",
        ),
        ("grib1", "step=60m", &[2], "P1 60 in minutes is 60 minutes"),
        (
            "grib1",
            "level=0",
            &[3, 9],
            "a ground surface's octets are not a level (FM 92 Code Table 3); eccodes reads them",
        ),
    ];
    let mut compared = 0;
    for (edition, bytes) in [("grib2", FILTER2), ("grib1", FILTER1)] {
        let session = open(&[bytes]);
        let kept = oracle[edition]["kept"].as_object().expect("clauses");
        assert!(!kept.is_empty());
        for (text, eccodes) in kept {
            let eccodes: Vec<u32> = eccodes
                .as_array()
                .expect("indices")
                .iter()
                .map(|i| u32::try_from(i.as_u64().expect("an index")).expect("small"))
                .collect();
            let ours = found(&session, &clause(text));
            match divergences
                .iter()
                .find(|(e, c, _, _)| *e == edition && c == text)
            {
                Some((_, _, expected, why)) => {
                    assert_eq!(ours, *expected, "{edition} -w {text}: {why}");
                    assert_ne!(
                        ours, eccodes,
                        "{edition} -w {text} no longer differs: {why}"
                    );
                }
                None => assert_eq!(ours, eccodes, "{edition} -w {text}"),
            }
            compared += 1;
        }
    }
    // Every listed divergence is a clause the oracle holds.
    assert_eq!(compared, 31 + 18);
    for (edition, text, _, _) in divergences {
        assert!(
            oracle[edition]["kept"].get(text).is_some(),
            "{edition} {text}"
        );
    }
}

/// A sub-hour lead is compared exactly: `step=1` keeps the 60-minute
/// message and not the 30- and 45-minute ones, which round to an hour in
/// `forecast_hours`, and `step=0` does not keep a 15-minute one (#2053).
#[cfg(all(feature = "grib1", feature = "grib2"))]
#[test]
fn a_sub_hour_lead_is_not_rounded() {
    let session = open(&[FILTER2]);
    let hours: Vec<Option<i32>> = (0..4)
        .map(|i| session.message(i).expect("a message").forecast_hours)
        .collect();
    assert_eq!(hours, [Some(0), Some(1), Some(1), Some(1)]);
    let step = |values: &[&str]| found(&session, &MessageFilter::new().step(one_of(values)));
    assert_eq!(step(&["1"]), [3]);
    assert_eq!(step(&["0.25", "0.75"]), [0, 2, 14]);
    assert_eq!(step(&["900s"]), [0]);
    assert_eq!(step(&["0.25-0.75"]), [14]);
    let grib1 = open(&[FILTER1]);
    let step = |values: &[&str]| found(&grib1, &MessageFilter::new().step(one_of(values)));
    assert_eq!(step(&["0.5"]), [0, 1]);
    assert_eq!(step(&["1"]), [2]);
}

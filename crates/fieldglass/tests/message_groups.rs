//! A GRIB file's messages grouped into hypercubes, through
//! `Session::message_groups` (#2292).
//!
//! The GFS fixture is real NCEP output (`tools/build_message_groups_fixtures.py`,
//! `tests/fixtures/NOTICE.md`); the rest patch one code at a time into a real
//! message, so each code the rule compares has a case that tells two messages
//! apart by it alone. cfgrib 0.9.15.1 over eccodes 2.50.2 splits the GFS
//! fixture the same way except where eccodes' names differ from the WMO codes,
//! which the module documentation of `session/groups.rs` and the PR record.
//!
//! An integration test because it reads files under `tests/fixtures`, which
//! the published crate leaves out.
#![cfg(all(feature = "grib1", feature = "grib2", feature = "netcdf"))]

use std::collections::BTreeSet;

use fieldglass::{GroupDimensionKind, MessageGroup, Session};

const GFS: &[u8] = include_bytes!("fixtures/gfs_1p00_groups.grib2");
const TWO_GRIDS: &[u8] = include_bytes!("fixtures/two_grids_groups.grib2");
const NBM_PROBABILITY: &[u8] = include_bytes!("fixtures/nbm_core_co_apcp_prob.grib2");
const NBM_ACCUMULATION: &[u8] = include_bytes!("fixtures/nbm_core_co_apcp.grib2");
const GEFS_MEMBER: &[u8] = include_bytes!("fixtures/gefs_p01_0p50_icetk.grib2");
const ECMWF_MEAN: &[u8] = include_bytes!("fixtures/ecmwf_ifs_0p25_em_ws250.grib2");
const ECMWF_SPREAD: &[u8] = include_bytes!("fixtures/ecmwf_ifs_0p25_es_ws250.grib2");
const ECMWF_MX2T3: &[u8] = include_bytes!("fixtures/ecmwf_ifs_0p25_mx2t3.grib2");
const ECMWF_PF_RUNOFF: &[u8] = include_bytes!("fixtures/ecmwf_ifs_0p25_pf_ro_48.grib2");
const ECMWF_MEMBERS: &[u8] =
    include_bytes!("../../fieldglass-grib1/tests/fixtures/ensemble_member_ecmwf.grib1");
const NCEP_MEMBERS: &[u8] =
    include_bytes!("../../fieldglass-grib1/tests/fixtures/ensemble_member_ncep.grib1");
const GRIB1_BASE: &[u8] =
    include_bytes!("../../fieldglass-grib1/tests/fixtures/j_consecutive_latlon.grib1");
const MESSAGE_FILTER1: &[u8] = include_bytes!("fixtures/message_filter.grib1");
const UV_FRAMES: &[u8] = include_bytes!("fixtures/uv_frames.grib2");
const NETCDF: &[u8] =
    include_bytes!("../../fieldglass-netcdf/tests/fixtures/ersst_v5_187001_cdf1.nc");

// ---- helpers ---------------------------------------------------------------

fn grouped(bytes: Vec<u8>) -> Vec<MessageGroup> {
    Session::open(bytes)
        .expect("the file opens")
        .message_groups()
        .expect("a file of messages")
}

/// Each group's messages, in the order of its cells.
fn members(groups: &[MessageGroup]) -> Vec<Vec<u32>> {
    groups
        .iter()
        .map(|g| g.cells.iter().map(|c| c.message).collect())
        .collect()
}

/// The messages of a file, each as its bytes.
fn split(mut bytes: &[u8]) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    while bytes.len() >= 8 {
        assert_eq!(&bytes[..4], b"GRIB");
        let length = match bytes[7] {
            1 => usize::from(bytes[4]) << 16 | usize::from(bytes[5]) << 8 | usize::from(bytes[6]),
            _ => usize::try_from(u64::from_be_bytes(
                bytes[8..16].try_into().expect("8 bytes"),
            ))
            .expect("a length"),
        };
        out.push(bytes[..length].to_vec());
        bytes = &bytes[length..];
    }
    out
}

/// Where GRIB2 section `number` of `message` starts (section 0 at 0).
fn section(message: &[u8], number: u8) -> usize {
    if number == 0 {
        return 0;
    }
    let mut at = 16;
    while &message[at..at + 4] != b"7777" {
        if message[at + 4] == number {
            return at;
        }
        at += usize::try_from(u32::from_be_bytes(
            message[at..at + 4].try_into().expect("4 bytes"),
        ))
        .expect("a section length");
    }
    panic!("no section {number}");
}

/// Writes `value` big-endian over `width` bytes at GRIB2 section `number`'s
/// octet `octet` (counted from 1, as the WMO tables count).
fn set2(message: &mut [u8], number: u8, octet: usize, width: usize, value: u64) {
    let at = section(message, number) + octet - 1;
    message[at..at + width].copy_from_slice(&value.to_be_bytes()[8 - width..]);
}

/// Writes `value` big-endian over `width` bytes at GRIB1 PDS octet `octet`.
fn set1(message: &mut [u8], octet: usize, width: usize, value: u64) {
    let at = 8 + octet - 1;
    message[at..at + width].copy_from_slice(&value.to_be_bytes()[8 - width..]);
}

/// Writes `value` at GRIB1 GDS octet `octet`; the GDS follows the PDS.
fn set1_gds(message: &mut [u8], octet: usize, value: u8) {
    let pds =
        usize::from(message[8]) << 16 | usize::from(message[9]) << 8 | usize::from(message[10]);
    message[8 + pds + octet - 1] = value;
}

fn file(messages: &[Vec<u8>]) -> Vec<u8> {
    messages.concat()
}

fn dimension_kinds(group: &MessageGroup) -> Vec<GroupDimensionKind> {
    group.dimensions.iter().map(|d| d.kind).collect()
}

fn labels(group: &MessageGroup, kind: GroupDimensionKind) -> Vec<String> {
    group
        .dimensions
        .iter()
        .chain(&group.fixed)
        .find(|d| d.kind == kind)
        .map(|d| d.values.iter().map(|v| v.label.clone()).collect())
        .unwrap_or_default()
}

fn numbers(group: &MessageGroup, kind: GroupDimensionKind) -> Vec<Option<f64>> {
    group
        .dimensions
        .iter()
        .chain(&group.fixed)
        .find(|d| d.kind == kind)
        .map(|d| d.values.iter().map(|v| v.number).collect())
        .unwrap_or_default()
}

/// Every message is in exactly one group, and no two groups share an id.
fn assert_partition(groups: &[MessageGroup], count: u32) {
    let mut seen = BTreeSet::new();
    for group in groups {
        assert!(!group.cells.is_empty(), "{group:?}");
        for cell in &group.cells {
            assert!(seen.insert(cell.message), "message {} twice", cell.message);
            assert_eq!(cell.at.len(), group.dimensions.len(), "{group:?}");
            for (at, dimension) in cell.at.iter().zip(&group.dimensions) {
                assert!((*at as usize) < dimension.values.len(), "{group:?}");
            }
        }
        for dimension in &group.dimensions {
            assert!(dimension.values.len() > 1, "{group:?}");
        }
        for dimension in &group.fixed {
            assert_eq!(dimension.values.len(), 1, "{group:?}");
        }
        let cells: Vec<_> = group.cells.iter().map(|c| c.at.clone()).collect();
        let mut sorted = cells.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(cells, sorted, "cells in order, none twice: {group:?}");
    }
    assert_eq!(seen, (0..count).collect());
    let ids: BTreeSet<_> = groups.iter().map(|g| g.id.as_str()).collect();
    assert_eq!(ids.len(), groups.len(), "ids are unique");
    let labels: BTreeSet<_> = groups.iter().map(|g| g.label.as_str()).collect();
    assert_eq!(labels.len(), groups.len(), "labels are unique: {groups:#?}");
}

// ---- the GFS fixture ---------------------------------------------------------

/// The GFS cut splits as the WMO codes say: one group per parameter, level
/// type, statistic and window; 2 m and 10 m above ground are groups of their
/// own (owner decision, 2026-12-17); a running total is one group whatever
/// its end.
#[test]
fn gfs_groups_by_parameter_level_type_and_statistic() {
    let groups = grouped(GFS.to_vec());
    assert_partition(&groups, 37);
    assert_eq!(
        members(&groups),
        vec![
            vec![0, 1, 2, 3],                                         // TMP isobaric
            vec![4],                                                  // TMP 2 m
            vec![5, 6],                                               // TMP 80 and 100 m
            vec![7],                                                  // TMP surface
            vec![8],                                                  // UGRD 10 m
            vec![9],                                                  // VGRD 10 m
            vec![10, 30],                                             // APCP over 6 h
            vec![11, 35, 36],                                         // APCP running total
            vec![18, 17, 16, 15, 14, 13, 12, 23, 22, 21, 27, 32, 31], // RH
            vec![19, 24, 28, 33],                                     // CICEP
            vec![20, 29, 34],                                         // CICEP 6 h average
            vec![25],                                                 // CICEP 3 h average
            vec![26],                                                 // APCP 3 h
        ]
    );
    for group in &groups {
        assert_eq!(group.not_grouped, None, "{group:?}");
        assert_eq!(group.id.len(), 16, "{}", group.id);
        assert!(group.id.bytes().all(|b| b.is_ascii_hexdigit()));
    }
    let labels_: Vec<&str> = groups.iter().map(|g| g.label.as_str()).collect();
    assert_eq!(
        labels_,
        [
            "Temperature · Isobaric surface (hPa)",
            "Temperature · 2 m above ground",
            "Temperature · Specified height above ground (m)",
            "Temperature · Ground or water surface",
            "U-component of wind · 10 m above ground",
            "V-component of wind · 10 m above ground",
            "Total precipitation · Ground or water surface · accumulation over 6h",
            "Total precipitation · Ground or water surface · accumulation since the start",
            "Relative humidity · Isobaric surface (hPa)",
            "Categorical Ice Pellets · Ground or water surface",
            "Categorical Ice Pellets · Ground or water surface · average over 6h",
            "Categorical Ice Pellets · Ground or water surface · 24–27h average",
            "Total precipitation · Ground or water surface · 24–27h accum",
        ]
    );
    assert_eq!(groups[0].abbreviation.as_deref(), Some("TMP"));
    assert_eq!(groups[0].units.as_deref(), Some("K"));
    // The id is a hash of the key's versioned encoding: a change to what
    // the key holds, or how it is written, changes it, and must bump the
    // version.
    assert_eq!(groups[0].id, "7e1bc8bdd1dacbcc");
}

/// Pressure levels run from the highest pressure, heights from the lowest,
/// and a level's number is in the unit its label states.
#[test]
fn levels_are_ordered_and_numbered() {
    use GroupDimensionKind::{Forecast, Level, ReferenceTime};
    let groups = grouped(GFS.to_vec());
    let isobaric = &groups[0];
    assert_eq!(dimension_kinds(isobaric), [Level]);
    assert_eq!(
        labels(isobaric, Level),
        ["1000 hPa", "850 hPa", "500 hPa", "250 hPa"]
    );
    assert_eq!(
        numbers(isobaric, Level),
        [Some(1000.0), Some(850.0), Some(500.0), Some(250.0)]
    );
    assert_eq!(labels(isobaric, ReferenceTime), ["2026-12-16 00:00 UTC"]);
    assert_eq!(labels(isobaric, Forecast), ["+24h"]);
    assert_eq!(numbers(isobaric, Forecast), [Some(24.0)]);

    let height = &groups[2];
    assert_eq!(
        labels(height, Level),
        ["80 m above ground", "100 m above ground"]
    );
    assert_eq!(numbers(height, Level), [Some(80.0), Some(100.0)]);
    assert_eq!(labels(&groups[1], Level), ["2 m above ground"]);

    // RH below 1 hPa is written in pascals; it is still one surface type.
    assert_eq!(
        numbers(&groups[8], Level),
        [1.0, 0.7, 0.4, 0.2, 0.1, 0.07, 0.04].map(Some)
    );

    // A surface states no level, and a fixed level is in `fixed`.
    assert!(labels(&groups[3], Level).is_empty());
    assert_eq!(labels(&groups[4], Level), ["10 m above ground"]);
}

/// A group need not be full: RH holds 13 of 2 × 4 × 7 cells, each where its
/// reference time, step and level put it, with its valid time.
#[test]
fn a_sparse_cube_lists_only_the_cells_it_has() {
    use GroupDimensionKind::{Forecast, Level, ReferenceTime};
    let groups = grouped(GFS.to_vec());
    let rh = &groups[8];
    assert_eq!(dimension_kinds(rh), [ReferenceTime, Forecast, Level]);
    assert_eq!(
        labels(rh, ReferenceTime),
        ["2026-12-16 00:00 UTC", "2026-12-16 06:00 UTC"]
    );
    let times: Vec<_> = rh.dimensions[0]
        .values
        .iter()
        .map(|v| v.time.clone())
        .collect();
    assert_eq!(
        times,
        [
            Some("2026-12-16T00:00:00Z".to_string()),
            Some("2026-12-16T06:00:00Z".to_string())
        ]
    );
    assert_eq!(labels(rh, Forecast), ["+18h", "+24h", "+27h", "+30h"]);
    assert_eq!(rh.cells.len(), 13);
    let cell = |message: u32| {
        rh.cells
            .iter()
            .find(|c| c.message == message)
            .expect("the message is a cell")
    };
    // 06Z +18h at 0.1 hPa, and 00Z +30h at 0.1 hPa: both valid at 00Z and
    // 06Z on the 17th.
    assert_eq!(cell(31).at, [1, 0, 4]);
    assert_eq!(cell(31).valid_time.as_deref(), Some("2026-12-17T00:00:00Z"));
    assert_eq!(cell(27).at, [0, 3, 4]);
    assert_eq!(cell(27).valid_time.as_deref(), Some("2026-12-17T06:00:00Z"));
    assert_eq!(cell(12).at, [0, 1, 6]);
}

/// A statistic over a window is grouped with the same statistic over the
/// same length, and its forecast value is the period, numbered by where it
/// ends.
#[test]
fn a_statistic_groups_by_its_length() {
    use GroupDimensionKind::Forecast;
    let groups = grouped(GFS.to_vec());
    let apcp = &groups[6];
    assert_eq!(dimension_kinds(apcp), [Forecast]);
    assert_eq!(labels(apcp, Forecast), ["18–24h accum", "24–30h accum"]);
    assert_eq!(numbers(apcp, Forecast), [Some(24.0), Some(30.0)]);
    let valid: Vec<_> = apcp.cells.iter().map(|c| c.valid_time.clone()).collect();
    assert_eq!(
        valid,
        [
            Some("2026-12-17T00:00:00Z".to_string()),
            Some("2026-12-17T06:00:00Z".to_string())
        ]
    );
    // An instant and an average of the same parameter are two groups.
    assert_ne!(groups[9].id, groups[10].id);
    assert_eq!(
        labels(&groups[10], Forecast),
        ["12–18h average", "18–24h average", "24–30h average"]
    );
}

/// A running total from the reference time is one group whatever its end
/// (#2292, the orchestrator's decision on review finding 3): GFS's 0-24,
/// 0-27 and 0-30 h, and one written as ECMWF writes `tp`, in hours where
/// GFS writes 0-24 h as one day.
#[test]
fn a_running_total_is_one_group_along_the_forecast() {
    use GroupDimensionKind::Forecast;
    let messages = split(GFS);
    let mut twelve = messages[11].clone();
    // Template 4.8 octets 49-53: the length's unit (1, hours) and length.
    set2(&mut twelve, 4, 49, 1, 1);
    set2(&mut twelve, 4, 50, 4, 12);
    let groups = grouped(file(&[
        messages[11].clone(),
        messages[35].clone(),
        messages[36].clone(),
        twelve,
    ]));
    assert_partition(&groups, 4);
    assert_eq!(members(&groups), [vec![3, 0, 1, 2]]);
    assert_eq!(dimension_kinds(&groups[0]), [Forecast]);
    assert_eq!(
        numbers(&groups[0], Forecast),
        [Some(12.0), Some(24.0), Some(27.0), Some(30.0)]
    );
    assert!(groups[0].label.ends_with("accumulation since the start"));
}

/// A series of windows whose first starts at the reference time is one
/// group: ECMWF's `mx2t3` over 0–3, 3–6, 6–9 and 9–12 h, whose first window
/// alone would read as a running total. A running total that shares its key
/// with a longer one stays with it: GFS's 0–6 h beside 0–12 h, with 6–12 and
/// 12–18 h windows apart.
#[test]
fn a_first_window_joins_its_series() {
    use GroupDimensionKind::Forecast;
    let window = |message: &[u8], start: u64, length: u64| {
        let mut message = message.to_vec();
        // Template 4.8 octets 19-22: the forecast time; 50-53: the length.
        set2(&mut message, 4, 19, 4, start);
        set2(&mut message, 4, 50, 4, length);
        message
    };
    let series: Vec<Vec<u8>> = [9, 0, 3, 6]
        .into_iter()
        .map(|start| window(ECMWF_MX2T3, start, 3))
        .collect();
    let groups = grouped(file(&series));
    assert_partition(&groups, 4);
    assert_eq!(members(&groups), [vec![1, 2, 3, 0]]);
    assert_eq!(dimension_kinds(&groups[0]), [Forecast]);
    assert_eq!(
        numbers(&groups[0], Forecast),
        [Some(3.0), Some(6.0), Some(9.0), Some(12.0)]
    );
    assert!(
        groups[0].label.ends_with("maximum over 3h"),
        "{}",
        groups[0].label
    );
    // The group's id is the windows' own: the first window adds none.
    let rest = grouped(file(&series[2..]));
    assert_eq!(groups[0].id, rest[0].id);

    // GFS's APCP 18-24 h, a 6 h window in hours, moved.
    let apcp = split(GFS)[10].clone();
    let groups = grouped(file(&[
        window(&apcp, 0, 6),
        window(&apcp, 0, 12),
        window(&apcp, 6, 6),
        window(&apcp, 12, 6),
    ]));
    assert_partition(&groups, 4);
    assert_eq!(members(&groups), [vec![0, 1], vec![2, 3]]);
    assert!(groups[0].label.ends_with("accumulation since the start"));
    assert!(groups[1].label.ends_with("accumulation over 6h"));

    // Running totals that end at two times stay together even where no
    // window holds their cells: 0-6 and 0-18 h beside a 6-12 h window.
    let groups = grouped(file(&[
        window(&apcp, 0, 6),
        window(&apcp, 0, 18),
        window(&apcp, 6, 6),
    ]));
    assert_eq!(members(&groups), [vec![0, 1], vec![2]]);
}

/// A first window joins its series for every run and every member: the
/// whole running-total group moves when all of it ends at the window's
/// length.
#[test]
fn a_first_window_joins_its_series_in_every_run_and_member() {
    use GroupDimensionKind::{Forecast, Member, ReferenceTime};
    // `mx2t3` at 0-3 and 3-6 h, from a run at 00 and one at 12 UTC (§1
    // octet 17, the hour).
    let window = |message: &[u8], start: u64, octet: usize, length: u64| {
        let mut message = message.to_vec();
        set2(&mut message, 4, 19, 4, start);
        set2(&mut message, 4, octet, 4, length);
        message
    };
    let run = |message: Vec<u8>, hour: u64| {
        let mut message = message;
        set2(&mut message, 1, 17, 1, hour);
        message
    };
    let groups = grouped(file(&[
        run(window(ECMWF_MX2T3, 0, 50, 3), 0),
        run(window(ECMWF_MX2T3, 3, 50, 3), 0),
        run(window(ECMWF_MX2T3, 0, 50, 3), 12),
        run(window(ECMWF_MX2T3, 3, 50, 3), 12),
    ]));
    assert_partition(&groups, 4);
    assert_eq!(members(&groups), [vec![0, 1, 2, 3]]);
    assert_eq!(dimension_kinds(&groups[0]), [ReferenceTime, Forecast]);

    // ECMWF ENS runoff (template 4.11; length at octets 53-56) for members
    // 48 and 49 (octet 36), 0-6 and 6-12 h.
    let member = |start: u64, number: u64| {
        let mut message = window(ECMWF_PF_RUNOFF, start, 53, 6);
        set2(&mut message, 4, 36, 1, number);
        message
    };
    let groups = grouped(file(&[
        member(0, 48),
        member(0, 49),
        member(6, 48),
        member(6, 49),
    ]));
    assert_partition(&groups, 4);
    assert_eq!(members(&groups), [vec![0, 2, 1, 3]]);
    assert_eq!(dimension_kinds(&groups[0]), [Member, Forecast]);
    assert_eq!(numbers(&groups[0], Forecast), [Some(6.0), Some(12.0)]);

    // GRIB1: ECMWF members 7 and 8, an accumulation (code 4) over 0-6 and
    // 6-12 h.
    let grib1 = |p1: u64, number: u64| {
        let mut message = split(ECMWF_MEMBERS)[0].clone();
        set1(&mut message, 50, 1, number);
        set1(&mut message, 19, 1, p1);
        set1(&mut message, 20, 1, p1 + 6);
        set1(&mut message, 21, 1, 4);
        message
    };
    let groups = grouped(file(&[grib1(0, 7), grib1(0, 8), grib1(6, 7), grib1(6, 8)]));
    assert_partition(&groups, 4);
    assert_eq!(members(&groups), [vec![0, 2, 1, 3]]);
    assert_eq!(dimension_kinds(&groups[0]), [Member, Forecast]);
}

/// The same for GRIB1: time-range indicator 4 from P1 = 0 is a running
/// total; from any other P1, a window of its length.
#[test]
fn a_grib1_running_total_is_one_group() {
    let statistic = |p1: u64, p2: u64| {
        let mut message = GRIB1_BASE.to_vec();
        set1(&mut message, 19, 1, p1);
        set1(&mut message, 20, 1, p2);
        set1(&mut message, 21, 1, 4);
        message
    };
    let groups = grouped(file(&[statistic(0, 6), statistic(0, 12), statistic(6, 12)]));
    assert_partition(&groups, 3);
    assert_eq!(members(&groups), [vec![0, 1], vec![2]]);

    // Windows alone, 0-6 to 18-24 h, are one series, averages (code 3) too.
    for code in [4, 3] {
        let window = |p1: u64| {
            let mut message = statistic(p1, p1 + 6);
            set1(&mut message, 21, 1, code);
            message
        };
        let groups = grouped(file(&[window(12), window(0), window(6), window(18)]));
        assert_partition(&groups, 4);
        assert_eq!(members(&groups), [vec![1, 2, 0, 3]], "code {code}");
        assert_eq!(
            numbers(&groups[0], GroupDimensionKind::Forecast),
            [Some(6.0), Some(12.0), Some(18.0), Some(24.0)]
        );
    }
    assert!(
        groups[0].label.ends_with("accumulation since the start"),
        "{}",
        groups[0].label
    );
}

/// One lead written two ways is one forecast value: GRIB2's +24 h and
/// +1440 min, and GRIB1's time-range indicators 0 and 10.
#[test]
fn a_lead_is_one_value_whatever_unit_writes_it() {
    use GroupDimensionKind::{Forecast, Level};
    let messages = split(GFS);
    let mut minutes = messages[15].clone();
    // §4 octet 18: the unit (0, minutes); 19-22: the forecast time.
    set2(&mut minutes, 4, 18, 1, 0);
    set2(&mut minutes, 4, 19, 4, 1440);
    let groups = grouped(file(&[messages[14].clone(), minutes]));
    assert_partition(&groups, 2);
    assert_eq!(members(&groups), [vec![1, 0]]);
    assert_eq!(dimension_kinds(&groups[0]), [Level]);
    assert_eq!(numbers(&groups[0], Forecast), [Some(24.0)]);

    let at = |level: u64, time_range: u64| {
        let mut message = GRIB1_BASE.to_vec();
        set1(&mut message, 10, 1, 100);
        set1(&mut message, 11, 2, level);
        // P1 24 (code 0), or P1 and P2 as the one number 24 (code 10).
        let (p1, p2) = if time_range == 10 { (0, 24) } else { (24, 0) };
        set1(&mut message, 19, 1, p1);
        set1(&mut message, 20, 1, p2);
        set1(&mut message, 21, 1, time_range);
        message
    };
    let groups = grouped(file(&[at(850, 0), at(500, 10)]));
    assert_partition(&groups, 2);
    assert_eq!(members(&groups), [vec![0, 1]]);
    assert_eq!(numbers(&groups[0], Forecast), [Some(24.0)]);
}

/// 2 m and 10 m above ground are groups of their own; 80 m and 100 m share
/// one (owner decision on #2292, 2026-12-17).
#[test]
fn screen_and_anemometer_heights_are_their_own_groups() {
    let messages = split(GFS);
    let at = |metres: u64| {
        let mut message = messages[8].clone();
        // §4 octets 24-28: the first surface's scale factor and value.
        set2(&mut message, 4, 24, 1, 0);
        set2(&mut message, 4, 25, 4, metres);
        message
    };
    let groups = grouped(file(&[at(10), at(80), at(100), at(2)]));
    assert_partition(&groups, 4);
    assert_eq!(members(&groups), [vec![0], vec![1, 2], vec![3]]);
}

/// Groups that read alike are told apart in words by what keeps them apart.
#[test]
fn groups_that_read_alike_say_what_differs() {
    let messages = split(GFS);
    let process = |message: &[u8]| {
        let mut message = message.to_vec();
        // §4 octet 14: the generating process.
        set2(&mut message, 4, 14, 1, 81);
        message
    };
    let groups = grouped(file(&[
        messages[14].clone(),
        messages[15].clone(),
        process(&messages[14]),
        process(&messages[15]),
    ]));
    assert_partition(&groups, 4);
    assert!(
        groups[0].label.ends_with(" · process 96"),
        "{}",
        groups[0].label
    );
    assert!(
        groups[1].label.ends_with(" · process 81"),
        "{}",
        groups[1].label
    );
}

/// A GRIB1 group's id is its grid's content, not where the grid first
/// appears: the same message on its own and after one on another grid.
#[test]
fn a_grib1_id_does_not_depend_on_the_order_of_grids() {
    let mut other = GRIB1_BASE.to_vec();
    set1_gds(&mut other, 13, 1);
    let alone = grouped(GRIB1_BASE.to_vec());
    let after = grouped(file(&[other, GRIB1_BASE.to_vec()]));
    assert_partition(&after, 2);
    assert_eq!(alone[0].id, after[1].id);
}

/// The same file gives the same ids in every session, and a file that holds
/// a group's messages in another order gives the group the same id.
#[test]
fn ids_are_stable() {
    let first = grouped(GFS.to_vec());
    let again = grouped(GFS.to_vec());
    assert_eq!(first, again);
    let mut messages = split(GFS);
    messages.reverse();
    let reversed = grouped(file(&messages));
    let ids: BTreeSet<_> = first.iter().map(|g| g.id.clone()).collect();
    let reversed_ids: BTreeSet<_> = reversed.iter().map(|g| g.id.clone()).collect();
    assert_eq!(ids, reversed_ids);
}

/// A group of one that is not grouped is named by its message's place, as
/// `MessageGroup::id` says (#2299): of three exact copies of one message, the
/// first in the file is grouped and keeps the plain id, and each other copy
/// gains its own index, whichever copy comes first.
#[test]
fn exact_copies_are_named_by_their_place_in_the_file() {
    let message = split(GFS).swap_remove(0);
    let groups = grouped(file(&[message.clone(), message.clone(), message]));
    assert_eq!(members(&groups), [vec![0], vec![1], vec![2]]);
    let plain = &groups[0].id;
    assert_eq!(plain.len(), 16, "{plain}");
    assert_eq!(groups[0].not_grouped, None);
    for (at, group) in groups.iter().enumerate().skip(1) {
        assert_eq!(group.id, format!("{plain}-{at}"));
        assert!(group.not_grouped.is_some(), "{group:?}");
    }
    // Another message's own group keeps its id beside the copies.
    let others = split(GFS);
    let alone = grouped(others[1].clone());
    let beside = grouped(file(&[
        others[0].clone(),
        others[1].clone(),
        others[0].clone(),
    ]));
    assert!(beside.iter().any(|g| g.id == alone[0].id), "{beside:?}");
}

// ---- grids, products, ensembles ----------------------------------------------

/// The same parameter on two grids is two groups, each labeled with its grid.
#[test]
fn two_grids_are_two_groups() {
    let groups = grouped(TWO_GRIDS.to_vec());
    assert_partition(&groups, 4);
    assert_eq!(members(&groups), [vec![1, 0], vec![3, 2]]);
    assert_eq!(
        groups[0].label,
        "Relative humidity · Isobaric surface (hPa) · grid 1"
    );
    assert_eq!(
        groups[1].label,
        "Relative humidity · Isobaric surface (hPa) · grid 2"
    );
}

/// Two V groups on one Lambert grid whose §3 differs only in the u/v frame
/// flag (Flag Table 3.3, bit 0x08) are still two groups, since a cube can't
/// mix frames, but their labels name the frame, not a grid number, and say
/// the same whatever order the file holds them in (#2293).
#[test]
fn groups_on_one_grid_in_two_frames_are_named_by_frame() {
    let label_of = |groups: &[MessageGroup], message: u32| {
        groups
            .iter()
            .find(|g| g.cells.iter().any(|c| c.message == message))
            .expect("the message is grouped")
            .label
            .clone()
    };
    let groups = grouped(UV_FRAMES.to_vec());
    assert_partition(&groups, 4);
    let labels: Vec<_> = groups.iter().map(|g| g.label.clone()).collect();
    let distinct: BTreeSet<_> = labels.iter().collect();
    assert_eq!(
        distinct.len(),
        labels.len(),
        "no two labels alike: {labels:?}"
    );
    assert!(
        labels
            .iter()
            .all(|l| !l.contains("grid 1") && !l.contains("grid 2")),
        "{labels:?}"
    );
    let v1 = label_of(&groups, 1);
    let v2 = label_of(&groups, 2);
    let words = [v1.as_str(), v2.as_str()];
    assert!(
        words.iter().any(|l| l.ends_with(" · grid-relative winds")),
        "{words:?}"
    );
    assert!(
        words.iter().any(|l| l.ends_with(" · earth-relative winds")),
        "{words:?}"
    );
    assert_eq!(label_of(&groups, 0), "U-component of wind · Mean sea level");

    // The file the other way round: each message keeps its words.
    let mut messages = split(UV_FRAMES);
    messages.reverse();
    let reversed = grouped(file(&messages));
    assert_eq!(label_of(&reversed, 2), v1, "message 1 is now message 2");
    assert_eq!(label_of(&reversed, 1), v2, "message 2 is now message 1");
    let ids: BTreeSet<_> = groups.iter().map(|g| g.id.clone()).collect();
    let reversed_ids: BTreeSet<_> = reversed.iter().map(|g| g.id.clone()).collect();
    assert_eq!(ids, reversed_ids, "the ids are unchanged");
}

/// Two copies of one grid that differ only in the earth's radius (template
/// 3.0, shape 1, §3 octets 15-20) are two grids, numbered as such, not one
/// geometry told apart by a number in file order (#2293).
#[test]
fn grids_that_differ_only_in_the_earths_radius_are_two_grids() {
    let tmp = &split(GFS)[4];
    let with_radius = |radius: u64| {
        let mut m = tmp.clone();
        set2(&mut m, 3, 15, 1, 1);
        set2(&mut m, 3, 16, 1, 0);
        set2(&mut m, 3, 17, 4, radius);
        m
    };
    let groups = grouped(file(&[with_radius(6_371_229), with_radius(6_378_137)]));
    assert_partition(&groups, 2);
    let labels: Vec<_> = groups.iter().map(|g| g.label.clone()).collect();
    assert_eq!(
        labels,
        [
            "Temperature · 2 m above ground · grid 1",
            "Temperature · 2 m above ground · grid 2"
        ]
    );
}

/// The same in GRIB1: one grid whose GDS octet 17 says u and v run along it
/// in one message and east and north in another.
#[test]
fn grib1_groups_in_two_frames_are_named_by_frame() {
    let mut along = GRIB1_BASE.to_vec();
    let octet17 = {
        let pds = usize::from(along[8]) << 16 | usize::from(along[9]) << 8 | usize::from(along[10]);
        along[8 + pds + 16]
    };
    set1_gds(&mut along, 17, octet17 | 0x08);
    let mut east = GRIB1_BASE.to_vec();
    set1_gds(&mut east, 17, octet17 & !0x08);
    let groups = grouped(file(&[along, east]));
    assert_partition(&groups, 2);
    let labels: Vec<_> = groups.iter().map(|g| g.label.clone()).collect();
    assert!(labels[0].ends_with(" · grid-relative winds"), "{labels:?}");
    assert!(labels[1].ends_with(" · earth-relative winds"), "{labels:?}");
}

/// NBM's probability of precipitation and its accumulation are two groups;
/// the probability's label names its threshold; the same probability at
/// another threshold is a third, and over a longer run from the start it
/// joins the first.
#[test]
fn a_probability_is_kept_apart_by_its_threshold() {
    let probability = NBM_PROBABILITY.to_vec();
    let mut other_threshold = probability.clone();
    // Template 4.9 octets 44-47: the upper limit, 254 at scale 3.
    set2(&mut other_threshold, 4, 44, 4, 2540);
    let mut later = probability.clone();
    // Octets 63-66: the statistic's length, 1 hour; the end's hour, octet 52,
    // moves with it.
    set2(&mut later, 4, 63, 4, 2);
    let hour = later[section(&later, 4) + 51];
    set2(&mut later, 4, 52, 1, u64::from(hour) + 1);
    let groups = grouped(file(&[
        probability,
        NBM_ACCUMULATION.to_vec(),
        other_threshold,
        later,
    ]));
    assert_partition(&groups, 4);
    assert_eq!(members(&groups), [vec![0, 3], vec![1], vec![2]]);
    assert!(
        groups[0].label.contains("probability above 0.254"),
        "{}",
        groups[0].label
    );
    assert!(
        groups[2].label.contains("probability above 2.54"),
        "{}",
        groups[2].label
    );
    assert!(!groups[1].label.contains("probability"));
    assert!(groups.iter().all(|g| g.not_grouped.is_none()));
}

/// GRIB2 members of one ensemble type are one group with a member dimension;
/// another ensemble type is another group.
#[test]
fn grib2_members_are_a_dimension() {
    use GroupDimensionKind::Member;
    let member1 = GEFS_MEMBER.to_vec();
    let mut member4 = member1.clone();
    // Template 4.1 octet 36: the perturbation number.
    set2(&mut member4, 4, 36, 1, 4);
    let mut negative = member1.clone();
    // Octet 35: the type of ensemble forecast, 3 (positive) to 2 (negative).
    set2(&mut negative, 4, 35, 1, 2);
    let groups = grouped(file(&[member4, member1, negative]));
    assert_partition(&groups, 3);
    assert_eq!(members(&groups), [vec![1, 0], vec![2]]);
    // Apart by its type, not as a second member 1 for a taken cell.
    assert!(groups.iter().all(|g| g.not_grouped.is_none()), "{groups:?}");
    assert_eq!(dimension_kinds(&groups[0]), [Member]);
    assert_eq!(labels(&groups[0], Member), ["member 1", "member 4"]);
    assert_eq!(numbers(&groups[0], Member), [Some(1.0), Some(4.0)]);
    assert!(
        groups[0].label.contains("Positively perturbed"),
        "{}",
        groups[0].label
    );
    assert!(
        groups[1].label.contains("Negatively perturbed"),
        "{}",
        groups[1].label
    );
    assert!(groups[1].label.contains("member 1"), "{}", groups[1].label);
}

/// An ensemble mean and spread of one parameter are two groups.
#[test]
fn a_derived_forecast_is_kept_apart() {
    let groups = grouped(file(&[ECMWF_MEAN.to_vec(), ECMWF_SPREAD.to_vec()]));
    assert_partition(&groups, 2);
    assert_eq!(members(&groups), [vec![0], vec![1]]);
    assert!(groups.iter().all(|g| g.not_grouped.is_none()), "{groups:?}");
    assert_ne!(groups[0].label, groups[1].label);
}

/// GRIB1 members read from ECMWF's local definition join one group; the
/// committed edge cases, each a different extension, stay apart.
#[test]
fn grib1_ecmwf_members_are_a_dimension() {
    use GroupDimensionKind::Member;
    let all = grouped(ECMWF_MEMBERS.to_vec());
    assert_partition(&all, 31);
    // As the GRIB2 pin in the GFS test: a change to the GRIB1 key's
    // encoding changes this, and must bump its version.
    assert_eq!(all[0].id, "8ada3b2586144b04");
    assert_eq!(
        all.len(),
        31,
        "every committed case differs in its extension"
    );
    assert!(all.iter().all(|g| g.not_grouped.is_none()), "{all:?}");

    // Message 0 is `pf` 7 of 50 under local definition 1; the number is
    // octet 50, the ensemble size 51.
    let messages = split(ECMWF_MEMBERS);
    let mut eight = messages[0].clone();
    set1(&mut eight, 50, 1, 8);
    let mut nine = messages[0].clone();
    set1(&mut nine, 50, 1, 9);
    // A stated ensemble size is not part of the key, as in GRIB2 (owner
    // decision on #2292, 2026-12-17): member 10 of 51 joins 7 to 9 of 50.
    let mut other_size = messages[0].clone();
    set1(&mut other_size, 50, 1, 10);
    set1(&mut other_size, 51, 1, 51);
    let groups = grouped(file(&[nine, messages[0].clone(), eight, other_size]));
    assert_partition(&groups, 4);
    assert_eq!(members(&groups), [vec![1, 2, 0, 3]]);
    assert_eq!(dimension_kinds(&groups[0]), [Member]);
    assert_eq!(
        labels(&groups[0], Member),
        ["member 7", "member 8", "member 9", "member 10"]
    );
}

/// NCEP's p1 and p5 share a group; its n1, which also numbers 1, does not,
/// and neither control is merged with a perturbation.
#[test]
fn grib1_ncep_members_keep_their_type() {
    let groups = grouped(NCEP_MEMBERS.to_vec());
    assert_partition(&groups, 8);
    assert_eq!(
        members(&groups),
        [
            vec![0],
            vec![1],
            vec![2],
            vec![3, 4],
            vec![5],
            vec![6],
            vec![7]
        ]
    );
}

// ---- every code keeps two messages apart -------------------------------------

/// GFS RH at 0.1 hPa and 0.2 hPa, f024: one group of two levels until one
/// code of the first is changed, which makes two groups.
#[test]
fn every_grib2_code_keeps_messages_apart() {
    let messages = split(GFS);
    let (a, b) = (messages[14].clone(), messages[15].clone());
    assert_eq!(
        members(&grouped(file(&[a.clone(), b.clone()]))),
        [vec![1, 0]]
    );
    // (what, section, octet, width, value)
    let cases: &[(&str, u8, usize, usize, u64)] = &[
        ("discipline", 0, 7, 1, 10),
        ("center", 1, 6, 2, 8),
        ("sub-center", 1, 8, 2, 3),
        ("significance of the reference time", 1, 12, 1, 0),
        ("production status", 1, 20, 1, 1),
        ("type of data", 1, 21, 1, 0),
        ("parameter category", 4, 10, 1, 0),
        ("parameter number", 4, 11, 1, 0),
        ("generating process type", 4, 12, 1, 0),
        ("generating process", 4, 14, 1, 81),
        ("first surface type", 4, 23, 1, 108),
        ("second surface type", 4, 29, 1, 1),
    ];
    for &(what, number, octet, width, value) in cases {
        let mut changed = a.clone();
        set2(&mut changed, number, octet, width, value);
        let groups = grouped(file(&[changed, b.clone()]));
        assert_eq!(members(&groups), [vec![0], vec![1]], "{what}");
        assert!(
            groups.iter().all(|g| g.not_grouped.is_none()),
            "{what}: {groups:?}"
        );
    }

    // A local parameter's meaning is in the local tables its version names.
    let local = |message: &[u8], version: u64| {
        let mut message = message.to_vec();
        set2(&mut message, 4, 10, 1, 192);
        set2(&mut message, 1, 11, 1, version);
        message
    };
    assert_eq!(
        members(&grouped(file(&[local(&a, 1), local(&b, 1)]))),
        [vec![1, 0]]
    );
    assert_eq!(
        members(&grouped(file(&[local(&a, 2), local(&b, 1)]))),
        [vec![0], vec![1]],
        "local tables version"
    );

    // A statistic's increment (template 4.8 octets 54-58), on the 6 h APCP
    // at f024 and f030.
    let (c, d) = (messages[10].clone(), messages[30].clone());
    assert_eq!(
        members(&grouped(file(&[c.clone(), d.clone()]))),
        [vec![0, 1]]
    );
    for (what, octet, width, value) in [("increment unit", 54, 1, 0), ("increment", 55, 4, 60)] {
        let mut changed = c.clone();
        set2(&mut changed, 4, octet, width, value);
        assert_eq!(
            members(&grouped(file(&[changed, d.clone()]))),
            [vec![0], vec![1]],
            "{what}"
        );
    }
}

/// GRIB1 2 m and 10 m above ground (level type 105) are groups of their
/// own too.
#[test]
fn grib1_screen_heights_are_their_own_groups() {
    let at = |metres: u64| {
        let mut message = GRIB1_BASE.to_vec();
        set1(&mut message, 10, 1, 105);
        set1(&mut message, 11, 2, metres);
        message
    };
    let groups = grouped(file(&[at(2), at(80), at(100), at(10)]));
    assert_partition(&groups, 4);
    assert_eq!(members(&groups), [vec![0], vec![1, 2], vec![3]]);
}

/// The same for GRIB1: ECMWF 2 m temperature at two isobaric levels.
#[test]
fn every_grib1_code_keeps_messages_apart() {
    let at = |level: u64| {
        let mut message = GRIB1_BASE.to_vec();
        set1(&mut message, 10, 1, 100);
        set1(&mut message, 11, 2, level);
        message
    };
    let (a, b) = (at(850), at(500));
    assert_eq!(
        members(&grouped(file(&[a.clone(), b.clone()]))),
        [vec![0, 1]]
    );
    // (what, PDS octet, width, value)
    let cases: &[(&str, usize, usize, u64)] = &[
        ("table version", 4, 1, 129),
        ("center", 5, 1, 34),
        ("generating process", 6, 1, 7),
        ("parameter", 9, 1, 168),
        ("level type", 10, 1, 103),
        ("time range indicator", 21, 1, 1),
        ("sub-center", 26, 1, 1),
        ("PDS extension", 42, 1, 2),
    ];
    for &(what, octet, width, value) in cases {
        let mut changed = a.clone();
        set1(&mut changed, octet, width, value);
        let groups = grouped(file(&[changed, b.clone()]));
        assert_eq!(members(&groups), [vec![0], vec![1]], "{what}");
        assert!(
            groups.iter().all(|g| g.not_grouped.is_none()),
            "{what}: {groups:?}"
        );
    }

    // A statistic over a window, P1 to P2 from a P1 other than 0, is kept
    // apart by its length.
    let statistic = |message: &[u8], length: u64| {
        let mut message = message.to_vec();
        set1(&mut message, 19, 1, 6);
        set1(&mut message, 20, 1, 6 + length);
        set1(&mut message, 21, 1, 4);
        message
    };
    assert_eq!(
        members(&grouped(file(&[statistic(&a, 6), statistic(&b, 6)]))),
        [vec![0, 1]]
    );
    assert_eq!(
        members(&grouped(file(&[statistic(&a, 12), statistic(&b, 6)]))),
        [vec![0], vec![1]],
        "the statistic's length"
    );

    // N, the number of products in an average (octets 22-23).
    let mut counted = statistic(&a, 6);
    set1(&mut counted, 22, 2, 5);
    assert_eq!(
        members(&grouped(file(&[counted, statistic(&b, 6)]))),
        [vec![0], vec![1]],
        "N"
    );

    // Another grid: the GDS's first latitude (octets 11-13).
    let mut moved = a.clone();
    set1_gds(&mut moved, 13, 1);
    assert_eq!(
        members(&grouped(file(&[moved, b]))),
        [vec![0], vec![1]],
        "grid"
    );
}

// ---- nothing is merged on a guess -------------------------------------------

/// A message with a code the rule reads coded missing is a group of its own
/// and says why; so is a second message for a cell that is already taken.
#[test]
fn a_message_that_cannot_be_placed_is_alone() {
    let messages = split(GFS);
    let (a, b) = (messages[14].clone(), messages[15].clone());
    let cases: &[(&str, u8, usize, usize, u64, &str)] = &[
        ("category", 4, 10, 1, 255, "parameter is coded missing"),
        ("number", 4, 11, 1, 255, "parameter is coded missing"),
        (
            "first surface",
            4,
            23,
            1,
            255,
            "level type is coded missing",
        ),
        (
            "level value",
            4,
            25,
            4,
            0xFFFF_FFFF,
            "level is coded missing",
        ),
        (
            "time unit",
            4,
            18,
            1,
            255,
            "forecast time unit is coded missing",
        ),
    ];
    for &(what, number, octet, width, value, why) in cases {
        let mut changed = a.clone();
        set2(&mut changed, number, octet, width, value);
        let groups = grouped(file(&[b.clone(), changed.clone(), changed]));
        assert_partition(&groups, 3);
        assert_eq!(members(&groups), [vec![0], vec![1], vec![2]], "{what}");
        assert_eq!(groups[0].not_grouped, None, "{what}");
        for group in &groups[1..] {
            let reason = group.not_grouped.as_deref().expect("not grouped");
            assert!(reason.contains(why), "{what}: {reason}");
            assert!(group.dimensions.is_empty());
        }
    }

    // A statistic whose process is coded missing (APCP, template 4.8 octet 47).
    let mut process = messages[10].clone();
    set2(&mut process, 4, 47, 1, 255);
    let groups = grouped(file(&[process, messages[30].clone()]));
    assert_eq!(members(&groups), [vec![0], vec![1]]);
    assert!(
        groups[0]
            .not_grouped
            .as_deref()
            .unwrap_or("")
            .contains("statistical process")
    );

    // A derived forecast coded missing (template 4.2 octet 35).
    let mut derived = ECMWF_MEAN.to_vec();
    set2(&mut derived, 4, 35, 1, 255);
    let groups = grouped(derived);
    assert!(
        groups[0]
            .not_grouped
            .as_deref()
            .unwrap_or("")
            .contains("derived forecast")
    );

    // The same message twice: the second is not hidden behind the first.
    let groups = grouped(file(&[a.clone(), b.clone(), a]));
    assert_partition(&groups, 3);
    assert_eq!(members(&groups), [vec![1, 0], vec![2]]);
    let reason = groups[1].not_grouped.as_deref().expect("not grouped");
    assert!(reason.contains("message 0"), "{reason}");
    assert_eq!(groups[1].id, format!("{}-2", groups[0].id));
}

/// The same for GRIB1's codes.
#[test]
fn a_grib1_message_that_cannot_be_placed_is_alone() {
    let at = |level: u64| {
        let mut message = GRIB1_BASE.to_vec();
        set1(&mut message, 10, 1, 100);
        set1(&mut message, 11, 2, level);
        message
    };
    let cases: &[(&str, usize, usize, u64, &str)] = &[
        ("parameter", 9, 1, 255, "parameter is coded missing"),
        ("level type", 10, 1, 255, "level type is coded missing"),
        ("level", 11, 2, 0xFFFF, "level is coded missing"),
        ("time unit", 18, 1, 255, "time unit is coded missing"),
    ];
    for &(what, octet, width, value, why) in cases {
        let mut changed = at(850);
        set1(&mut changed, octet, width, value);
        let groups = grouped(file(&[at(500), changed.clone(), changed]));
        assert_partition(&groups, 3);
        assert_eq!(members(&groups), [vec![0], vec![1], vec![2]], "{what}");
        for group in &groups[1..] {
            let reason = group.not_grouped.as_deref().expect("not grouped");
            assert!(reason.contains(why), "{what}: {reason}");
        }
    }
}

/// A container of variables holds no messages to group.
#[test]
fn a_netcdf_file_is_refused() {
    let session = Session::open(NETCDF.to_vec()).expect("the file opens");
    match session.message_groups() {
        Err(fieldglass::Error::WrongAddressing {
            called, instead, ..
        }) => {
            assert_eq!(called, "message_groups");
            assert_eq!(instead.as_deref(), Some("variables"));
        }
        other => panic!("expected a wrong_addressing refusal, got {other:?}"),
    }
}

/// A level stated in pascals reads in hectopascals, in the label, the level
/// type and the level's number (owner decision on #2293 question 3, #2309):
/// a layer at a pressure difference from the ground (Code Table 4.5 type
/// 108), as GFS states its CAPE and CIN, reads "180 hPa above ground", not
/// "18000 Level at specified pressure difference from ground (Pa)".
#[test]
fn a_pressure_difference_from_the_ground_reads_in_hectopascals() {
    let messages = split(GFS);
    let layer = |top: u64| {
        let mut message = messages[8].clone();
        // §4 octets 23-28 and 29-34: each surface's type, scale factor and
        // value.
        set2(&mut message, 4, 23, 1, 108);
        set2(&mut message, 4, 24, 1, 0);
        set2(&mut message, 4, 25, 4, top);
        set2(&mut message, 4, 29, 1, 108);
        set2(&mut message, 4, 30, 1, 0);
        set2(&mut message, 4, 31, 4, 0);
        message
    };
    let groups = grouped(file(&[layer(18_000), layer(9_000)]));
    assert_partition(&groups, 2);
    let group = &groups[0];
    assert_eq!(
        group.label,
        "U-component of wind · Level at specified pressure difference from ground (hPa)"
    );
    assert_eq!(
        labels(group, GroupDimensionKind::Level),
        ["90–0 hPa above ground", "180–0 hPa above ground"]
    );
    assert_eq!(
        numbers(group, GroupDimensionKind::Level),
        [Some(90.0), Some(180.0)]
    );

    // One layer alone names its level in the label, in hectopascals too.
    let alone = grouped(layer(3_000));
    assert_eq!(
        alone[0].label,
        "U-component of wind · 30–0 hPa above ground"
    );

    // Each end is scaled by its own factor: a bottom of 35000 at scale 1 is
    // 3500 Pa beside a top of 9000 at scale 0.
    let mut raised = layer(9_000);
    set2(&mut raised, 4, 30, 1, 1);
    set2(&mut raised, 4, 31, 4, 35_000);
    assert_eq!(
        grouped(raised)[0].label,
        "U-component of wind · 90–35 hPa above ground"
    );

    // The one-range form is for two such differences only: a layer from one
    // to an isobaric surface keeps naming both.
    let mut mixed = layer(3_000);
    set2(&mut mixed, 4, 29, 1, 100);
    set2(&mut mixed, 4, 31, 4, 50_000);
    let label = grouped(mixed)[0].label.clone();
    assert!(label.ends_with("30 hPa above ground to 500 hPa"), "{label}");
}

/// A mixed-layer parcel's departure level (Code Table 4.5 type 18), the
/// table's other surface stated in pascals, reads in hectopascals as well
/// (#2309).
#[test]
fn a_parcel_departure_level_reads_in_hectopascals() {
    let messages = split(GFS);
    let level = |pa: u64| {
        let mut message = messages[8].clone();
        set2(&mut message, 4, 23, 1, 18);
        set2(&mut message, 4, 24, 1, 0);
        set2(&mut message, 4, 25, 4, pa);
        set2(&mut message, 4, 29, 1, 255);
        set2(&mut message, 4, 30, 1, 255);
        set2(&mut message, 4, 31, 4, 0xFFFF_FFFF);
        message
    };
    let groups = grouped(file(&[level(18_000), level(9_000)]));
    assert_partition(&groups, 2);
    let group = &groups[0];
    assert!(!group.label.contains("(Pa)"), "{}", group.label);
    assert_eq!(
        labels(group, GroupDimensionKind::Level),
        [
            "Departure level of a 90 hPa mixed-layer parcel",
            "Departure level of a 180 hPa mixed-layer parcel"
        ]
    );
    assert_eq!(
        numbers(group, GroupDimensionKind::Level),
        [Some(90.0), Some(180.0)]
    );
}

/// `MessageInfo::display_level` and `display_level_type` (#2328): a level
/// GRIB2 states in pascals (Code Table 4.5 types 18, 100 and 108) reads in
/// hectopascals, written out from the codes; every other level, a GRIB1 one
/// stated in hectopascals included, is `level` and `level_type` as they
/// are. The listing says the same, so a host shows core's conversion rather
/// than making its own.
#[test]
fn a_level_stated_in_pascals_is_shown_in_hectopascals() {
    let messages = split(GFS);
    // Message 8's first surface set to `kind`, its scale factor and value.
    let surface = |kind: u64, scale: u64, value: u64| {
        let mut message = messages[8].clone();
        set2(&mut message, 4, 23, 1, kind);
        set2(&mut message, 4, 24, 1, scale);
        set2(&mut message, 4, 25, 4, value);
        set2(&mut message, 4, 29, 1, 255);
        set2(&mut message, 4, 30, 1, 255);
        set2(&mut message, 4, 31, 4, 0xFFFF_FFFF);
        message
    };
    let cases: Vec<(Vec<u8>, [&str; 4])> = vec![
        // GFS's own isobaric levels, one of them below 1 hPa.
        (
            messages[0].clone(),
            [
                "100000",
                "Isobaric surface (Pa)",
                "1000",
                "Isobaric surface (hPa)",
            ],
        ),
        (
            messages[12].clone(),
            [
                "4",
                "Isobaric surface (Pa)",
                "0.04",
                "Isobaric surface (hPa)",
            ],
        ),
        // A negative scale factor, sign and magnitude: 850 × 10² Pa.
        (
            surface(100, 0x82, 850),
            [
                "85000",
                "Isobaric surface (Pa)",
                "850",
                "Isobaric surface (hPa)",
            ],
        ),
        // An isobaric surface with no value is named, in hectopascals too.
        (
            surface(100, 0xFF, 0xFFFF_FFFF),
            [
                "Isobaric surface (Pa)",
                "Isobaric surface (Pa)",
                "Isobaric surface (hPa)",
                "Isobaric surface (hPa)",
            ],
        ),
        (
            surface(18, 0, 18_000),
            [
                "18000",
                "Departure level of a mixed layer parcel of air with specified layer depth (Pa)",
                "180",
                "Departure level of a mixed layer parcel of air with specified layer depth (hPa)",
            ],
        ),
        (
            surface(108, 0, 3_000),
            [
                "3000",
                "Level at specified pressure difference from ground (Pa)",
                "30",
                "Level at specified pressure difference from ground (hPa)",
            ],
        ),
        // Every other level as it is.
        (
            messages[4].clone(),
            [
                "2",
                "Specified height above ground (m)",
                "2",
                "Specified height above ground (m)",
            ],
        ),
        (
            messages[7].clone(),
            [
                "Ground or water surface",
                "Ground or water surface",
                "Ground or water surface",
                "Ground or water surface",
            ],
        ),
    ];
    for (bytes, [level, level_type, shown, shown_type]) in &cases {
        let session = Session::open(bytes.clone()).expect("the message opens");
        let info = session.message(0).expect("message 0");
        let listing = session.message_listing(0).expect("message 0");
        assert_eq!(info.level.as_deref(), Some(*level));
        assert_eq!(info.level_type.as_deref(), Some(*level_type));
        assert_eq!(info.display_level.as_deref(), Some(*shown), "{level}");
        assert_eq!(
            info.display_level_type.as_deref(),
            Some(*shown_type),
            "{level}"
        );
        assert_eq!(listing.display_level, info.display_level);
        assert_eq!(listing.display_level_type, info.display_level_type);
    }

    // A GRIB1 level stated in hectopascals is as stated (for Pa and kPa,
    // see #2354's tests below).
    let session = Session::open(GRIB1_BASE.to_vec()).expect("the GRIB1 file opens");
    let info = session.message(0).expect("message 0");
    assert!(info.level_type.is_some());
    assert_eq!(info.display_level, info.level);
    assert_eq!(info.display_level_type, info.level_type);
    let mut isobaric = GRIB1_BASE.to_vec();
    // PDS octet 10, the level type, and 11-12 its value: 850 hPa.
    set1(&mut isobaric, 10, 1, 100);
    set1(&mut isobaric, 11, 2, 850);
    let info = Session::open(isobaric)
        .expect("the GRIB1 file opens")
        .message(0)
        .expect("message 0");
    assert_eq!(info.display_level.as_deref(), Some("850"));
    assert_eq!(info.display_level, info.level);
    assert_eq!(info.display_level_type, info.level_type);
}

/// `MessageGroup::display_level_type` (#2328): the level type in the unit the
/// group's labels and level numbers state, hectopascals for the GRIB2 types
/// stated in pascals, beside `level_type` as the messages state it. It is
/// what `MessageInfo::display_level_type` says of each message of the group.
#[test]
fn a_group_states_its_level_type_as_shown_beside_it_as_stated() {
    let messages = split(GFS);
    let parcel = |pa: u64| {
        let mut message = messages[8].clone();
        set2(&mut message, 4, 23, 1, 18);
        set2(&mut message, 4, 24, 1, 0);
        set2(&mut message, 4, 25, 4, pa);
        set2(&mut message, 4, 29, 1, 255);
        set2(&mut message, 4, 30, 1, 255);
        set2(&mut message, 4, 31, 4, 0xFFFF_FFFF);
        message
    };
    let cases: [(Vec<u8>, &str, &str); 4] = [
        // GFS's own: isobaric temperature, then 2 m and the ground.
        (
            GFS.to_vec(),
            "Isobaric surface (Pa)",
            "Isobaric surface (hPa)",
        ),
        (
            file(&[messages[4].clone()]),
            "Specified height above ground (m)",
            "Specified height above ground (m)",
        ),
        (
            file(&[messages[7].clone()]),
            "Ground or water surface",
            "Ground or water surface",
        ),
        (
            file(&[parcel(18_000), parcel(9_000)]),
            "Departure level of a mixed layer parcel of air with specified layer depth (Pa)",
            "Departure level of a mixed layer parcel of air with specified layer depth (hPa)",
        ),
    ];
    for (bytes, stated, shown) in cases {
        let session = Session::open(bytes).expect("the file opens");
        let groups = session.message_groups().expect("a file of messages");
        let group = &groups[0];
        assert_eq!(group.level_type.as_deref(), Some(stated));
        assert_eq!(group.display_level_type.as_deref(), Some(shown));
        assert!(!group.label.contains("(Pa)"), "{}", group.label);
        for cell in &group.cells {
            let info = session.message(cell.message).expect("listed");
            assert_eq!(info.display_level_type, group.display_level_type);
        }
    }
    // A GRIB1 level stated in hectopascals is as stated (for Pa and kPa,
    // see #2354's tests below).
    let groups = grouped(GRIB1_BASE.to_vec());
    assert_eq!(groups[0].display_level_type, groups[0].level_type);
}

/// A GRIB1 message at level type `kind` with PDS octets 11-12 `value`, from
/// `base`'s first message at center `centre`.
fn grib1_level(base: &[u8], centre: u64, kind: u64, value: u64) -> Vec<u8> {
    let mut message = split(base)[0].clone();
    // PDS octet 5, the center; 10, the level type; 11-12, its value.
    set1(&mut message, 5, 1, centre);
    set1(&mut message, 10, 1, kind);
    set1(&mut message, 11, 2, value);
    message
}

/// `MessageInfo::display_level` and `display_level_type` of a GRIB1 level
/// that Code Table 3 states in pascals or kilopascals (#2354): an isobaric
/// surface in Pa (210 at every center but NCEP, NCEP's 126) and both
/// surfaces of a layer between two isobaric levels in kPa (101) read in
/// hectopascals, written out exactly. eccodes 2.34.1 reads the 210 messages
/// as `isobaricInPa` and the 101 ones as `isobaricLayer`, `level` its top in
/// kPa, as `level` here; it has no NCEP table, so it reads NCEP's 210 as
/// `isobaricInPa` too, where ON388 makes it a cloud level.
#[test]
fn a_grib1_level_stated_in_pascals_or_kilopascals_is_shown_in_hectopascals() {
    const ECMWF: u64 = 98;
    const NCEP: u64 = 7;
    let layer = (50 << 8) | 100;
    let cases: Vec<(Vec<u8>, [Option<&str>; 4])> = vec![
        (
            grib1_level(GRIB1_BASE, ECMWF, 210, 50),
            [
                Some("50"),
                Some("(Pa) Isobaric surface"),
                Some("0.5"),
                Some("(hPa) Isobaric surface"),
            ],
        ),
        (
            grib1_level(GRIB1_BASE, ECMWF, 210, 7),
            [
                Some("7"),
                Some("(Pa) Isobaric surface"),
                Some("0.07"),
                Some("(hPa) Isobaric surface"),
            ],
        ),
        (
            grib1_level(GRIB1_BASE, ECMWF, 210, 130),
            [
                Some("130"),
                Some("(Pa) Isobaric surface"),
                Some("1.3"),
                Some("(hPa) Isobaric surface"),
            ],
        ),
        (
            grib1_level(GRIB1_BASE, ECMWF, 210, 50_000),
            [
                Some("50000"),
                Some("(Pa) Isobaric surface"),
                Some("500"),
                Some("(hPa) Isobaric surface"),
            ],
        ),
        (
            grib1_level(GRIB1_BASE, ECMWF, 210, 0),
            [
                Some("0"),
                Some("(Pa) Isobaric surface"),
                Some("0"),
                Some("(hPa) Isobaric surface"),
            ],
        ),
        // Every center but NCEP: DWD's.
        (
            grib1_level(GRIB1_BASE, 78, 210, 50),
            [
                Some("50"),
                Some("(Pa) Isobaric surface"),
                Some("0.5"),
                Some("(hPa) Isobaric surface"),
            ],
        ),
        // 50 to 100 kPa, each surface converted.
        (
            grib1_level(GRIB1_BASE, ECMWF, 101, layer),
            [
                Some("50 – 100"),
                Some("(kPa) Layer between two isobaric levels"),
                Some("500 – 1000"),
                Some("(hPa) Layer between two isobaric levels"),
            ],
        ),
        (
            grib1_level(NCEP_MEMBERS, NCEP, 101, (30 << 8) | 85),
            [
                Some("30 – 85"),
                Some("(kPa) Layer between two isobaric levels"),
                Some("300 – 850"),
                Some("(hPa) Layer between two isobaric levels"),
            ],
        ),
        (
            grib1_level(NCEP_MEMBERS, NCEP, 126, 5_000),
            [
                Some("5000"),
                Some("(Pa) Isobaric level"),
                Some("50"),
                Some("(hPa) Isobaric level"),
            ],
        ),
        (
            grib1_level(NCEP_MEMBERS, NCEP, 126, 7),
            [
                Some("7"),
                Some("(Pa) Isobaric level"),
                Some("0.07"),
                Some("(hPa) Isobaric level"),
            ],
        ),
        // NCEP's 210 is a cloud level, which takes no value.
        (
            grib1_level(NCEP_MEMBERS, NCEP, 210, 5_000),
            [
                None,
                Some("Boundary layer cloud top level"),
                None,
                Some("Boundary layer cloud top level"),
            ],
        ),
        // 126 at any other center is a code the table does not name.
        (
            grib1_level(GRIB1_BASE, 34, 126, 5_000),
            [
                Some("5000"),
                Some("Level type 126"),
                Some("5000"),
                Some("Level type 126"),
            ],
        ),
        // Every other pressure is stated in hectopascals already.
        (
            grib1_level(GRIB1_BASE, ECMWF, 100, 850),
            [
                Some("850"),
                Some("(hPa) Isobaric level"),
                Some("850"),
                Some("(hPa) Isobaric level"),
            ],
        ),
        (
            grib1_level(GRIB1_BASE, ECMWF, 141, (50 << 8) | 100),
            [
                Some("500 – 1000"),
                Some("(hPa) Layer between two isobaric surfaces (mixed precision)"),
                Some("500 – 1000"),
                Some("(hPa) Layer between two isobaric surfaces (mixed precision)"),
            ],
        ),
    ];
    for (bytes, [level, level_type, shown, shown_type]) in cases {
        let session = Session::open(bytes).expect("the message opens");
        let info = session.message(0).expect("message 0");
        let listing = session.message_listing(0).expect("message 0");
        assert_eq!(info.level.as_deref(), level, "{level_type:?}");
        assert_eq!(info.level_type.as_deref(), level_type);
        assert_eq!(info.display_level.as_deref(), shown, "{level:?}");
        assert_eq!(info.display_level_type.as_deref(), shown_type, "{level:?}");
        assert_eq!(listing.display_level, info.display_level);
        assert_eq!(listing.display_level_type, info.display_level_type);
    }
}

/// A GRIB1 level that Code Table 3 states in hectometres (104, a layer
/// between two altitudes above sea level, and 106, between two heights
/// above the ground) or, at NCEP, in decametres (236, a layer between two
/// depths below the ocean surface) reads in metres (#2497), as GRIB1's 103
/// and 105 and GRIB2's height levels do, and as wgrib2 writes `%g m above
/// ground`. Each octet is a bound in the table's unit (ON388 Table 3:
/// "height of top (hm)", "depth of upper surface (dam)"; eccodes'
/// `grib1/3.table` gives 104 and 106 in hm too), so `display_level`, `display_level_type`, the labels and the
/// numbers all move to m together. `level` and `level_type` keep the
/// table's unit, as eccodes 2.34.1 reads `topLevel` and `bottomLevel` in hm.
/// A bound of 255 is a value (25500 m), and a layer coded missing reads as
/// its level type, in m.
#[test]
fn a_grib1_level_in_hectometres_or_decametres_reads_in_metres() {
    struct Case {
        base: &'static [u8],
        centre: u64,
        kind: u64,
        level_type: &'static str,
        shown_type: &'static str,
        words: &'static str,
        to: bool,
    }
    let cases = [
        Case {
            base: GRIB1_BASE,
            centre: 98,
            kind: 104,
            level_type: "(hm) Layer between two altitudes above MSL",
            shown_type: "(m) Layer between two altitudes above MSL",
            words: "m above sea level",
            to: true,
        },
        Case {
            base: GRIB1_BASE,
            centre: 98,
            kind: 106,
            level_type: "(hm) Layer between two heights above ground",
            shown_type: "(m) Layer between two heights above ground",
            words: "m above ground",
            to: true,
        },
        // NCEP's 106 reads the same.
        Case {
            base: NCEP_MEMBERS,
            centre: 7,
            kind: 106,
            level_type: "(hm) Layer between two heights above ground",
            shown_type: "(m) Layer between two heights above ground",
            words: "m above ground",
            to: true,
        },
        Case {
            base: NCEP_MEMBERS,
            centre: 7,
            kind: 236,
            level_type: "(dam) Layer between two depths below ocean surface",
            shown_type: "(m) Layer between two depths below ocean surface",
            words: "m below ocean surface",
            to: false,
        },
    ];
    for case in &cases {
        let Case {
            base,
            centre,
            kind,
            level_type,
            shown_type,
            words,
            to,
        } = *case;
        let scale = if kind == 236 { 10 } else { 100 };
        let at = |top: u64, bottom: u64| grib1_level(base, centre, kind, (top << 8) | bottom);
        let label = |top: u64, bottom: u64| {
            let (top, bottom) = (top * scale, bottom * scale);
            if to {
                format!("{top} {words} to {bottom} {words}")
            } else {
                format!("{top}–{bottom} {words}")
            }
        };

        // One message: `level` in the table's unit, the display pair in m.
        let session = Session::open(at(1, 3)).expect("the message opens");
        let info = session.message(0).expect("message 0");
        assert_eq!(info.level.as_deref(), Some("1 – 3"), "{kind}");
        assert_eq!(info.level_type.as_deref(), Some(level_type), "{kind}");
        let shown = format!("{} – {}", scale, 3 * scale);
        assert_eq!(info.display_level.as_deref(), Some(&*shown), "{kind}");
        assert_eq!(
            info.display_level_type.as_deref(),
            Some(shown_type),
            "{kind}"
        );
        let listing = session.message_listing(0).expect("message 0");
        assert_eq!(listing.display_level, info.display_level, "{kind}");
        // The label's level, after the parameter and before a member or
        // message number.
        let level_of = |label: &str| label.split(" · ").nth(1).map(str::to_string);
        let group = &session.message_groups().expect("groups")[0];
        assert_eq!(level_of(&group.label), Some(label(1, 3)), "{kind}");

        // A group of three: the label, values, numbers (the top) and type
        // in m, lowest first. A bound of 255 is 25500 m or 2550 m.
        let groups = grouped(file(&[at(255, 0), at(2, 0), at(1, 3)]));
        assert_partition(&groups, 3);
        assert_eq!(groups.len(), 1, "{kind}: {groups:?}");
        let group = &groups[0];
        assert_eq!(group.level_type.as_deref(), Some(level_type), "{kind}");
        assert_eq!(
            group.display_level_type.as_deref(),
            Some(shown_type),
            "{kind}"
        );
        assert_eq!(
            level_of(&group.label).as_deref(),
            Some(shown_type),
            "{kind}"
        );
        assert_eq!(
            labels(group, GroupDimensionKind::Level),
            [label(1, 3), label(2, 0), label(255, 0)],
            "{kind}"
        );
        let top = |octet: u64| Some((octet * scale) as f64);
        assert_eq!(
            numbers(group, GroupDimensionKind::Level),
            [top(1), top(2), top(255)],
            "{kind}"
        );

        // Coded missing: both bounds all ones reads as the level type, in m.
        let session = Session::open(at(255, 255)).expect("the message opens");
        let info = session.message(0).expect("message 0");
        assert_eq!(info.level.as_deref(), Some(level_type), "{kind}");
        assert_eq!(info.display_level.as_deref(), Some(shown_type), "{kind}");
        assert_eq!(info.display_level, info.display_level_type, "{kind}");
        let group = &grouped(at(255, 255))[0];
        assert_eq!(
            level_of(&group.label).as_deref(),
            Some(shown_type),
            "{kind}"
        );
    }

    // At a center that does not define 236 it keeps its code, its two
    // octets one value.
    let session = Session::open(grib1_level(GRIB1_BASE, 98, 236, 3)).expect("opens");
    let info = session.message(0).expect("message 0");
    assert_eq!(info.display_level.as_deref(), Some("3"));
    assert_eq!(info.display_level_type.as_deref(), Some("Level type 236"));
}

/// A GRIB1 group at a level stated in pascals or kilopascals (#2354) reads
/// in hectopascals in its label, its values' labels and numbers, and its
/// `display_level_type`, which is each message's. An isobaric surface in
/// pascals is ordered from the highest pressure, as one in hectopascals is.
#[test]
fn a_grib1_group_in_pascals_or_kilopascals_reads_in_hectopascals() {
    let ecmwf = |kind: u64, value: u64| grib1_level(GRIB1_BASE, 98, kind, value);
    let ncep = |value: u64| grib1_level(NCEP_MEMBERS, 7, 126, value);
    let session = Session::open(file(&[ecmwf(210, 7), ecmwf(210, 100), ecmwf(210, 50)]))
        .expect("the file opens");
    let groups = session.message_groups().expect("a file of messages");
    assert_partition(&groups, 3);
    let group = &groups[0];
    let parameter = group.parameter.clone().expect("named");
    assert_eq!(group.label, format!("{parameter} · (hPa) Isobaric surface"));
    assert_eq!(group.level_type.as_deref(), Some("(Pa) Isobaric surface"));
    assert_eq!(
        group.display_level_type.as_deref(),
        Some("(hPa) Isobaric surface")
    );
    assert_eq!(
        labels(group, GroupDimensionKind::Level),
        ["1 hPa", "0.5 hPa", "0.07 hPa"]
    );
    assert_eq!(
        numbers(group, GroupDimensionKind::Level),
        [Some(1.0), Some(0.5), Some(0.07)]
    );
    for cell in &group.cells {
        let info = session.message(cell.message).expect("listed");
        assert_eq!(info.display_level_type, group.display_level_type);
    }
    // One alone names its level in the label.
    assert_eq!(
        grouped(ecmwf(210, 50))[0].label,
        format!("{parameter} · 0.5 hPa")
    );

    // A layer between two isobaric levels, both surfaces in hectopascals,
    // its number its top, from the highest pressure (#2364).
    let groups = grouped(file(&[
        ecmwf(101, (70 << 8) | 100),
        ecmwf(101, (50 << 8) | 100),
    ]));
    assert_partition(&groups, 2);
    let group = &groups[0];
    assert_eq!(
        group.label,
        format!("{parameter} · (hPa) Layer between two isobaric levels")
    );
    assert_eq!(
        labels(group, GroupDimensionKind::Level),
        ["700 hPa to 1000 hPa", "500 hPa to 1000 hPa"]
    );
    assert_eq!(
        numbers(group, GroupDimensionKind::Level),
        [Some(700.0), Some(500.0)]
    );

    // NCEP's 126, and 126 at another center, which the table does not name.
    let groups = grouped(file(&[ncep(5_000), ncep(1_000)]));
    let group = &groups[0];
    assert_eq!(
        group.display_level_type.as_deref(),
        Some("(hPa) Isobaric level")
    );
    assert_eq!(
        labels(group, GroupDimensionKind::Level),
        ["50 hPa", "10 hPa"]
    );
    assert_eq!(
        numbers(group, GroupDimensionKind::Level),
        [Some(50.0), Some(10.0)]
    );
    let groups = grouped(grib1_level(GRIB1_BASE, 34, 126, 5_000));
    assert_eq!(
        groups[0].display_level_type.as_deref(),
        Some("Level type 126")
    );
    assert!(
        groups[0].label.ends_with(" · 5000 Level type 126"),
        "{}",
        groups[0].label
    );

    // A committed message eccodes wrote: `message_filter.grib1` message 8,
    // ECMWF type 210 at 5000 Pa (`fixtures/NOTICE.md`).
    let session = Session::open(MESSAGE_FILTER1.to_vec()).expect("the file opens");
    let info = session.message(8).expect("message 8");
    assert_eq!(info.level.as_deref(), Some("5000"));
    assert_eq!(info.display_level.as_deref(), Some("50"));
    assert_eq!(
        info.display_level_type.as_deref(),
        Some("(hPa) Isobaric surface")
    );
    let groups = session.message_groups().expect("a file of messages");
    let group = groups
        .iter()
        .find(|g| g.cells.iter().any(|c| c.message == 8))
        .expect("message 8 is grouped");
    assert!(group.label.ends_with(" · 50 hPa"), "{}", group.label);
}

/// A GRIB1 level whose value is coded missing (#2364), all its bits set,
/// reads as missing in every field: `level` and `display_level` read as the
/// level type, as a GRIB2 surface with no value reads as its name, the
/// message is a group of its own because its level is coded missing, and
/// that group's level has no number and reads as the level type. For every
/// type that takes one value that is 0xFFFF, and for a layer both bounds
/// 0xFF, or one where 255 is no value that bound can take (101's bounds,
/// 141's top). eccodes 2.34.1 reads each as MISSING (`grib_set -s
/// level=MISSING`, or `topLevel` / `bottomLevel`, then `grib_get`). Before,
/// type 100 read `65535`, and ECMWF's 210 `655.35 hPa`.
#[test]
fn a_grib1_level_coded_missing_reads_as_missing_everywhere() {
    const ECMWF: u64 = 98;
    const NCEP: u64 = 7;
    const JMA: u64 = 34;
    let single = 0xFFFF;
    let top = (0xFF << 8) | 100;
    let bottom = (50 << 8) | 0xFF;
    // The file to patch, center, level type, octets, `level`, `display_level`.
    type Case<'a> = (&'a [u8], u64, u64, u64, &'a str, &'a str);
    let cases: &[Case] = &[
        (
            GRIB1_BASE,
            ECMWF,
            100,
            single,
            "(hPa) Isobaric level",
            "(hPa) Isobaric level",
        ),
        (
            GRIB1_BASE,
            ECMWF,
            210,
            single,
            "(Pa) Isobaric surface",
            "(hPa) Isobaric surface",
        ),
        (
            GRIB1_BASE,
            78,
            210,
            single,
            "(Pa) Isobaric surface",
            "(hPa) Isobaric surface",
        ),
        (
            NCEP_MEMBERS,
            NCEP,
            126,
            single,
            "(Pa) Isobaric level",
            "(hPa) Isobaric level",
        ),
        (
            GRIB1_BASE,
            ECMWF,
            20,
            single,
            "(K) Isothermal level",
            "(K) Isothermal level",
        ),
        (
            GRIB1_BASE,
            ECMWF,
            103,
            single,
            "(m) Specified altitude above MSL",
            "(m) Specified altitude above MSL",
        ),
        (
            GRIB1_BASE,
            ECMWF,
            105,
            single,
            "(m) Specified height above ground",
            "(m) Specified height above ground",
        ),
        (
            GRIB1_BASE,
            ECMWF,
            107,
            single,
            "(σ) Sigma level",
            "(σ) Sigma level",
        ),
        (
            GRIB1_BASE,
            ECMWF,
            109,
            single,
            "Hybrid level",
            "Hybrid level",
        ),
        (
            GRIB1_BASE,
            ECMWF,
            111,
            single,
            "(cm) Depth below land surface",
            "(cm) Depth below land surface",
        ),
        (
            GRIB1_BASE,
            ECMWF,
            113,
            single,
            "(K) Isentropic (theta) level",
            "(K) Isentropic (theta) level",
        ),
        (
            GRIB1_BASE,
            ECMWF,
            115,
            single,
            "(hPa) Level at specified pressure difference from ground",
            "(hPa) Level at specified pressure difference from ground",
        ),
        (
            GRIB1_BASE,
            ECMWF,
            117,
            single,
            "(PVU) Potential vorticity surface",
            "(PVU) Potential vorticity surface",
        ),
        (GRIB1_BASE, ECMWF, 119, single, "Eta level", "Eta level"),
        (
            GRIB1_BASE,
            ECMWF,
            125,
            single,
            "(cm) Specified height above ground (high precision)",
            "(cm) Specified height above ground (high precision)",
        ),
        (
            GRIB1_BASE,
            ECMWF,
            160,
            single,
            "(m) Depth below sea level",
            "(m) Depth below sea level",
        ),
        // A code the table does not name: its two octets are one value.
        (
            GRIB1_BASE,
            JMA,
            126,
            single,
            "Level type 126",
            "Level type 126",
        ),
        (
            GRIB1_BASE,
            ECMWF,
            101,
            top,
            "(kPa) Layer between two isobaric levels",
            "(hPa) Layer between two isobaric levels",
        ),
        (
            GRIB1_BASE,
            ECMWF,
            101,
            bottom,
            "(kPa) Layer between two isobaric levels",
            "(hPa) Layer between two isobaric levels",
        ),
        (
            GRIB1_BASE,
            ECMWF,
            101,
            single,
            "(kPa) Layer between two isobaric levels",
            "(hPa) Layer between two isobaric levels",
        ),
        (
            GRIB1_BASE,
            ECMWF,
            106,
            single,
            "(hm) Layer between two heights above ground",
            "(m) Layer between two heights above ground",
        ),
        (
            GRIB1_BASE,
            ECMWF,
            112,
            single,
            "(cm) Layer between two depths below land surface",
            "(cm) Layer between two depths below land surface",
        ),
        (
            GRIB1_BASE,
            ECMWF,
            121,
            single,
            "(hPa) Layer between two isobaric surfaces (high precision)",
            "(hPa) Layer between two isobaric surfaces (high precision)",
        ),
        (
            GRIB1_BASE,
            ECMWF,
            141,
            top,
            "(hPa) Layer between two isobaric surfaces (mixed precision)",
            "(hPa) Layer between two isobaric surfaces (mixed precision)",
        ),
        (
            NCEP_MEMBERS,
            NCEP,
            236,
            single,
            "(dam) Layer between two depths below ocean surface",
            "(m) Layer between two depths below ocean surface",
        ),
    ];
    for &(base, centre, kind, value, level, shown) in cases {
        let what = format!("{centre} {kind} {value:#x}");
        let bytes = grib1_level(base, centre, kind, value);
        let session = Session::open(bytes.clone()).expect("the message opens");
        let info = session.message(0).expect("message 0");
        let listing = session.message_listing(0).expect("message 0");
        assert_eq!(info.level.as_deref(), Some(level), "{what}");
        assert_eq!(info.level, info.level_type, "{what}");
        assert_eq!(info.display_level.as_deref(), Some(shown), "{what}");
        assert_eq!(info.display_level, info.display_level_type, "{what}");
        assert_eq!(listing.level, info.level);
        assert_eq!(listing.display_level, info.display_level);

        // Beside a message at a level, it is a group of its own, its level
        // with no number.
        let mut real = bytes.clone();
        set1(&mut real, 11, 2, (30 << 8) | 85);
        let groups = grouped(file(&[real, bytes]));
        assert_partition(&groups, 2);
        assert_eq!(members(&groups), [vec![0], vec![1]], "{what}");
        let group = &groups[1];
        let reason = group.not_grouped.as_deref().expect("not grouped");
        assert!(
            reason.contains("level is coded missing"),
            "{what}: {reason}"
        );
        assert_eq!(labels(group, GroupDimensionKind::Level), [shown], "{what}");
        assert_eq!(numbers(group, GroupDimensionKind::Level), [None], "{what}");
        assert!(
            group.label.contains(&format!(" · {shown}")),
            "{what}: {}",
            group.label
        );
    }

    // One short of all ones is a value.
    let session =
        Session::open(grib1_level(GRIB1_BASE, ECMWF, 100, 0xFFFE)).expect("the message opens");
    let info = session.message(0).expect("message 0");
    assert_eq!(info.level.as_deref(), Some("65534"));
    let session = Session::open(grib1_level(GRIB1_BASE, ECMWF, 101, 0xFEFE)).expect("opens");
    let info = session.message(0).expect("message 0");
    assert_eq!(info.display_level.as_deref(), Some("2540 – 2540"));
}

/// A GRIB1 layer of type 141 (mixed precision) with both octets 0xFF is
/// missing whole, though its bottom octet alone would be 1100 − 255 =
/// 845 hPa (#2569). Octets 11 and 12 are one field, and all ones across it
/// codes the level missing, as for every layer type (ADR 0024). Type 121
/// is the control: its bottom octet is the same quantity, so 0xFF there is
/// also 845 hPa, and it reads missing whole too. eccodes 2.34.1 reads both
/// as `MISSING MISSING MISSING` (`grib_set -s
/// indicatorOfTypeOfLevel=141,topLevel=255,bottomLevel=255`, then `grib_get
/// -p level,topLevel,bottomLevel`). So the message panel shows the level
/// type with no 845, the message is a group of its own, and `vector_mismatch`
/// compares nothing. For 141 that includes a layer whose top is missing and
/// whose bottom is 1000 hPa, which a bottom read as 845 hPa would differ from.
#[test]
fn a_grib1_mixed_precision_layer_of_all_ones_is_missing_whole() {
    const ECMWF: u64 = 98;
    for (kind, shown) in [
        (
            141,
            "(hPa) Layer between two isobaric surfaces (mixed precision)",
        ),
        (
            121,
            "(hPa) Layer between two isobaric surfaces (high precision)",
        ),
    ] {
        let missing = grib1_level(GRIB1_BASE, ECMWF, kind, 0xFFFF);
        // A whole layer, 500 (or 1050) to 1000 hPa.
        let real = grib1_level(GRIB1_BASE, ECMWF, kind, (50 << 8) | 100);
        // Top missing (0xFF is a 141 top of 2550 hPa), bottom 1000 hPa.
        // Type 121 reads 0xFF as a top of 845 hPa, a whole layer.
        let half = grib1_level(GRIB1_BASE, ECMWF, kind, (0xFF << 8) | 100);
        let session = Session::open(file(&[real.clone(), missing.clone(), half.clone()]))
            .expect("the file opens");

        // The message panel: the level type, no number.
        let info = session.message(1).expect("message 1");
        assert_eq!(info.level, info.level_type, "{kind}");
        assert_eq!(info.display_level.as_deref(), Some(shown), "{kind}");
        assert_eq!(info.display_level, info.display_level_type, "{kind}");
        assert!(
            !info.display_level.unwrap_or_default().contains("845"),
            "{kind}"
        );

        // The groups: its own group, coded missing, with no number.
        let groups = grouped(file(&[real, missing]));
        assert_partition(&groups, 2);
        assert_eq!(members(&groups), [vec![0], vec![1]], "{kind}");
        let group = &groups[1];
        let reason = group.not_grouped.as_deref().expect("not grouped");
        assert!(
            reason.contains("level is coded missing"),
            "{kind}: {reason}"
        );
        assert_eq!(labels(group, GroupDimensionKind::Level), [shown], "{kind}");
        assert_eq!(numbers(group, GroupDimensionKind::Level), [None], "{kind}");

        // `vector_mismatch`: nothing to compare, either way round.
        for other in [0, 2] {
            for (u, v) in [(1, other), (other, 1)] {
                let note = session.vector_mismatch(u, v).expect("answers");
                assert_eq!(note.level, None, "{kind} {u} {v}");
            }
        }
    }
}

/// GRIB1 pressure layers run from the highest pressure, as GRIB2's do and
/// as `GroupDimension.values` says of a pressure level (#2364): a layer
/// between two isobaric levels (101, in kPa), between two isobaric surfaces
/// in high precision (121, each bound 1100 hPa minus its octet) and in mixed
/// precision (141, its top in kPa, its bottom 1100 hPa minus its octet), by
/// the top's pressure and then the bottom's. Before, they ran by the raw
/// octets, lowest first, which for 121 and for 141's bottom is the other way
/// round from pressure.
#[test]
fn grib1_pressure_layers_run_from_the_highest_pressure() {
    let ecmwf =
        |kind: u64, top: u64, bottom: u64| grib1_level(GRIB1_BASE, 98, kind, (top << 8) | bottom);
    let order = |kind: u64, layers: &[(u64, u64)]| {
        let messages: Vec<Vec<u8>> = layers
            .iter()
            .map(|&(top, bottom)| ecmwf(kind, top, bottom))
            .collect();
        let session = Session::open(file(&messages)).expect("the file opens");
        let groups = session.message_groups().expect("a file of messages");
        assert_partition(&groups, layers.len() as u32);
        assert_eq!(groups.len(), 1, "{kind}: {groups:?}");
        let group = &groups[0];
        // Each layer reads `<top> hPa to <bottom> hPa` (#2475).
        let names: Vec<String> = labels(group, GroupDimensionKind::Level)
            .iter()
            .map(|n| {
                n.strip_suffix(" hPa")
                    .expect("a layer's label")
                    .replace(" hPa to ", " – ")
            })
            .collect();
        // Each cell sits at its own message's level.
        for cell in &group.cells {
            let info = session.message(cell.message).expect("listed");
            assert_eq!(
                Some(&names[cell.at[0] as usize]),
                info.display_level.as_ref()
            );
        }
        (names, numbers(group, GroupDimensionKind::Level))
    };

    // 101: 50-100, 70-100 and 70-85 kPa.
    let (names, numbers) = order(101, &[(50, 100), (70, 85), (70, 100)]);
    assert_eq!(names, ["700 – 1000", "700 – 850", "500 – 1000"]);
    // The number is the top, eccodes' `level`, in hPa.
    assert_eq!(numbers, [Some(700.0), Some(700.0), Some(500.0)]);

    // 121: octets 100 / 50 are 1000 / 1050 hPa, 200 / 100 are 900 / 1000.
    let (names, _) = order(121, &[(100, 50), (200, 100), (100, 100)]);
    assert_eq!(names, ["1000 – 1050", "1000 – 1000", "900 – 1000"]);

    // 141: top 50 or 70 kPa, bottom octet 100 or 50 (1000 or 1050 hPa).
    let (names, _) = order(141, &[(50, 100), (70, 50), (50, 50), (70, 100)]);
    assert_eq!(
        names,
        ["700 – 1050", "700 – 1000", "500 – 1050", "500 – 1000"]
    );

    // An isobaric level still runs from the highest pressure.
    let groups = grouped(file(&[
        grib1_level(GRIB1_BASE, 98, 100, 500),
        grib1_level(GRIB1_BASE, 98, 100, 850),
    ]));
    assert_eq!(
        labels(&groups[0], GroupDimensionKind::Level),
        ["850 hPa", "500 hPa"]
    );
}

/// A GRIB1 layer that is not a pressure runs from the lowest value it reads,
/// as `GroupDimension.values` says (#2364), where the table counts its
/// bounds down from a constant: an isentropic layer (114, 475 K minus each
/// octet) and a sigma layer in high precision (128, 1.1 minus each octet in
/// thousandths). Before, the raw octets put them highest first.
#[test]
fn a_grib1_layer_counted_down_runs_from_the_lowest_value() {
    let at =
        |kind: u64, top: u64, bottom: u64| grib1_level(GRIB1_BASE, 98, kind, (top << 8) | bottom);
    let groups = grouped(file(&[at(114, 100, 50), at(114, 175, 100)]));
    assert_eq!(groups.len(), 1, "{groups:?}");
    assert_eq!(
        labels(&groups[0], GroupDimensionKind::Level),
        ["300–375 K isentropic", "375–425 K isentropic"]
    );
    // σ 0.9 to 1 and 0.85 to 0.9: the raw octets would put 0.9 to 1
    // first.
    let groups = grouped(file(&[at(128, 200, 100), at(128, 250, 200)]));
    assert_eq!(groups.len(), 1, "{groups:?}");
    let names = labels(&groups[0], GroupDimensionKind::Level);
    assert_eq!(names, ["0.85–0.9 σ", "0.9–1 σ"]);
    // A layer counted up runs the same way it did: 106, in hm, which
    // reads in m (#2497).
    let groups = grouped(file(&[at(106, 30, 0), at(106, 10, 0)]));
    let names = labels(&groups[0], GroupDimensionKind::Level);
    assert_eq!(names[0], "1000 m above ground to 0 m above ground");
}

/// A GRIB1 level's `GroupValue.number` is its value as its label reads it,
/// a layer's top, in the label's unit (#2364), for every level type of Code
/// Table 3 that takes a value at ECMWF, NCEP, JMA and DWD (NCEP's 126 and
/// 236 included, and a code the table does not name): so along the level
/// dimension the numbers run in the order of the labels, from the highest
/// pressure on an isobaric level or layer and from the lowest value on any
/// other. eccodes' `level` is the octets: 9900 for sigma 0.99, 100 for a
/// type 121 layer that reads `1000 – …` hPa, 50 for a 141 one that reads
/// `500 – …`. The message filter still compares eccodes' `level`.
#[test]
fn a_grib1_level_number_is_its_value_as_its_label_reads_it() {
    // Three values, none 2 or 10 (screen heights group apart) and none all
    // ones. A layer reads them as tops 1, 0 and 2.
    let values = [(1 << 8) | 16, 48, (2 << 8) | 5];
    let (mut singles, mut layers) = (0, 0);
    for centre in [98, 7, 34, 78] {
        let base = if centre == 7 {
            NCEP_MEMBERS
        } else {
            GRIB1_BASE
        };
        for kind in 0..=254u64 {
            let messages: Vec<Vec<u8>> = values
                .iter()
                .map(|&v| grib1_level(base, centre, kind, v))
                .collect();
            let session = Session::open(file(&messages)).expect("the file opens");
            let info = session.message(0).expect("message 0");
            if info.level.is_none() {
                continue;
            }
            let groups = session.message_groups().expect("groups");
            assert_eq!(groups.len(), 1, "{centre} {kind}: {groups:?}");
            let group = &groups[0];
            let labels = labels(group, GroupDimensionKind::Level);
            let numbers = numbers(group, GroupDimensionKind::Level);
            assert_eq!(labels.len(), 3, "{centre} {kind}: {labels:?}");
            // A pressure-difference layer (116) has no spaces at its dash,
            // and an isobaric or height layer names both surfaces (#2475).
            let layer = labels[0].contains('–') || labels[0].contains(" to ");
            if layer {
                layers += 1;
            } else {
                singles += 1;
            }
            for (label, number) in labels.iter().zip(&numbers) {
                let shown = label.split([' ', '–']).next();
                let shown: f64 = shown
                    .and_then(|t| t.parse().ok())
                    .unwrap_or_else(|| panic!("{centre} {kind}: a value: {label}"));
                assert_eq!(*number, Some(shown), "{centre} {kind}: {label}");
            }
            let n: Vec<f64> = numbers.iter().map(|n| n.expect("a number")).collect();
            let pressure = matches!(kind, 100 | 101 | 121 | 141)
                || (kind == 210 && centre != 7)
                || (kind == 126 && centre == 7);
            assert!(
                n.windows(2)
                    .all(|w| if pressure { w[0] > w[1] } else { w[0] < w[1] }),
                "{centre} {kind}: {labels:?} {n:?}"
            );
        }
    }
    // Every center over every type that takes a value: the named ones and
    // the codes the table does not name.
    assert_eq!((singles, layers), (884, 49));

    // The filter's `level` is still eccodes': a 121 layer's top octet.
    let session = Session::open(grib1_level(GRIB1_BASE, 98, 121, (100 << 8) | 50)).expect("opens");
    let group = &session.message_groups().expect("groups")[0];
    assert_eq!(numbers(group, GroupDimensionKind::Level), [Some(1000.0)]);
    let level =
        |l: &str| fieldglass::MessageFilter::new().level(fieldglass::KeyCondition::one_of([l]));
    assert_eq!(session.find_messages(&level("100")).expect("finds"), [0]);
    assert!(
        session
            .find_messages(&level("1000"))
            .expect("finds")
            .is_empty()
    );
}

/// A layer bound of 255 that Code Table 3 lets the bound take is a value,
/// not missing (#2364): NCEP's most unstable parcel layer, type 116 at 255
/// to 0 hPa above the ground (the CAPE and CIN of every NAM and GFS-era
/// GRIB1 file), reads `255 – 0` and groups with the other layers of its
/// type, its number 255. eccodes 2.34.1 marks every layer octet
/// `can_be_missing` and reads it as `MISSING-0`; this follows ON388 and
/// Code Table 3 (`fieldglass-grib1/tests/fixtures/NOTICE.md`, ADR 0024).
/// The message filter's `level` stays eccodes': no level for it.
#[test]
fn a_grib1_layer_bound_of_255_that_can_be_255_is_a_value() {
    let ncep = |kind: u64, value: u64| grib1_level(NCEP_MEMBERS, 7, kind, value);
    let session =
        Session::open(file(&[ncep(116, 0xFF << 8), ncep(116, 90 << 8)])).expect("the file opens");
    let info = session.message(0).expect("message 0");
    assert_eq!(info.level.as_deref(), Some("255 – 0"));
    assert_eq!(info.display_level.as_deref(), Some("255 – 0"));
    let groups = session.message_groups().expect("groups");
    assert_partition(&groups, 2);
    assert_eq!(members(&groups), [vec![1, 0]], "{groups:?}");
    let group = &groups[0];
    assert_eq!(group.not_grouped, None);
    assert_eq!(
        numbers(group, GroupDimensionKind::Level),
        [Some(90.0), Some(255.0)]
    );
    assert_eq!(
        labels(group, GroupDimensionKind::Level)[1],
        "255–0 hPa above ground",
        "{group:?}"
    );
    let level =
        |l: &str| fieldglass::MessageFilter::new().level(fieldglass::KeyCondition::one_of([l]));
    assert!(
        session
            .find_messages(&level("255"))
            .expect("finds")
            .is_empty()
    );
    assert_eq!(session.find_messages(&level("90")).expect("finds"), [1]);

    // The other layer bounds that can be 255, one each way.
    for (kind, value, shown) in [
        (121, (0xFF << 8) | 50, "845 – 1050"),
        (141, (50 << 8) | 0xFF, "500 – 845"),
        (104, 0xFF << 8, "255 – 0"),
        (112, 0xFF, "0 – 255"),
        (114, 0xFF << 8, "220 – 475"),
        (128, 0xFF << 8, "0.845 – 1.100"),
    ] {
        let session = Session::open(grib1_level(GRIB1_BASE, 98, kind, value)).expect("opens");
        let info = session.message(0).expect("message 0");
        assert_eq!(info.level.as_deref(), Some(shown), "{kind}");
        let groups = session.message_groups().expect("groups");
        assert_eq!(groups[0].not_grouped, None, "{kind}");
    }
    // Where 255 is no value the bound can take, one bound of 0xFF is missing.
    for (kind, value) in [
        (101, 0xFF << 8),
        (101, 50 << 8 | 0xFF),
        (108, 0xFF << 8),
        (120, 50 << 8 | 0xFF),
        (141, 0xFF << 8),
    ] {
        let session = Session::open(grib1_level(GRIB1_BASE, 98, kind, value)).expect("opens");
        let info = session.message(0).expect("message 0");
        assert_eq!(info.level, info.level_type, "{kind} {value:#x}");
    }
}

/// GRIB1's pressure differences from the ground (Code Table 3 types 115 and
/// 116) read as GRIB2's type 108 does, `255–0 hPa above ground` (#2422). A
/// value coded missing still reads as the level type.
#[test]
fn a_grib1_pressure_difference_from_the_ground_reads_compactly() {
    let label = |kind: u64, value: u64| {
        let groups = grouped(grib1_level(GRIB1_BASE, 98, kind, value));
        let label = groups[0].label.clone();
        label
            .split_once(" · ")
            .map_or(label.clone(), |(_, level)| level.to_string())
    };
    // NCEP's most unstable parcel layer, octets 255 and 0.
    assert_eq!(label(116, 0xFF00), "255–0 hPa above ground");
    assert_eq!(label(116, (90 << 8) | 30), "90–30 hPa above ground");
    assert_eq!(label(115, 30), "30 hPa above ground");
    // Coded missing: not grouped, and named by its type as before.
    for (kind, name) in [
        (116, "(hPa) Layer between two pressure difference levels"),
        (
            115,
            "(hPa) Level at specified pressure difference from ground",
        ),
    ] {
        let missing = label(kind, 0xFFFF);
        assert!(missing.starts_with(name), "{kind}: {missing}");
        assert!(!missing.contains("above ground"), "{kind}: {missing}");
    }
}

/// A GRIB2 level whose Code Table 4.5 name ends in a unit reads compactly,
/// its value then its unit, as an isobaric level reads `850 hPa` (#2427):
/// a GFS soil layer (type 106) `0–0.1 m below ground`, not `0 Depth below
/// land surface (m) to 0.1 Depth below land surface (m)`; an isentropic
/// level (107) `320 K isentropic`; a potential vorticity surface (109),
/// which §4 states in K m² kg⁻¹ s⁻¹, in PVU (10⁻⁶ of that), `2 PVU`; an
/// isothermal level (20) `263 K isotherm`; a depth below the sea or a water
/// surface (160, 161) as a soil depth reads. A mixed-layer parcel's
/// departure level (18) and a level at a threshold (13, 19, 21 to 25) put
/// the value in the sentence. A cloud base or top (11, 12, 26, 27), a mixed
/// layer depth (117) and a radius from the Sun (30) read in meters, and an
/// ocean level at a difference from the near-surface value (169 to 171)
/// puts it in the sentence (#2475). A type with no compact form, 172 among
/// them, keeps the value then the table's name, and a surface that names a
/// place (14 to 17, the level of free convection and the like) keeps its
/// name.
#[test]
fn a_level_whose_name_ends_in_a_unit_reads_compactly() {
    let messages = split(GFS);
    // Message 8 on a first surface (type, scale factor, value) and a second,
    // or none.
    let at = |first: (u64, u64, u64), second: Option<(u64, u64, u64)>| {
        let mut message = messages[8].clone();
        let (kind, scale, value) = first;
        set2(&mut message, 4, 23, 1, kind);
        set2(&mut message, 4, 24, 1, scale);
        set2(&mut message, 4, 25, 4, value);
        let (kind, scale, value) = second.unwrap_or((255, 255, 0xFFFF_FFFF));
        set2(&mut message, 4, 29, 1, kind);
        set2(&mut message, 4, 30, 1, scale);
        set2(&mut message, 4, 31, 4, value);
        message
    };
    // The level, as a group of one names it after its parameter.
    let level = |message: Vec<u8>| {
        let groups = grouped(message);
        let label = groups[0].label.clone();
        label
            .strip_prefix("U-component of wind · ")
            .unwrap_or_else(|| panic!("{label}"))
            .to_string()
    };
    // A surface's type, scale factor and value.
    type At = (u64, u64, u64);
    let cases: &[(At, Option<At>, &str)] = &[
        // GFS's four soil layers: 0-0.1, 0.1-0.4, 0.4-1 and 1-2 m.
        ((106, 0, 0), Some((106, 1, 1)), "0–0.1 m below ground"),
        ((106, 1, 1), Some((106, 1, 4)), "0.1–0.4 m below ground"),
        ((106, 1, 4), Some((106, 0, 1)), "0.4–1 m below ground"),
        ((106, 0, 1), Some((106, 0, 2)), "1–2 m below ground"),
        ((106, 2, 5), None, "0.05 m below ground"),
        ((107, 0, 320), None, "320 K isentropic"),
        ((107, 0, 300), Some((107, 0, 320)), "300–320 K isentropic"),
        // GFS writes ±2 PVU as 2000 at scale factor 9.
        ((109, 9, 2_000), None, "2 PVU"),
        ((109, 6, 15), None, "15 PVU"),
        ((109, 7, 15), None, "1.5 PVU"),
        ((20, 0, 263), None, "263 K isotherm"),
        ((20, 0, 263), Some((20, 0, 273)), "263–273 K isotherms"),
        ((160, 0, 10), None, "10 m below sea level"),
        ((160, 0, 0), Some((160, 0, 10)), "0–10 m below sea level"),
        ((161, 1, 25), None, "2.5 m below water surface"),
        (
            (18, 0, 9_000),
            None,
            "Departure level of a 90 hPa mixed-layer parcel",
        ),
        (
            (19, 0, 50),
            None,
            "Lowest level where cloud cover exceeds 50%",
        ),
        (
            (13, 0, 50),
            None,
            "Lowest level where vertically integrated cloud cover exceeds 50%",
        ),
        (
            (21, 3, 1),
            None,
            "Lowest level where mass density exceeds 0.001 kg m-3",
        ),
        (
            (22, 3, 1),
            None,
            "Highest level where mass density exceeds 0.001 kg m-3",
        ),
        (
            (23, 0, 5),
            None,
            "Lowest level where air concentration exceeds 5 Bq m-3",
        ),
        (
            (24, 0, 5),
            None,
            "Highest level where air concentration exceeds 5 Bq m-3",
        ),
        (
            (25, 0, 18),
            None,
            "Highest level where radar reflectivity exceeds 18 dBZ",
        ),
        // Two types in one layer name both, each compactly.
        (
            (106, 0, 0),
            Some((160, 0, 10)),
            "0 m below ground to 10 m below sea level",
        ),
        // An isobaric layer and one between two heights keep naming both
        // surfaces, as before.
        (
            (100, 0, 100_000),
            Some((100, 0, 85_000)),
            "1000 hPa to 850 hPa",
        ),
        (
            (103, 0, 0),
            Some((103, 0, 1_000)),
            "0 m above ground to 1000 m above ground",
        ),
        (
            (102, 0, 0),
            Some((102, 0, 1_000)),
            "0 m above sea level to 1000 m above sea level",
        ),
        // A cloud base or top, a mixed layer depth and a radius from the
        // Sun, each in meters (#2475).
        ((11, 0, 1_500), None, "1500 m cumulonimbus base"),
        ((12, 0, 9_000), None, "9000 m cumulonimbus top"),
        ((26, 0, 500), None, "500 m convective cloud layer base"),
        ((27, 1, 25), None, "2.5 m convective cloud layer top"),
        ((117, 0, 50), None, "50 m mixed layer depth"),
        (
            (30, 0, 700_000_000),
            None,
            "700000000 m from the center of the Sun",
        ),
        // A layer from a cloud's base to its top names both.
        (
            (11, 0, 1_500),
            Some((12, 0, 9_000)),
            "1500 m cumulonimbus base to 9000 m cumulonimbus top",
        ),
        // Two of one of these types are not one range.
        (
            (26, 0, 500),
            Some((26, 0, 800)),
            "500 m convective cloud layer base to 800 m convective cloud layer base",
        ),
        (
            (117, 0, 10),
            Some((117, 0, 50)),
            "10 m mixed layer depth to 50 m mixed layer depth",
        ),
        // An ocean level at a difference from the near-surface value.
        (
            (169, 2, 3),
            None,
            "Ocean level where water density (sigma-theta) differs from near-surface by 0.03 kg m-3",
        ),
        (
            (170, 1, 2),
            None,
            "Ocean level where water potential temperature differs from near-surface by 0.2 K",
        ),
        (
            (171, 4, 1),
            None,
            "Ocean level where vertical eddy diffusivity differs from near-surface by 0.0001 m2 s-1",
        ),
        // The fallback: a type with no compact form, its value then its name.
        // Code Table 4.5 states 172, a density difference, in m.
        (
            (172, 2, 3),
            None,
            "0.03 Ocean level defined by water density (rho) difference from near-surface to level (m)",
        ),
        ((105, 0, 30), None, "30 Hybrid level"),
        // A sigma level, whose unit Table 4.5 gives as the "sigma" value,
        // reads in σ as GRIB1's 107 does, and a layer of two as one range.
        ((104, 3, 995), None, "0.995 σ"),
        ((104, 2, 95), Some((104, 0, 1)), "0.95–1 σ"),
    ];
    for &(first, second, want) in cases {
        assert_eq!(level(at(first, second)), want, "{first:?} {second:?}");
    }

    // A group of potential vorticity surfaces states PVU in its labels, its
    // level type and its numbers, as GRIB1's 117 does; GFS writes -2 PVU
    // as -2000 at scale factor 9.
    let pv: Vec<Vec<u8>> = [(9, 2_000), (7, 15), (9, 0x8000_07D0)]
        .iter()
        .map(|&(scale, value)| at((109, scale, value), None))
        .collect();
    let session = Session::open(file(&pv)).expect("the file opens");
    let info = session.message(0).expect("message 0");
    assert_eq!(info.level.as_deref(), Some("0.000002"));
    assert_eq!(info.display_level.as_deref(), Some("2"));
    assert_eq!(
        info.display_level_type.as_deref(),
        Some("Potential vorticity surface (PVU)")
    );
    let groups = session.message_groups().expect("groups");
    assert_partition(&groups, 3);
    assert_eq!(groups.len(), 1, "{groups:?}");
    let group = &groups[0];
    assert_eq!(
        group.label,
        "U-component of wind · Potential vorticity surface (PVU)"
    );
    assert_eq!(
        group.display_level_type.as_deref(),
        Some("Potential vorticity surface (PVU)")
    );
    assert_eq!(
        labels(group, GroupDimensionKind::Level),
        ["-2 PVU", "1.5 PVU", "2 PVU"]
    );
    assert_eq!(
        numbers(group, GroupDimensionKind::Level),
        [Some(-2.0), Some(1.5), Some(2.0)]
    );

    // A group of the newly compact types states its level in the label's
    // unit, meters, in `display_level` and the numbers too (#2475).
    for (kind, words, name) in [
        (11, "m cumulonimbus base", "Cumulonimbus (CB) base (m)"),
        (12, "m cumulonimbus top", "Cumulonimbus (CB) top (m)"),
        (
            26,
            "m convective cloud layer base",
            "Convective cloud layer base (m)",
        ),
        (
            27,
            "m convective cloud layer top",
            "Convective cloud layer top (m)",
        ),
        (
            30,
            "m from the center of the Sun",
            "Specified radius from the centre of the Sun (m)",
        ),
        (117, "m mixed layer depth", "Mixed layer depth (m)"),
    ] {
        let heights: Vec<Vec<u8>> = [(1, 25), (0, 500)]
            .iter()
            .map(|&(scale, value)| at((kind, scale, value), None))
            .collect();
        // Two of one of these types are not one range.
        assert_eq!(
            level(at((kind, 0, 1), Some((kind, 0, 2)))),
            format!("1 {words} to 2 {words}"),
            "{kind}"
        );
        let session = Session::open(file(&heights)).expect("the file opens");
        let info = session.message(0).expect("message 0");
        assert_eq!(info.display_level.as_deref(), Some("2.5"), "{kind}");
        assert_eq!(info.display_level_type.as_deref(), Some(name), "{kind}");
        let groups = session.message_groups().expect("groups");
        assert_eq!(groups.len(), 1, "{kind}: {groups:?}");
        assert_eq!(
            labels(&groups[0], GroupDimensionKind::Level),
            [format!("2.5 {words}"), format!("500 {words}")],
            "{kind}"
        );
        assert_eq!(
            numbers(&groups[0], GroupDimensionKind::Level),
            [Some(2.5), Some(500.0)],
            "{kind}"
        );
    }

    // A group of four soil layers names its level type, and each value its
    // layer, from the top down.
    let soil: Vec<Vec<u8>> = [
        ((106, 0, 1), (106, 0, 2)),
        ((106, 0, 0), (106, 1, 1)),
        ((106, 1, 4), (106, 0, 1)),
        ((106, 1, 1), (106, 1, 4)),
    ]
    .iter()
    .map(|&(first, second)| at(first, Some(second)))
    .collect();
    let groups = grouped(file(&soil));
    assert_partition(&groups, 4);
    assert_eq!(groups.len(), 1, "{groups:?}");
    assert_eq!(
        groups[0].label,
        "U-component of wind · Depth below land surface (m)"
    );
    assert_eq!(
        labels(&groups[0], GroupDimensionKind::Level),
        [
            "0–0.1 m below ground",
            "0.1–0.4 m below ground",
            "0.4–1 m below ground",
            "1–2 m below ground"
        ]
    );
    assert_eq!(
        numbers(&groups[0], GroupDimensionKind::Level),
        [Some(0.0), Some(0.1), Some(0.4), Some(1.0)]
    );
}

/// GRIB1's equivalents read as GRIB2's do (#2427): a depth below the land
/// surface (Code Table 3 types 111 and 112, in cm), an isentropic level
/// (113, and 114, a layer counted down from 475 K), a potential vorticity
/// surface (117, in 10⁻⁹ K m² kg⁻¹ s⁻¹, so thousandths of a PVU), an
/// isothermal level (20, in hundredths of a kelvin) and a depth below sea
/// level (160). So do the rest of the types Code Table 3 gives a unit
/// (#2475): isobaric layers (101, 121, 141) and height layers (104, 106, in
/// hm, which read in m since #2497) name both surfaces, a sigma level (107)
/// reads in σ and a sigma layer (108, 128) as one range, a height in cm
/// (125), and NCEP's ocean isotherm (235) and depth layer (236). A value
/// coded missing still reads as the level type.
#[test]
fn a_grib1_level_with_a_unit_reads_compactly() {
    let label = |kind: u64, value: u64| {
        let groups = grouped(grib1_level(GRIB1_BASE, 98, kind, value));
        let label = groups[0].label.clone();
        label
            .split_once(" · ")
            .map_or(label.clone(), |(_, level)| level.to_string())
    };
    for (kind, value, want) in [
        (111, 10, "10 cm below ground"),
        (112, 10, "0–10 cm below ground"),
        (112, (10 << 8) | 40, "10–40 cm below ground"),
        (113, 320, "320 K isentropic"),
        // 475 K minus each octet.
        (114, (175 << 8) | 155, "300–320 K isentropic"),
        (117, 2_000, "2 PVU"),
        (117, 1_500, "1.5 PVU"),
        (117, 1, "0.001 PVU"),
        (20, 26_315, "263.15 K isotherm"),
        (20, 26_300, "263 K isotherm"),
        (20, 26_310, "263.1 K isotherm"),
        (160, 10, "10 m below sea level"),
        // The rest of the types Code Table 3 states a unit for (#2475).
        // 50 to 100 kPa, which reads in hPa.
        (101, (50 << 8) | 100, "500 hPa to 1000 hPa"),
        // 1100 hPa minus each octet.
        (121, (100 << 8) | 50, "1000 hPa to 1050 hPa"),
        // The top in kPa, the bottom 1100 hPa minus its octet.
        (141, (50 << 8) | 100, "500 hPa to 1000 hPa"),
        // In hm, which read in m (#2497).
        (
            104,
            (10 << 8) | 20,
            "1000 m above sea level to 2000 m above sea level",
        ),
        (
            106,
            (1 << 8) | 3,
            "100 m above ground to 300 m above ground",
        ),
        (107, 9_950, "0.995 σ"),
        (107, 10_000, "1 σ"),
        (108, (95 << 8) | 100, "0.95–1 σ"),
        // 1.1 minus each octet in thousandths: σ 0.9 to 1.
        (128, (200 << 8) | 100, "0.9–1 σ"),
        (125, 150, "150 cm above ground"),
    ] {
        assert_eq!(label(kind, value), want, "{kind} {value:#x}");
    }
    for (kind, name) in [
        (111, "(cm) Depth below land surface"),
        (113, "(K) Isentropic (theta) level"),
        (117, "(PVU) Potential vorticity surface"),
        (20, "(K) Isothermal level"),
        (160, "(m) Depth below sea level"),
        (101, "(hPa) Layer between two isobaric levels"),
        (104, "(m) Layer between two altitudes above MSL"),
        (106, "(m) Layer between two heights above ground"),
        (107, "(σ) Sigma level"),
        (108, "(σ) Layer between two sigma levels"),
        (
            121,
            "(hPa) Layer between two isobaric surfaces (high precision)",
        ),
        (125, "(cm) Specified height above ground (high precision)"),
        (128, "(σ) Layer between two sigma levels (high precision)"),
        (
            141,
            "(hPa) Layer between two isobaric surfaces (mixed precision)",
        ),
    ] {
        let missing = label(kind, 0xFFFF);
        assert!(missing.starts_with(name), "{kind}: {missing}");
    }

    // NCEP's local ocean isotherm (235, in tenths of a degree Celsius) and
    // layer below the ocean surface (236, in dam, read in m). Another center does not
    // define either, so there they keep the code.
    let at = |centre: u64, kind: u64, value: u64| {
        let groups = grouped(grib1_level(NCEP_MEMBERS, centre, kind, value));
        // After the parameter, before the member.
        let label = groups[0].label.clone();
        label.split(" · ").nth(1).unwrap_or(&label).to_string()
    };
    assert_eq!(at(7, 235, 265), "26.5 °C ocean isotherm");
    assert_eq!(at(7, 235, 260), "26 °C ocean isotherm");
    // In dam, which reads in m (#2497).
    assert_eq!(at(7, 236, 3), "0–30 m below ocean surface");
    for (kind, value) in [(235, 265), (236, 3)] {
        let other = at(98, kind, value);
        assert!(
            other.starts_with(&format!("{value} Level type {kind}")),
            "{other}"
        );
    }
    for (kind, name) in [
        (235, "(°C) Ocean isotherm level"),
        (236, "(m) Layer between two depths below ocean surface"),
    ] {
        let missing = at(7, kind, 0xFFFF);
        assert!(missing.starts_with(name), "{kind}: {missing}");
    }
}

/// `MessageInfo::display_level` writes a GRIB1 value Code Table 3 scales
/// without trailing zeros, as GRIB2's are written (#2475): a 2 PVU surface
/// reads `2`, not `2.000`, and a layer of two sigma levels `0.95 – 1`.
/// `MessageInfo::level` keeps the table's decimals.
#[test]
fn a_grib1_scaled_display_level_has_no_trailing_zeros() {
    const ECMWF: u64 = 98;
    for (base, centre, kind, value, level, shown) in [
        (GRIB1_BASE, ECMWF, 117, 2_000, "2.000", "2"),
        (GRIB1_BASE, ECMWF, 117, 1_500, "1.500", "1.5"),
        (GRIB1_BASE, ECMWF, 117, 1, "0.001", "0.001"),
        (GRIB1_BASE, ECMWF, 117, 0, "0.000", "0"),
        (GRIB1_BASE, ECMWF, 20, 26_315, "263.15", "263.15"),
        (GRIB1_BASE, ECMWF, 20, 26_300, "263.00", "263"),
        (GRIB1_BASE, ECMWF, 20, 26_310, "263.10", "263.1"),
        (GRIB1_BASE, ECMWF, 107, 9_950, "0.9950", "0.995"),
        (GRIB1_BASE, ECMWF, 119, 9_900, "0.9900", "0.99"),
        (
            GRIB1_BASE,
            ECMWF,
            108,
            (95 << 8) | 100,
            "0.95 – 1.00",
            "0.95 – 1",
        ),
        (
            GRIB1_BASE,
            ECMWF,
            120,
            (10 << 8) | 20,
            "0.10 – 0.20",
            "0.1 – 0.2",
        ),
        (
            GRIB1_BASE,
            ECMWF,
            128,
            (200 << 8) | 100,
            "0.900 – 1.000",
            "0.9 – 1",
        ),
        (NCEP_MEMBERS, 7, 235, 260, "26.0", "26"),
        // Whole numbers are unchanged.
        (GRIB1_BASE, ECMWF, 100, 850, "850", "850"),
        (GRIB1_BASE, ECMWF, 112, 10, "0 – 10", "0 – 10"),
        (GRIB1_BASE, ECMWF, 105, 100, "100", "100"),
    ] {
        let session = Session::open(grib1_level(base, centre, kind, value)).expect("opens");
        let info = session.message(0).expect("message 0");
        assert_eq!(info.level.as_deref(), Some(level), "{kind} {value:#x}");
        assert_eq!(
            info.display_level.as_deref(),
            Some(shown),
            "{kind} {value:#x}"
        );
        assert_eq!(info.display_level_type, info.level_type, "{kind}");
    }
    // A value coded missing still reads as its level type in both.
    let session = Session::open(grib1_level(GRIB1_BASE, ECMWF, 117, 0xFFFF)).expect("opens");
    let info = session.message(0).expect("message 0");
    assert_eq!(
        info.display_level.as_deref(),
        Some("(PVU) Potential vorticity surface")
    );
    assert_eq!(info.display_level, info.level);
}

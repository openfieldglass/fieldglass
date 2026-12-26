//! `Session::vector_mismatch`: whether the two fields arrows are drawn from
//! are at one level and time, from one run and one ensemble member, through
//! the real readers (#1140).
//!
//! The GRIB cases read `uv_mismatch.grib2`, `uv_mismatch.grib1`,
//! `uv_members.grib2`, `uv_members.grib1` and `uv_derived.grib2`, a u and
//! several v built from committed messages by
//! `tools/build_conformance_uv_fixtures.py` (see `fixtures/NOTICE.md`). The
//! cases the files do not hold, a GRIB2 layer and a surface that names a
//! place, rewrite a committed message in memory, as `vector_pairing.rs` does.
//! The Zarr stores are written in memory with the coordinates on their
//! variables.

// A build without one of these leaves out the tests that read it, and so
// leaves some helpers and fixtures here unused (#2394).
#![cfg_attr(
    not(all(feature = "grib1", feature = "grib2")),
    allow(dead_code, unused_imports)
)]

use fieldglass::{Session, VectorMismatch, VectorPairing};

const UV2: &[u8] = include_bytes!("fixtures/uv_mismatch.grib2");
const UV1: &[u8] = include_bytes!("fixtures/uv_mismatch.grib1");
const MEMBERS: &[u8] = include_bytes!("fixtures/uv_members.grib2");
const MEMBERS1: &[u8] = include_bytes!("fixtures/uv_members.grib1");
const DERIVED: &[u8] = include_bytes!("fixtures/uv_derived.grib2");
const GFS: &[u8] = include_bytes!("../../fieldglass-grib2/tests/fixtures/gfs_c255_latlon.grib2");

const TEN_M: &str = "10 m above ground";
const P850: &str = "850 hPa";
const GROUND: &str = "Ground or water surface";

fn pair(a: &str, b: &str) -> Option<[String; 2]> {
    Some([a.to_string(), b.to_string()])
}

fn mismatch(s: &Session, u: u32, v: u32) -> (Option<[String; 2]>, Option<[String; 2]>) {
    let m = s.vector_mismatch(u, v).expect("answers");
    (m.level, m.time)
}

#[cfg(feature = "grib2")]
#[test]
fn grib2_levels_and_times() {
    let s = Session::open(UV2.to_vec()).expect("opens");
    assert_eq!(s.count(), 14);
    assert_eq!(mismatch(&s, 0, 1), (None, None), "one level, one time");
    assert_eq!(mismatch(&s, 0, 2), (pair(TEN_M, P850), None), "two levels");
    assert_eq!(
        mismatch(&s, 0, 3),
        (None, pair("+204h", "+210h")),
        "two steps"
    );
    assert_eq!(
        mismatch(&s, 0, 4),
        (pair(TEN_M, P850), pair("+204h", "+210h")),
        "both"
    );
    // u's order first, whichever way round they are asked.
    assert_eq!(mismatch(&s, 2, 0), (pair(P850, TEN_M), None));
    // 10 m stated as 100 with scale factor 1 is the same height.
    assert_eq!(
        mismatch(&s, 0, 5),
        (None, None),
        "one height, two spellings"
    );
    // Valid at one instant, from two runs: two times, and both reference times
    // are said because they differ.
    assert_eq!(
        mismatch(&s, 0, 6),
        (
            None,
            pair("2012-03-02T06:00:00Z +204h", "2012-03-02T12:00:00Z +198h")
        ),
        "two runs"
    );
    let runs = s.vector_mismatch(0, 6).expect("answers").run;
    assert_eq!(runs, pair("2012-03-02T06:00:00Z", "2012-03-02T12:00:00Z"));
    for v in 1..6 {
        assert_eq!(
            s.vector_mismatch(0, v).expect("answers").run,
            None,
            "#{v}: one run"
        );
    }
    // 0.3 m stated as 3 with scale factor 1 and as 30 with scale factor 2 is
    // one height, compared on the codes, not on `0.30000000000000004`.
    assert_eq!(
        mismatch(&s, 7, 8),
        (None, None),
        "one height, two spellings"
    );
    assert_eq!(
        mismatch(&s, 7, 0),
        (pair("0.3 m above ground", TEN_M), None)
    );
    // The message list prints both spellings in their own decimals (#1844).
    let level = |i| s.message(i).expect("lists").level;
    assert_eq!(level(7).as_deref(), Some("0.3"), "3 at scale 1");
    assert_eq!(level(8).as_deref(), Some("0.3"), "30 at scale 2");
    assert_eq!(level(5).as_deref(), Some("10"), "100 at scale 1");
    // A surface that names a place against a height: the name, not a value.
    assert_eq!(mismatch(&s, 0, 9), (pair(TEN_M, GROUND), None));
    // Nothing to compare: a first surface coded missing, and a height whose
    // value is coded missing.
    assert_eq!(mismatch(&s, 0, 10), (None, None), "a missing surface");
    assert_eq!(mismatch(&s, 0, 11), (None, None), "a missing value");
    // A layer down to the ground: the ground's value octets mean nothing.
    assert_eq!(mismatch(&s, 12, 13), (None, None), "one layer");
    assert_eq!(
        mismatch(&s, 12, 0),
        (pair(&format!("{TEN_M} to {GROUND}"), TEN_M), None),
        "a layer is not its top alone"
    );
}

#[cfg(feature = "grib1")]
#[test]
fn grib1_levels_and_times() {
    let s = Session::open(UV1.to_vec()).expect("opens");
    assert_eq!(s.count(), 8);
    assert_eq!(mismatch(&s, 0, 1), (None, None));
    assert_eq!(mismatch(&s, 0, 2), (pair(TEN_M, P850), None));
    assert_eq!(mismatch(&s, 0, 3), (None, pair("+0h", "+6h")));
    assert_eq!(mismatch(&s, 0, 4), (pair(TEN_M, P850), pair("+0h", "+6h")));
    // Level type 1, the ground, takes no value: its octets are not compared.
    assert_eq!(mismatch(&s, 5, 6), (None, None), "one level, two octets");
    let ground = s.message(5).expect("5").level_type.expect("named");
    assert_eq!(mismatch(&s, 0, 5), (pair(TEN_M, &ground), None));
    // Level type 255 is coded missing (Table 3): nothing to compare.
    assert_eq!(mismatch(&s, 0, 7), (None, None), "a missing level");
    assert_eq!(mismatch(&s, 7, 0), (None, None), "the other way round");
}

/// Two members of one ensemble, by the perturbation number of template 4.1,
/// at one level and one time.
#[cfg(feature = "grib2")]
#[test]
fn grib2_ensemble_members() {
    let s = Session::open(MEMBERS.to_vec()).expect("opens");
    assert_eq!(s.count(), 3);
    let m = s.vector_mismatch(0, 1).expect("answers");
    assert_eq!(
        (m.level, m.time, m.run, m.ensemble),
        (None, None, None, None)
    );
    let m = s.vector_mismatch(0, 2).expect("answers");
    assert_eq!((m.level, m.time, m.run), (None, None, None));
    assert_eq!(m.ensemble, pair("1", "7"));
    // Not a member: nothing to compare.
    let two = Session::open([UV2, MEMBERS].concat()).expect("opens");
    assert_eq!(two.vector_mismatch(0, 16).expect("answers").ensemble, None);
}

/// Two members of one ensemble in GRIB1, from the center's PDS extension
/// (#1793): ECMWF's local definition 1 (octet 50) and NCEP's ensemble
/// extension (octets 42-43).
#[cfg(feature = "grib1")]
#[test]
fn grib1_ensemble_members() {
    let s = Session::open(MEMBERS1.to_vec()).expect("opens");
    assert_eq!(s.count(), 5);
    let m = s.vector_mismatch(0, 1).expect("answers");
    assert_eq!(
        (m.level, m.time, m.run, m.ensemble, m.derived_forecast),
        (None, None, None, None, None),
        "one ECMWF member"
    );
    let m = s.vector_mismatch(0, 2).expect("answers");
    assert_eq!((m.level, m.time, m.run), (None, None, None));
    assert_eq!(m.ensemble, pair("1", "7"), "two ECMWF members");
    assert_eq!(m.derived_forecast, None, "two members are `ensemble`'s");
    let m = s.vector_mismatch(3, 4).expect("answers");
    assert_eq!(m.ensemble, pair("1", "5"), "NCEP p1 and p5");
    // Not a member: nothing to compare.
    let two = Session::open([UV1, MEMBERS1].concat()).expect("opens");
    assert_eq!(two.vector_mismatch(0, 10).expect("answers").ensemble, None);
}

const MEAN: &str = "the unweighted mean of all members";

/// A derived forecast of templates 4.2 and 4.12 (Code Table 4.7) against a
/// member, or against a derived forecast of another kind (#1794). The other
/// fields are unchanged.
#[cfg(all(feature = "grib1", feature = "grib2"))]
#[test]
fn grib2_derived_forecasts() {
    let s = Session::open(DERIVED.to_vec()).expect("opens");
    assert_eq!(s.count(), 7);
    let derived = |u, v| s.vector_mismatch(u, v).expect("answers").derived_forecast;
    assert_eq!(derived(0, 1), None, "the mean against the mean");
    let m = s.vector_mismatch(0, 2).expect("answers");
    assert_eq!(
        m.derived_forecast,
        pair(MEAN, "member 7"),
        "against a member"
    );
    assert_eq!(
        (m.level, m.time, m.run, m.ensemble),
        (None, None, None, None)
    );
    assert_eq!(derived(2, 0), pair("member 7", MEAN), "u's first");
    assert_eq!(
        derived(0, 3),
        pair(MEAN, "the spread of all members"),
        "the mean against the spread"
    );
    // Coded missing (255): nothing to compare.
    assert_eq!(derived(0, 4), None, "a missing derived forecast");
    assert_eq!(derived(4, 2), None, "the other way round");
    // Template 4.12 states its derived forecast as 4.2 does. Its window is a
    // time, said in `time`, not here.
    let m = s.vector_mismatch(0, 5).expect("answers");
    assert_eq!(m.derived_forecast, None, "one mean, two templates");
    assert!(m.time.is_some(), "the window is a time apart");
    assert_eq!(
        derived(6, 5),
        pair("member 1", MEAN),
        "a member against 4.12"
    );
    // Two members are the `ensemble` field's, as before.
    let m = s.vector_mismatch(6, 2).expect("answers");
    assert_eq!((m.derived_forecast, m.ensemble), (None, pair("1", "7")));
    // A field of no ensemble states neither: nothing to compare.
    let two = Session::open([UV2, DERIVED].concat()).expect("opens");
    assert_eq!(
        two.vector_mismatch(1, 14)
            .expect("answers")
            .derived_forecast,
        None
    );
    assert_eq!(
        two.vector_mismatch(14, 1)
            .expect("answers")
            .derived_forecast,
        None
    );
    // A member against a member, and every pair of the other files: no note.
    for (bytes, count) in [(UV2, 14), (UV1, 8), (MEMBERS, 3)] {
        let s = Session::open(bytes.to_vec()).expect("opens");
        for v in 0..count {
            assert_eq!(
                s.vector_mismatch(0, v).expect("answers").derived_forecast,
                None
            );
        }
    }
}

/// The parameters' answer does not move: every v here is the u's partner,
/// whatever its level or time (#1140, 2026-11-06 triage).
#[cfg(all(feature = "grib1", feature = "grib2"))]
#[test]
fn the_pairing_answer_is_unchanged() {
    // Each file's u messages; every other message is a v.
    for (bytes, count, us) in [
        (UV2, 14, &[0, 7, 12][..]),
        (UV1, 8, &[0][..]),
        (MEMBERS, 3, &[0][..]),
        (DERIVED, 7, &[0, 6][..]),
    ] {
        let s = Session::open(bytes.to_vec()).expect("opens");
        for &u in us {
            for v in (1..count).filter(|v| !us.contains(v)) {
                assert_eq!(
                    s.vector_pairing(u, v).expect("answers"),
                    VectorPairing::Recognized,
                    "#{u} with #{v}"
                );
            }
        }
    }
}

#[cfg(feature = "grib2")]
#[test]
fn an_index_past_the_end_is_refused() {
    let s = Session::open(UV2.to_vec()).expect("opens");
    for (u, v) in [(0, 14), (14, 0)] {
        assert!(
            matches!(
                s.vector_mismatch(u, v),
                Err(fieldglass::Error::NoSuchMessage {
                    index: 14,
                    count: 14
                })
            ),
            "{u} with {v}"
        );
    }
    let z = Session::open_store(store(&[("u", &["lat", "lon"], None)], &[])).expect("opens");
    assert!(matches!(
        z.vector_mismatch(0, 3),
        Err(fieldglass::Error::NoSuchMessage { index: 3, .. })
    ));
}

/// The offset of a GRIB2 message's section `number`.
fn grib2_section(msg: &[u8], number: u8) -> usize {
    let mut at = 16;
    while &msg[at..at + 4] != b"7777" {
        if msg[at + 4] == number {
            return at;
        }
        at += u32::from_be_bytes(msg[at..at + 4].try_into().expect("four bytes")) as usize;
    }
    panic!("no section {number}");
}

/// The GFS message with its two fixed surfaces (§4 octets 23-28 and 29-34)
/// rewritten, each as type, scale factor and scaled value.
fn gfs_at(first: (u8, u8, u32), second: (u8, u8, u32)) -> Vec<u8> {
    let mut msg = GFS.to_vec();
    let s4 = grib2_section(&msg, 4);
    for (at, (kind, scale, value)) in [(s4 + 22, first), (s4 + 28, second)] {
        msg[at] = kind;
        msg[at + 1] = scale;
        msg[at + 2..at + 6].copy_from_slice(&value.to_be_bytes());
    }
    msg
}

/// A GRIB2 layer is both its surfaces, so two layers with one top and two
/// bottoms are two levels, and the note says the bottoms.
#[cfg(feature = "grib2")]
#[test]
fn a_grib2_layer_is_compared_by_both_surfaces() {
    let s = Session::open(
        [
            gfs_at((100, 0, 100_000), (100, 0, 85_000)),
            gfs_at((100, 0, 100_000), (100, 0, 50_000)),
            gfs_at((100, 0, 100_000), (100, 0, 85_000)),
        ]
        .concat(),
    )
    .expect("opens");
    assert_eq!(
        mismatch(&s, 0, 1),
        (pair("1000 hPa to 850 hPa", "1000 hPa to 500 hPa",), None)
    );
    assert_eq!(mismatch(&s, 0, 2), (None, None));
}

/// A second surface whose value is coded missing, its scale factor (§4
/// octet 30) or scaled value (octets 31-34) all ones, leaves the layer's
/// bottom unknown, not the level: the first surfaces are still compared and
/// a mismatch is said (#2500). The note leaves the unknown bottom out, as
/// the message panel's level does and as eccodes 2.34.1's `level` key reads
/// only the first surface. Two levels that differ only there are not said
/// to differ.
#[cfg(feature = "grib2")]
#[test]
fn a_second_surface_coded_missing_leaves_the_first_compared() {
    const P500: &str = "500 hPa";
    let missing_scale = (100, 0xFF, 85_000);
    let missing_value = (100, 0, u32::MAX);
    let both_missing = (100, 0xFF, u32::MAX);
    let no_second = (255, 0xFF, u32::MAX);
    for (name, second) in [
        ("a missing scale", missing_scale),
        ("a missing value", missing_value),
        ("both missing", both_missing),
        ("type 255", no_second),
    ] {
        let s = Session::open(
            [
                gfs_at((100, 0, 50_000), second),
                gfs_at((100, 0, 85_000), second),
            ]
            .concat(),
        )
        .expect("opens");
        // The message panel reads the first surface alone, as before.
        let level = |i| s.message(i).expect("lists").display_level;
        assert_eq!(level(0).as_deref(), Some("500"), "{name}");
        assert_eq!(level(1).as_deref(), Some("850"), "{name}");
        assert_eq!(mismatch(&s, 0, 1), (pair(P500, P850), None), "{name}");
        assert_eq!(mismatch(&s, 1, 0), (pair(P850, P500), None), "{name}");
    }

    // Against a valid layer: the first surfaces still differ, and the known
    // layer reads whole.
    let layer = (100, 0, 100_000);
    let s = Session::open(
        [
            gfs_at((100, 0, 50_000), both_missing),
            gfs_at((100, 0, 85_000), layer),
            gfs_at((100, 0, 50_000), (100, 0, 92_500)),
        ]
        .concat(),
    )
    .expect("opens");
    assert_eq!(
        mismatch(&s, 0, 1),
        (pair(P500, "850 hPa to 1000 hPa"), None),
        "one bottom unknown"
    );
    // Two valid layers whose bottoms differ as well as their tops.
    assert_eq!(
        mismatch(&s, 2, 1),
        (pair("500 hPa to 925 hPa", "850 hPa to 1000 hPa"), None),
        "two valid layers"
    );

    // One first surface, and seconds that differ only where one is unknown:
    // nothing to say.
    let s = Session::open(
        [
            gfs_at((100, 0, 50_000), missing_scale),
            gfs_at((100, 0, 50_000), missing_value),
            gfs_at((100, 0, 50_000), both_missing),
            gfs_at((100, 0, 50_000), no_second),
            gfs_at((100, 0, 50_000), layer),
        ]
        .concat(),
    )
    .expect("opens");
    for u in 0..3 {
        for v in 0..5 {
            assert_eq!(mismatch(&s, u, v), (None, None), "#{u} against #{v}");
            assert_eq!(mismatch(&s, v, u), (None, None), "#{v} against #{u}");
        }
    }
    // A known second surface is still compared: a single level is not a
    // layer.
    assert_eq!(
        mismatch(&s, 3, 4),
        (pair(P500, "500 hPa to 1000 hPa"), None),
        "a level and a layer"
    );

    // The unknown bottom's type is still compared: a layer down to an
    // isobaric surface is not one down to a height, whatever either value.
    let s = Session::open(
        [
            gfs_at((100, 0, 50_000), both_missing),
            gfs_at((100, 0, 50_000), (103, 0, 10)),
            gfs_at((100, 0, 50_000), (103, 0xFF, u32::MAX)),
            gfs_at((100, 0, 50_000), (1, 0, 0)),
        ]
        .concat(),
    )
    .expect("opens");
    // The two tops read alike, so the unknown bottom is named: leaving it
    // out would say u is a single level.
    let unknown_isobaric = "500 hPa to isobaric surface, value missing";
    assert_eq!(
        mismatch(&s, 0, 1),
        (pair(unknown_isobaric, "500 hPa to 10 m above ground"), None),
        "an unknown bottom and a known one of another type"
    );
    assert_eq!(
        mismatch(&s, 1, 0),
        (pair("500 hPa to 10 m above ground", unknown_isobaric), None),
        "the other way round"
    );
    // A layer down to the ground, a surface that names a place.
    let to_ground = format!("500 hPa to {GROUND}");
    assert_eq!(
        mismatch(&s, 0, 3),
        (pair(unknown_isobaric, &to_ground), None),
        "an unknown bottom and the ground"
    );
    assert_eq!(
        mismatch(&s, 3, 0),
        (pair(&to_ground, unknown_isobaric), None),
        "the ground the other way round"
    );
    // Both bottoms unknown: the labels would read alike, so each names its
    // bottom's type.
    let two_unknown = pair(
        "500 hPa to isobaric surface, value missing",
        "500 hPa to specified height above ground, value missing",
    );
    assert_eq!(
        mismatch(&s, 0, 2),
        (two_unknown, None),
        "two unknown bottoms"
    );
    // An unknown bottom of a height against a known height: one level.
    assert_eq!(mismatch(&s, 2, 1), (None, None), "one type, one unknown");
}

/// A first surface whose type takes a value and whose scale factor (§4
/// octet 24) or scaled value (octets 25-28) is all ones, beside a second
/// surface that states a value, is a layer whose top is unknown and whose
/// bottom is not (#2534), as a GRIB1 layer with its top coded missing is
/// (#2514). FM 92 codes the one value missing, not the layer, and eccodes
/// 2.34.1 keeps the second surface: `typeOfLevel=isobaricLayer`,
/// `bottomLevel=850` for each of the three first surfaces here (its `level`
/// reads 500 for the missing scale and 0 for a missing value, taking a
/// missing octet as 0). So the first surface's type and the second surface
/// are compared, and the label names the missing end as GRIB1's does.
#[cfg(feature = "grib2")]
#[test]
fn a_first_surface_coded_missing_compares_a_stated_second() {
    let p850 = (100, 0, 85_000);
    let p700 = (100, 0, 70_000);
    let none = (255, 0xFF, u32::MAX);
    for (name, first) in [
        ("a missing scale", (100, 0xFF, 50_000)),
        ("a missing value", (100, 0, u32::MAX)),
        ("both missing", (100, 0xFF, u32::MAX)),
    ] {
        let s = Session::open(
            [
                gfs_at(first, p850),
                gfs_at(first, p700),
                gfs_at((100, 0, 50_000), p850),
                gfs_at((100, 0, 50_000), (100, 0, 100_000)),
                gfs_at((100, 0, 85_000), none),
                gfs_at((100, 0, 50_000), (100, 0xFF, u32::MAX)),
                gfs_at((100, 0, 50_000), (103, 0xFF, u32::MAX)),
                gfs_at((103, 0, u32::MAX), p850),
                gfs_at(first, (103, 0, 10)),
                gfs_at((103, 0, 10), p850),
            ]
            .concat(),
        )
        .expect("opens");
        let both = |u, v, want: Option<[String; 2]>| {
            assert_eq!(
                mismatch(&s, u, v),
                (want.clone(), None),
                "{name}: #{u} #{v}"
            );
            let back = want.map(|[a, b]| [b, a]);
            assert_eq!(mismatch(&s, v, u), (back, None), "{name}: #{v} #{u}");
        };
        let top_missing = "850 hPa bottom, top missing";
        // Two bottoms: a mismatch that fails on master, where either missing
        // top gave `None`.
        both(0, 1, pair(top_missing, "700 hPa bottom, top missing"));
        // The known bottom against a valid layer to it: one level, whatever
        // the top. Against another bottom, the two labels.
        both(0, 2, None);
        both(0, 3, pair(top_missing, "500 hPa to 1000 hPa"));
        // A single level at the bottom's value is not a layer.
        both(0, 4, pair(top_missing, P850));
        // Against a layer whose bottom is unknown, nothing is left to compare
        // but the types, which agree here and differ below.
        both(0, 5, None);
        both(0, 6, pair(top_missing, "500 hPa"));
        // The first surface's type is compared, and named when it is not the
        // second's.
        both(
            0,
            7,
            pair(
                top_missing,
                "850 hPa bottom, specified height above ground top missing",
            ),
        );
        both(
            0,
            8,
            pair(
                top_missing,
                "10 m above ground bottom, isobaric surface top missing",
            ),
        );
        // A valid layer to the same bottom from another type of surface.
        both(0, 9, pair(top_missing, "10 m above ground to 850 hPa"));
        // A message with its top unknown against itself.
        both(0, 0, None);
    }

    // With no second value stated there is still nothing to compare: a
    // single level with its value coded missing, or both ends unknown.
    let s = Session::open(
        [
            gfs_at((100, 0xFF, 50_000), none),
            gfs_at((100, 0, u32::MAX), (100, 0, u32::MAX)),
            gfs_at((100, 0, 85_000), none),
            gfs_at((100, 0, 50_000), p850),
            gfs_at((255, 0xFF, u32::MAX), p850),
        ]
        .concat(),
    )
    .expect("opens");
    // A first surface coded missing (type 255) is no layer top either: that
    // is the level itself, whatever the second surface states.
    for (u, v) in [(0, 2), (0, 3), (1, 2), (1, 3), (4, 0), (4, 2), (4, 3)] {
        assert_eq!(mismatch(&s, u, v), (None, None), "#{u} #{v}");
        assert_eq!(mismatch(&s, v, u), (None, None), "#{v} #{u}");
    }
}

/// A surface that names a place (Code Table 4.5's 1, the ground) is the same
/// level whatever value octets it carries: both read "Ground or water
/// surface", so there is nothing to say.
#[cfg(feature = "grib2")]
#[test]
fn a_named_surface_is_one_level_whatever_its_value() {
    let missing = (255, 255, u32::MAX);
    let s = Session::open([gfs_at((1, 0, 0), missing), gfs_at((1, 0, 7), missing)].concat())
        .expect("opens");
    assert_eq!(s.message(1).expect("1").level.as_deref(), Some(GROUND));
    assert_eq!(mismatch(&s, 0, 1), (None, None));
}

/// A Zarr v2 store of 2 × 2 fields over `lat` and `lon`. Each variable is
/// `(name, dimensions, coordinates attribute)`; each coordinate is
/// `(name, dimensions, values, attributes)`, a 0-D array when its dimension
/// list is empty and an axis of that many values otherwise.
type Coordinate<'a> = (&'a str, &'a [&'a str], &'a [f64], serde_json::Value);

fn store(
    variables: &[(&str, &[&str], Option<&str>)],
    coordinates: &[Coordinate<'_>],
) -> fieldglass::MemoryObjects {
    let array = |shape: &str, chunks: &str| {
        format!(
            r#"{{"zarr_format":2,"shape":{shape},"chunks":{chunks},"dtype":"<f8","compressor":null,"fill_value":null,"order":"C","filters":null}}"#
        )
        .into_bytes()
    };
    let f64s = |v: &[f64]| v.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>();
    let mut objects = vec![
        (".zgroup".to_string(), br#"{"zarr_format":2}"#.to_vec()),
        ("lat/.zarray".to_string(), array("[2]", "[2]")),
        (
            "lat/.zattrs".to_string(),
            br#"{"_ARRAY_DIMENSIONS":["lat"],"units":"degrees_north"}"#.to_vec(),
        ),
        ("lat/0".to_string(), f64s(&[10.0, 20.0])),
        ("lon/.zarray".to_string(), array("[2]", "[2]")),
        (
            "lon/.zattrs".to_string(),
            br#"{"_ARRAY_DIMENSIONS":["lon"],"units":"degrees_east"}"#.to_vec(),
        ),
        ("lon/0".to_string(), f64s(&[30.0, 40.0])),
    ];
    for (name, dims, values, attrs) in coordinates {
        let mut attrs = attrs.clone();
        attrs["_ARRAY_DIMENSIONS"] = serde_json::json!(dims);
        let shape = if dims.is_empty() {
            "[]".to_string()
        } else {
            format!("[{}]", values.len())
        };
        objects.push((format!("{name}/.zarray"), array(&shape, &shape)));
        objects.push((format!("{name}/.zattrs"), attrs.to_string().into_bytes()));
        objects.push((format!("{name}/0"), f64s(values)));
    }
    let length = |dim: &str| {
        coordinates
            .iter()
            .find(|(name, dims, ..)| *name == dim && dims == &[dim])
            .map_or(1, |(_, _, values, _)| values.len())
    };
    for (name, dims, coordinates) in variables {
        let mut attrs = serde_json::json!({ "_ARRAY_DIMENSIONS": dims });
        if let Some(c) = coordinates {
            attrs["coordinates"] = (*c).into();
        }
        let shape: Vec<usize> = dims
            .iter()
            .map(|d| {
                if matches!(*d, "lat" | "lon") {
                    2
                } else {
                    length(d)
                }
            })
            .collect();
        let cells = shape.iter().product();
        let shape = serde_json::to_string(&shape).expect("a shape");
        let chunk = vec!["0"; dims.len()].join(".");
        objects.push((format!("{name}/.zarray"), array(&shape, &shape)));
        objects.push((format!("{name}/.zattrs"), attrs.to_string().into_bytes()));
        objects.push((format!("{name}/{chunk}"), f64s(&vec![1.0; cells])));
    }
    fieldglass::MemoryObjects::from_iter(objects)
}

/// The held coordinates of a variable: a CF scalar coordinate its
/// `coordinates` attribute names, and an axis of length 1.
#[test]
fn a_store_compares_the_coordinates_each_variable_is_held_at() {
    use serde_json::json;
    let height = json!({ "units": "m", "positive": "up", "standard_name": "height" });
    let feet = json!({ "units": "ft", "positive": "up", "standard_name": "height" });
    let member = json!({ "standard_name": "realization", "units": "1" });
    let pressure = json!({ "units": "Pa", "standard_name": "air_pressure" });
    let time = json!({ "units": "hours since 2000-01-01 00:00:00", "standard_name": "time" });
    let s = Session::open_store(store(
        &[
            ("u10", &["lat", "lon"], Some("height time")),
            ("v10", &["lat", "lon"], Some("height time")),
            ("v850", &["lat", "lon"], Some("plev time")),
            ("v10_later", &["lat", "lon"], Some("height later")),
            // 10 again, in feet: one number, two heights.
            ("v10ft", &["lat", "lon"], Some("height_ft time")),
            ("u_m1", &["lat", "lon"], Some("height time member1")),
            ("v_m1", &["lat", "lon"], Some("height time member1")),
            ("v_m7", &["lat", "lon"], Some("height time member7")),
            // The same as `v850`, by an axis of length 1 rather than a scalar.
            ("v_axis", &["level", "lat", "lon"], Some("time")),
            // On two levels: the host's slice holds one, so the variable holds
            // none, and its first is not compared with `v850`'s 85000.
            ("u_levels", &["levels", "lat", "lon"], Some("time")),
            // Nothing held: there is nothing to compare.
            ("bare", &["lat", "lon"], None),
        ],
        &[
            ("height", &[], &[10.0], height),
            ("height_ft", &[], &[10.0], feet),
            ("member1", &[], &[1.0], member.clone()),
            ("member7", &[], &[7.0], member),
            ("plev", &[], &[85_000.0], pressure.clone()),
            ("level", &["level"], &[85_000.0], pressure.clone()),
            ("levels", &["levels"], &[10.0, 85_000.0], pressure),
            ("time", &[], &[6.0], time.clone()),
            ("later", &[], &[12.0], time),
        ],
    ))
    .expect("opens");
    let index = |name: &str| {
        s.variables()
            .iter()
            .find(|v| v.name == name)
            .unwrap_or_else(|| panic!("{name} is offered"))
            .index
    };
    let ask = |u: &str, v: &str| mismatch(&s, index(u), index(v));
    assert_eq!(ask("u10", "v10"), (None, None));
    assert_eq!(ask("u10", "v850"), (pair("10 m", "85000 Pa"), None));
    assert_eq!(
        ask("u10", "v10_later"),
        (
            None,
            pair(
                "6 hours since 2000-01-01 00:00:00",
                "12 hours since 2000-01-01 00:00:00"
            )
        )
    );
    assert_eq!(ask("u10", "v_axis"), (pair("10 m", "85000 Pa"), None));
    assert_eq!(
        ask("v850", "v_axis"),
        (None, None),
        "a scalar and an axis alike"
    );
    assert_eq!(ask("u10", "bare"), (None, None), "nothing to compare");
    assert_eq!(
        ask("u_levels", "v850"),
        (None, None),
        "an axis of two values is the slice's"
    );
    assert_eq!(ask("u_levels", "u10"), (None, None));
    assert_eq!(
        ask("u10", "v10ft"),
        (pair("10 m", "10 ft"), None),
        "units differ"
    );
    let members = |u: &str, v: &str| {
        let m = s.vector_mismatch(index(u), index(v)).expect("answers");
        (m.level, m.time, m.run, m.ensemble)
    };
    assert_eq!(members("u_m1", "v_m1"), (None, None, None, None));
    // A member number is worded bare, whatever units the coordinate states.
    assert_eq!(members("u_m1", "v_m7"), (None, None, None, pair("1", "7")));
    assert_eq!(
        members("u10", "v_m7"),
        (None, None, None, None),
        "u is no member"
    );
}

#[cfg(feature = "grib2")]
#[test]
fn the_wire_form() {
    let s = Session::open(UV2.to_vec()).expect("opens");
    let m: VectorMismatch = s.vector_mismatch(0, 4).expect("answers");
    assert_eq!(
        serde_json::to_value(&m).expect("serializes"),
        serde_json::json!({
            "level": [TEN_M, P850],
            "time": ["+204h", "+210h"],
            "run": null,
            "ensemble": null,
            "derivedForecast": null,
        })
    );
    assert_eq!(
        serde_json::to_value(s.vector_mismatch(0, 1).expect("answers")).expect("serializes"),
        serde_json::json!({ "level": null, "time": null, "run": null, "ensemble": null, "derivedForecast": null })
    );
    let d = Session::open(DERIVED.to_vec()).expect("opens");
    let wire = serde_json::to_value(d.vector_mismatch(0, 2).expect("answers")).expect("serializes");
    assert_eq!(
        wire["derivedForecast"],
        serde_json::json!([MEAN, "member 7"])
    );
}

/// The first message of `UV1` with its PDS level type (octet 10) and value
/// (octets 11-12) rewritten.
fn grib1_at(kind: u8, value: u16) -> Vec<u8> {
    let length = usize::from(UV1[4]) << 16 | usize::from(UV1[5]) << 8 | usize::from(UV1[6]);
    let mut msg = UV1[..length].to_vec();
    msg[8 + 9] = kind;
    msg[8 + 10..8 + 12].copy_from_slice(&value.to_be_bytes());
    msg
}

/// A GRIB1 level stated in pascals or kilopascals reads in hectopascals in
/// the note too (#2354): an isobaric surface in Pa (210) and a layer between
/// two isobaric levels in kPa (101), which names both surfaces as a GRIB2
/// isobaric layer does (#2475).
#[cfg(feature = "grib1")]
#[test]
fn a_grib1_level_in_pascals_is_named_in_hectopascals() {
    let s = Session::open(
        [
            grib1_at(210, 50),
            grib1_at(210, 7),
            grib1_at(101, (50 << 8) | 100),
            grib1_at(101, (70 << 8) | 100),
        ]
        .concat(),
    )
    .expect("opens");
    assert_eq!(mismatch(&s, 0, 1), (pair("0.5 hPa", "0.07 hPa"), None));
    assert_eq!(
        mismatch(&s, 2, 3),
        (pair("500 hPa to 1000 hPa", "700 hPa to 1000 hPa"), None)
    );
}

/// A GRIB1 level whose value is coded missing states no level to compare
/// (#2364), as a GRIB2 value coded missing does: 0xFFFF for a type that takes
/// one value. Before, type 100 at 0xFFFF read `65535 hPa` beside a real
/// level. A type 101 layer with 0xFF in one bound, where 255 kPa is no value
/// the bound can take, still compares its other bound (#2514), which agrees
/// here.
#[cfg(feature = "grib1")]
#[test]
fn a_grib1_level_coded_missing_is_not_compared() {
    let s = Session::open(
        [
            grib1_at(100, 850),
            grib1_at(100, 0xFFFF),
            grib1_at(210, 0xFFFF),
            grib1_at(101, (50 << 8) | 100),
            grib1_at(101, (0xFF << 8) | 100),
            grib1_at(101, (50 << 8) | 0xFF),
            grib1_at(105, 0xFFFF),
        ]
        .concat(),
    )
    .expect("opens");
    for missing in [1, 2, 6] {
        assert_eq!(mismatch(&s, 0, missing), (None, None), "message {missing}");
    }
    for missing in [4, 5] {
        assert_eq!(mismatch(&s, 3, missing), (None, None), "message {missing}");
    }
    // Whether a value is missing is the table's at the message's center:
    // NCEP's 210 is a cloud level, which takes no value, so all ones there
    // is no value at all, and the level is compared by its type.
    // WMO table 2 and its parameter 33 (u), so the fingerprint carries no
    // local center and the center comes from the message's own code.
    let ncep = |kind: u8, value: u16| {
        let mut msg = grib1_at(kind, value);
        msg[8 + 3] = 2;
        msg[8 + 4] = 7;
        msg[8 + 8] = 33;
        msg
    };
    let s = Session::open([ncep(100, 850), ncep(210, 0xFFFF)].concat()).expect("opens");
    assert_eq!(
        mismatch(&s, 0, 1),
        (pair(P850, "Boundary layer cloud top level"), None)
    );
    // One short of all ones is a level, and is compared.
    let s = Session::open([grib1_at(100, 850), grib1_at(100, 0xFFFE)].concat()).expect("opens");
    assert_eq!(mismatch(&s, 0, 1), (pair(P850, "65534 hPa"), None));
}

/// A GRIB1 layer with one bound coded missing still compares its level type
/// and its other bound (#2514), as a GRIB2 layer whose second surface's value
/// is coded missing does (#2500). The bounds that can only be missing at 0xFF
/// are both of 101, 108 and 120 and the top of 141 (ADR 0024). eccodes 2.34.1
/// reads each such message's `typeOfLevel` as its layer type, the stated
/// bound as its value and the other as `MISSING`. The label names the
/// missing bound, `500 hPa top, bottom missing`, and the message panel still
/// reads the level as missing whole.
#[cfg(feature = "grib1")]
#[test]
fn a_grib1_layer_with_one_bound_coded_missing_compares_the_other() {
    let layer = |kind: u8, top: u8, bottom: u8| grib1_at(kind, u16::from_be_bytes([top, bottom]));
    let messages = [
        layer(101, 50, 0xFF),   // 0
        layer(101, 85, 0xFF),   // 1
        grib1_at(100, 500),     // 2
        layer(101, 50, 85),     // 3
        layer(101, 70, 85),     // 4
        layer(101, 0xFF, 85),   // 5
        layer(101, 0xFF, 100),  // 6
        layer(141, 0xFF, 100),  // 7
        layer(141, 0xFF, 150),  // 8
        layer(108, 95, 0xFF),   // 9
        layer(108, 90, 0xFF),   // 10
        layer(108, 0xFF, 100),  // 11
        layer(120, 95, 0xFF),   // 12
        layer(120, 90, 0xFF),   // 13
        layer(101, 0xFF, 0xFF), // 14
        layer(141, 50, 0xFF),   // 15: 255 is a bottom of 845 hPa, a value
        layer(141, 50, 100),    // 16
    ];
    let s = Session::open(messages.concat()).expect("opens");
    let cases: [(u32, u32, &str, &str); 12] = [
        // The repro: two tops, each bottom missing.
        (
            0,
            1,
            "500 hPa top, bottom missing",
            "850 hPa top, bottom missing",
        ),
        // The level type is compared: a layer is not an isobaric level.
        (0, 2, "500 hPa top, bottom missing", "500 hPa"),
        (0, 4, "500 hPa top, bottom missing", "700 hPa to 850 hPa"),
        (
            5,
            6,
            "850 hPa bottom, top missing",
            "1000 hPa bottom, top missing",
        ),
        (6, 4, "1000 hPa bottom, top missing", "700 hPa to 850 hPa"),
        // 141's top in kPa, its bottom 1100 hPa minus the octet.
        (
            7,
            8,
            "1000 hPa bottom, top missing",
            "950 hPa bottom, top missing",
        ),
        // Two types that read alike name their types, as any GRIB1 level.
        (
            7,
            6,
            "1000 hPa bottom, top missing, layer between two isobaric surfaces (mixed precision)",
            "1000 hPa bottom, top missing, layer between two isobaric levels",
        ),
        (
            9,
            10,
            "0.95 σ top, bottom missing",
            "0.9 σ top, bottom missing",
        ),
        (
            11,
            12,
            "1 σ bottom, top missing",
            "0.95 top, bottom missing, layer between two eta levels",
        ),
        (
            12,
            13,
            "0.95 top, bottom missing, layer between two eta levels",
            "0.9 top, bottom missing, layer between two eta levels",
        ),
        (
            12,
            9,
            "0.95 top, bottom missing, layer between two eta levels",
            "0.95 σ top, bottom missing",
        ),
        // 141 with a bottom octet of 255 is a whole layer.
        (15, 16, "500 hPa to 845 hPa", "500 hPa to 1000 hPa"),
    ];
    for (u, v, lu, lv) in cases {
        assert_eq!(mismatch(&s, u, v), (pair(lu, lv), None), "{u} {v}");
        assert_eq!(mismatch(&s, v, u), (pair(lv, lu), None), "{v} {u}");
    }
    // The stated bound and the type agree: nothing to say. Two layers each
    // missing a different bound have nothing left to compare but the type.
    // A layer missing both bounds is missing whole, as before.
    for (u, v) in [(0, 3), (5, 3), (5, 4), (0, 5), (9, 11), (14, 0), (14, 2)] {
        assert_eq!(mismatch(&s, u, v), (None, None), "{u} {v}");
        assert_eq!(mismatch(&s, v, u), (None, None), "{v} {u}");
    }
    // The message panel reads a layer missing a bound as its level type, as
    // it did (ADR 0024).
    let level = |i| s.message(i).expect("lists").display_level;
    assert_eq!(
        level(0).as_deref(),
        Some("(hPa) Layer between two isobaric levels")
    );
    assert_eq!(
        level(7).as_deref(),
        Some("(hPa) Layer between two isobaric surfaces (mixed precision)")
    );
    // Every label a half-stated layer gets stays within the extension's
    // 90-character cap, against every other message here.
    let count = u32::try_from(messages.len()).expect("fits");
    for u in 0..count {
        for v in 0..count {
            for label in mismatch(&s, u, v).0.into_iter().flatten() {
                assert!(label.chars().count() <= 90, "{u} {v}: {label}");
            }
        }
    }
}

/// Two levels of different types whose labels read the same name their
/// level types after them, first letter lowercased, so the note still says
/// what differs (#2475): a
/// GRIB1 isobaric level at 500 hPa and an isobaric surface at 50000 Pa, a
/// layer between two isobaric levels (101) and one in mixed (141) or high
/// precision (121) from 900 to 1000 hPa, and a sigma layer in hundredths
/// (108) and in high precision (128) over the same values.
#[cfg(feature = "grib1")]
#[test]
fn two_level_types_that_read_alike_are_told_apart() {
    let s = Session::open(
        [
            grib1_at(100, 500),
            grib1_at(210, 50_000),
            // 90 to 100 kPa; 90 kPa above 1100 hPa minus 100; 1100 hPa
            // minus 200 and minus 100: each 900 to 1000 hPa.
            grib1_at(101, (90 << 8) | 100),
            grib1_at(141, (90 << 8) | 100),
            grib1_at(121, (200 << 8) | 100),
            grib1_at(108, (95 << 8) | 100),
            grib1_at(128, (150 << 8) | 100),
            grib1_at(100, 850),
        ]
        .concat(),
    )
    .expect("opens");
    let cases = [
        (0, 1, "500 hPa, isobaric level", "500 hPa, isobaric surface"),
        (
            2,
            3,
            "900 hPa to 1000 hPa, layer between two isobaric levels",
            "900 hPa to 1000 hPa, layer between two isobaric surfaces (mixed precision)",
        ),
        (
            4,
            3,
            "900 hPa to 1000 hPa, layer between two isobaric surfaces (high precision)",
            "900 hPa to 1000 hPa, layer between two isobaric surfaces (mixed precision)",
        ),
        (
            5,
            6,
            "0.95–1 σ, layer between two sigma levels",
            "0.95–1 σ, layer between two sigma levels (high precision)",
        ),
        // Labels that already differ are left as they are.
        (0, 7, "500 hPa", P850),
    ];
    for (u, v, lu, lv) in cases {
        assert_eq!(mismatch(&s, u, v), (pair(lu, lv), None), "{u} {v}");
    }
}

/// Where two level types that read alike share a name too, each gives its
/// code (#2475): at NCEP an isobaric level in pascals (126) is named as one
/// in hectopascals (100) is.
#[cfg(feature = "grib1")]
#[test]
fn two_level_types_that_share_a_name_give_their_codes() {
    // WMO table 2 and its parameter 33 (u), at NCEP.
    let ncep = |kind: u8, value: u16| {
        let mut msg = grib1_at(kind, value);
        msg[8 + 3] = 2;
        msg[8 + 4] = 7;
        msg[8 + 8] = 33;
        msg
    };
    let s = Session::open([ncep(100, 500), ncep(126, 50_000)].concat()).expect("opens");
    assert_eq!(
        mismatch(&s, 0, 1),
        (
            pair(
                "500 hPa, isobaric level (type 100)",
                "500 hPa, isobaric level (type 126)"
            ),
            None
        )
    );
}

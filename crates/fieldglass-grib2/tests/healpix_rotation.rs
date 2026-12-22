//! A §3.150 HEALPix grid whose `Lo` is not 45° lands turned by the difference
//! (#2061).
//!
//! Template 3.150 octets 36-39 state `Lo`, the longitude of the line dividing
//! rhomboids 0 and 8 vertically. WMO's note to the octet gives 45 as an example
//! rather than fixing it, so a message stating another value is the standard
//! grid turned in longitude. Both fixtures are the 45° ones with those four
//! octets patched (`tools/build_grib2_healpix_rotated_fixtures.py`), so the
//! values are still the ramp and each point's value names the pixel it read.
//!
//! The oracle is healpy, not eccodes: eccodes 2.45+ refuses these messages and
//! 2.34.1 places them as if `Lo` were 45. Every point of the resample grid is
//! checked, not a sample.

use fieldglass_grib2::{Grib2Reader, GridTemplate};

struct Case {
    name: &'static str,
    bytes: &'static [u8],
    oracle: &'static str,
    lon_first: f64,
}

const CASES: &[Case] = &[
    Case {
        name: "Nside 4 ring, Lo 0",
        bytes: include_bytes!("fixtures/healpix_n4_ring_lo0.grib2"),
        oracle: include_str!("fixtures/healpix_n4_ring_lo0.grib2.healpy.json"),
        lon_first: 0.0,
    },
    Case {
        name: "Nside 2 nested, Lo 100.5",
        bytes: include_bytes!("fixtures/healpix_n2_nested_lo100p5.grib2"),
        oracle: include_str!("fixtures/healpix_n2_nested_lo100p5.grib2.healpy.json"),
        lon_first: 100.5,
    },
];

#[test]
fn a_grid_turned_from_45_degrees_lands_where_healpy_puts_it() {
    for case in CASES {
        let name = case.name;
        let oracle: serde_json::Value = serde_json::from_str(case.oracle).expect("oracle parses");
        let reader = Grib2Reader::from_bytes(case.bytes.to_vec()).expect("fixture parses");
        let GridTemplate::Healpix(t) = reader.messages()[0].gds().template else {
            panic!("{name}: expected a HEALPix template");
        };
        // The oracle read `Lo` off the same bytes on its own; both agreeing
        // with the patch is what says the octets are the ones that moved.
        assert_eq!(t.lon_first, case.lon_first, "{name}");
        assert_eq!(oracle["lon_first"].as_f64(), Some(case.lon_first), "{name}");
        assert_eq!(
            oracle["ordering"].as_str(),
            Some(if t.nested { "nested" } else { "ring" }),
            "{name}"
        );

        let (grid, values) = reader
            .synthesize_message_global(0)
            .expect("synthesizes")
            .expect("HEALPix is a synthesis family");
        assert_eq!(
            (grid.ni as u64, grid.nj as u64),
            (
                oracle["ni"].as_u64().expect("ni"),
                oracle["nj"].as_u64().expect("nj")
            ),
            "{name}: the oracle restates the resample grid's rule"
        );
        let pixels = oracle["pixels"].as_array().expect("pixels");
        assert_eq!(values.len(), pixels.len(), "{name}");

        let mut wrong = Vec::new();
        for (k, (got, want)) in values.iter().zip(pixels).enumerate() {
            let want = want.as_f64().expect("pixel number");
            if *got != Some(want) {
                wrong.push((k / grid.ni, k % grid.ni, *got, want));
            }
        }
        assert!(
            wrong.is_empty(),
            "{name}: {} of {} points read the wrong pixel, e.g. (row, col, got, healpy) {:?}",
            wrong.len(),
            values.len(),
            &wrong[..wrong.len().min(5)]
        );
    }
}

/// The 45° Nside 4 ring fixture with `patch` written into its section 3 at
/// octet `at`, counted from one at the section's start.
fn edited(at: usize, patch: &[u8]) -> Grib2Reader<Vec<u8>> {
    let mut bytes = include_bytes!("fixtures/healpix_n4_ring.grib2").to_vec();
    // §3 follows §0 (16 octets) and §1.
    let s1 = u32::from_be_bytes(bytes[16..20].try_into().expect("4 octets")) as usize;
    let s3 = 16 + s1;
    assert_eq!(bytes[s3 + 4], 3, "section 3 starts here");
    bytes[s3 + at - 1..s3 + at - 1 + patch.len()].copy_from_slice(patch);
    Grib2Reader::from_bytes(bytes).expect("parses")
}

/// The fixture with `Lo`, octets 36-39, set to `lo_micro`.
fn with_lo(lo_micro: u32) -> Grib2Reader<Vec<u8>> {
    edited(36, &lo_micro.to_be_bytes())
}

/// The turn is relative to 45°, so the unpatched fixture and the same bytes
/// with `Lo` moved by a whole turn place every point alike, and a turn of a
/// quarter (one base pixel) moves the field rather than leaving it.
#[test]
fn only_the_difference_from_45_degrees_turns_the_grid() {
    let place = |lo_micro: u32| {
        with_lo(lo_micro)
            .synthesize_message_global(0)
            .expect("synthesizes")
            .expect("HEALPix")
    };
    let standard = place(45_000_000);
    assert_eq!(place(405_000_000), standard, "a whole turn is no turn");
    assert_ne!(
        place(135_000_000),
        standard,
        "a quarter turn moves the field"
    );
    // The largest value four octets hold short of the missing code,
    // 4294.967294 degrees: many turns, still a placement, and every point
    // still lands in a pixel.
    let (_, far) = place(u32::MAX - 1);
    assert!(far.iter().all(Option::is_some), "every point reads a pixel");
}

/// Statements that move the pixels some way this build does not place are
/// refused, naming the value, rather than drawn as the standard grid. The
/// values still decode, and no synthesis grid is declared for them.
#[test]
fn a_healpix_grid_that_cannot_be_placed_is_refused() {
    // (what, reader, whether it is damage, what the error must name)
    let cases: Vec<(&str, Grib2Reader<Vec<u8>>, bool, &str)> = vec![
        // All ones codes `Lo` missing (WMO Manual on Codes 92.1.4).
        ("Lo missing", with_lo(u32::MAX), true, "missing"),
        // Octet 40, code table 3.8: 0 and 5 are defined, 200 is for local
        // use, 6 is reserved and 255 is missing.
        ("position 0", edited(40, &[0]), false, "position 0"),
        ("position 5", edited(40, &[5]), false, "position 5"),
        ("position 200", edited(40, &[200]), false, "position 200"),
        ("position 6", edited(40, &[6]), true, "position 6"),
        ("position 255", edited(40, &[255]), true, "position 255"),
        // Octet 42, flag table 3.13: bits 1-3 are defined, bit 8 is reserved.
        ("scan -i", edited(42, &[0x80]), false, "0b10000000"),
        ("scan +j", edited(42, &[0x40]), false, "0b01000000"),
        (
            "scan j consecutive",
            edited(42, &[0x20]),
            false,
            "0b00100000",
        ),
        ("scan reserved", edited(42, &[0x01]), true, "0b00000001"),
    ];
    for (what, reader, damage, names) in cases {
        let err = reader
            .synthesize_message_global(0)
            .expect_err(what)
            .to_string();
        let kind = if damage {
            "parse error"
        } else {
            "unsupported:"
        };
        assert!(err.starts_with(kind), "{what}: {err}");
        assert!(err.contains(names), "{what} must be named: {err}");
        assert_eq!(reader.synthesis_grid(0), None, "{what}: no grid declared");
        assert_eq!(
            reader
                .decode_message_values(0)
                .expect("still decodes")
                .len(),
            192,
            "{what}"
        );
    }
    // The values those octets hold in the fixture place as before.
    assert!(edited(40, &[4]).synthesize_message_global(0).is_ok());
    assert!(edited(42, &[0]).synthesize_message_global(0).is_ok());
}

/// The `HealpixTemplate` of message 0.
fn template(reader: &Grib2Reader<Vec<u8>>) -> fieldglass_grib2::HealpixTemplate {
    match reader.messages()[0].gds().template {
        GridTemplate::Healpix(t) => t,
        ref other => panic!("not HEALPix: {other:?}"),
    }
}

/// A grid drawn turned from 45° says by how much and which way (#2103), and
/// a grid stating 0° adds that the eccodes GRIB2 sample writes 0 by mistake.
#[test]
fn a_turned_grid_says_how_it_is_turned() {
    let note = |lo_micro: u32| template(&with_lo(lo_micro)).turned_note();

    let lo0 = note(0).expect("Lo 0 is turned");
    assert!(lo0.contains("states 0°"), "{lo0}");
    assert!(lo0.contains("turned 45° west"), "{lo0}");
    assert!(lo0.contains("eccodes GRIB2 sample"), "{lo0}");
    // Each sentence ends in a full stop, so a host shows it as written.
    assert!(lo0.ends_with("where it is drawn."), "{lo0}");
    assert!(lo0.contains("turned 45° west. Files"), "{lo0}");

    let lo100 = note(100_500_000).expect("Lo 100.5 is turned");
    assert!(lo100.contains("states 100.5°"), "{lo100}");
    assert!(lo100.ends_with("turned 55.5° east."), "{lo100}");
    assert!(
        !lo100.contains("eccodes"),
        "only 0 can be the sample's: {lo100}"
    );

    // Past half a turn east is the shorter way west.
    let lo300 = note(300_000_000).expect("Lo 300 is turned");
    assert!(lo300.contains("turned 105° west"), "{lo300}");
    // Exactly half a turn reads east, as `Lo − 45` says.
    let lo225 = note(225_000_000).expect("Lo 225 is turned");
    assert!(lo225.contains("turned 180° east"), "{lo225}");
    // A microdegree is said, not rounded away.
    let tiny = note(45_000_001).expect("a microdegree is a turn");
    assert!(tiny.contains("turned 0.000001° east"), "{tiny}");

    // The standard grid, and a whole turn from it, are drawn unturned.
    assert_eq!(note(45_000_000), None);
    assert_eq!(note(405_000_000), None);
    // A grid that is not placed is not drawn turned either: its refusal
    // says why instead.
    assert_eq!(note(u32::MAX), None);
    let mut both = include_bytes!("fixtures/healpix_n4_ring_lo0.grib2").to_vec();
    let s1 = u32::from_be_bytes(both[16..20].try_into().expect("4 octets")) as usize;
    both[16 + s1 + 41] = 0x80;
    let both = Grib2Reader::from_bytes(both).expect("parses");
    assert!(template(&both).placement_refusal().is_some());
    assert_eq!(template(&both).turned_note(), None, "Lo 0, refused scan");

    // The committed fixtures carry the same notes.
    for case in CASES {
        let reader = Grib2Reader::from_bytes(case.bytes.to_vec()).expect("parses");
        let note = template(&reader).turned_note().expect(case.name);
        assert_eq!(note.contains("eccodes"), case.lon_first == 0.0, "{note}");
    }
}

/// Which kind of refusal a grid that cannot be placed is, for a host that
/// must say whether the file is damaged or this build does not place it
/// (#2103).
#[test]
fn a_placement_refusal_names_its_kind() {
    use fieldglass_grib2::FieldglassError;
    // By kind: damage names its rule, so it arrives wrapped (#2004).
    let refusal = |r: Grib2Reader<Vec<u8>>| {
        template(&r).placement_refusal().map(|e| match e.kind() {
            FieldglassError::Parse(m) => FieldglassError::Parse(m.clone()),
            FieldglassError::UnsupportedSection(m) => {
                FieldglassError::UnsupportedSection(m.clone())
            }
            _ => e,
        })
    };
    assert!(matches!(
        refusal(with_lo(u32::MAX)),
        Some(FieldglassError::Parse(_))
    ));
    assert!(matches!(
        refusal(edited(40, &[0])),
        Some(FieldglassError::UnsupportedSection(_))
    ));
    assert!(matches!(
        refusal(edited(40, &[255])),
        Some(FieldglassError::Parse(_))
    ));
    assert!(matches!(
        refusal(edited(42, &[0x80])),
        Some(FieldglassError::UnsupportedSection(_))
    ));
    assert!(matches!(
        refusal(edited(42, &[0x01])),
        Some(FieldglassError::Parse(_))
    ));
    assert!(refusal(with_lo(0)).is_none());

    // Damage names the rule it breaks; a statement this build does not
    // place names none (#2004).
    let rule = |r: Grib2Reader<Vec<u8>>| {
        template(&r)
            .placement_refusal()
            .and_then(|e| e.rule())
            .map(|r| r.id())
    };
    for damaged in [with_lo(u32::MAX), edited(40, &[255]), edited(42, &[0x01])] {
        assert_eq!(rule(damaged), Some("grib2.code-table.value"));
    }
    assert_eq!(rule(edited(40, &[0])), None);
}

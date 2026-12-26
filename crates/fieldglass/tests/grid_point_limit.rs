//! A GRIB grid past the 67,108,864 points one field may hold is a limit of
//! this reader, not damage (#2556): a session refuses it as `unsupported`,
//! saying the file may be fine or may be damaged, and the GRIB2 validator
//! still reports it as the `fieldglass.grib2.point-limit` finding. A grid
//! whose own sections are too short for the points it states is damage
//! whatever its size, so that is checked first and is still `decode`.
//!
//! Every message is a committed fixture with its grid and packing octets
//! changed here; none needs the data a grid that large would hold.

#![cfg(all(feature = "grib1", feature = "grib2"))]

use fieldglass::{DecodeOptions, Error, Session, Severity};

/// The cap, `fieldglass_core::MAX_FIELD_POINTS`.
const CAP: u64 = 67_108_864;

/// The words of a refusal at the cap, after the grid it names.
fn limit_words(grid: &str, points: u64) -> String {
    format!(
        "{grid} has {points} points, more than the {CAP} this reader decodes in one field. \
         The file may be fine, or it may be damaged."
    )
}

/// The error decoding the first message of `bytes` through a session.
fn refusal(bytes: Vec<u8>) -> Error {
    let session = Session::open(bytes).expect("the framing is whole");
    session
        .decode(0, &DecodeOptions::default())
        .expect_err("refused")
}

/// `rotated_latlon_surface.grib2`, a constant field with no bit map, with §3
/// stating `ni` × `nj` and `count` points, §5 counting `count` values of
/// `bits` bits, and §6's indicator `indicator`. Its sections start at 0, 16,
/// 37, 121, 155, 176, 182 and 187; §6 is 6 bytes and §7 holds no data.
fn grib2(ni: u32, nj: u32, count: u32, bits: u8, indicator: u8) -> Vec<u8> {
    let mut b =
        include_bytes!("../../fieldglass-grib2/tests/fixtures/rotated_latlon_surface.grib2")
            .to_vec();
    b[43..47].copy_from_slice(&count.to_be_bytes());
    b[67..71].copy_from_slice(&ni.to_be_bytes());
    b[71..75].copy_from_slice(&nj.to_be_bytes());
    b[160..164].copy_from_slice(&count.to_be_bytes());
    b[174] = bits;
    assert_eq!(
        &b[176..181],
        [0, 0, 0, 6, 6],
        "§6 is where the fixture has it"
    );
    b[181] = indicator;
    b
}

/// A GRIB2 grid past the cap whose sections agree with it is the reader's
/// limit, through a session and through the validator, which names it by
/// its rule in the same words.
#[test]
fn a_grib2_grid_past_the_cap_is_a_limit_not_damage() {
    let bytes = grib2(10_000, 10_000, 100_000_000, 0, 255);
    let words = limit_words("the grid 10000×10000", 100_000_000);

    let err = refusal(bytes.clone());
    assert_eq!(err.code(), "unsupported", "{}", err.message());
    assert!(err.message().contains(&words), "{}", err.message());
    assert!(
        !err.message().contains("itself is fine"),
        "{}",
        err.message()
    );

    let found = fieldglass::validate_grib2(bytes).expect("in memory");
    let [f] = found.as_slice() else {
        panic!("{found:#?}");
    };
    assert_eq!(f.rule(), "fieldglass.grib2.point-limit");
    assert_eq!(f.severity(), Severity::Fatal);
    assert_eq!(f.message(), words);
    assert_eq!(f.location().section, Some(3));
}

/// Past the cap, a GRIB2 grid whose own sections disagree with its count is
/// damaged, and the validator says which rule it breaks: §3's count against
/// its `Ni` × `Nj`, a bit map of fewer bits than points, and a §7 of fewer
/// values than points with no bit map. Each was the point limit before.
#[test]
fn a_grib2_grid_past_the_cap_is_checked_for_damage_first() {
    let cases = [
        (
            grib2(10_000, 10_000, 99_999_999, 0, 255),
            "grib2.grid.point-count",
            "grid dimensions 10000×10000 = 100000000 points disagree with the GDS-declared \
             99999999 data points",
        ),
        (
            grib2(10_000, 10_000, 100_000_000, 0, 0),
            "grib2.bitmap.length",
            "BMS bitmap needs 12500000 bytes for 100000000 points, got 0",
        ),
        (
            grib2(10_000, 10_000, 100_000_000, 8, 255),
            "grib2.data.values",
            "DS holds 0 values but 100000000 are required",
        ),
    ];
    for (bytes, rule, words) in cases {
        let err = refusal(bytes.clone());
        assert_eq!(err.code(), "decode", "{rule}: {}", err.message());
        assert_eq!(err.rule(), Some(rule), "{}", err.message());
        assert!(err.message().contains(words), "{rule}: {}", err.message());

        let found = fieldglass::validate_grib2(bytes).expect("in memory");
        let fatal: Vec<&str> = found
            .iter()
            .filter(|f| f.severity() == Severity::Fatal)
            .map(|f| f.rule())
            .collect();
        assert_eq!(fatal, [rule], "{found:#?}");
    }
}

/// The cap is inclusive: a grid of exactly 67,108,864 points is decoded,
/// and one of a point more is refused. 41,605 × 1,613 is 67,108,865.
///
/// Through a session, each field packs 40 bits a value, which this build
/// does not read, so the decode refuses that without filling in a value:
/// at the cap, it is the width that is refused, and past it, the grid. The
/// validator checks a constant field without its values, so there it is
/// the constant field itself: no finding at the cap, and the limit past it.
#[test]
fn the_grib2_cap_is_inclusive() {
    let at_cap = grib2(8192, 8192, 67_108_864, 40, 255);
    let past = grib2(41_605, 1_613, 67_108_865, 40, 255);
    let at = refusal(at_cap);
    assert_eq!(at.code(), "unsupported", "{}", at.message());
    assert!(
        at.message().contains("wider than the 32 bits"),
        "{}",
        at.message()
    );
    let over = refusal(past);
    assert!(
        over.message()
            .contains(&limit_words("the grid 41605×1613", CAP + 1)),
        "{}",
        over.message()
    );

    let rules = |bytes: Vec<u8>| -> Vec<String> {
        fieldglass::validate_grib2(bytes)
            .expect("in memory")
            .iter()
            .map(|f| f.rule().to_string())
            .collect()
    };
    assert!(
        rules(grib2(8192, 8192, 67_108_864, 0, 255)).is_empty(),
        "a constant field at the cap passes"
    );
    assert_eq!(
        rules(grib2(41_605, 1_613, 67_108_865, 0, 255)),
        ["fieldglass.grib2.point-limit"]
    );
}

/// A 3-octet big-endian length at `at`.
fn u24_at(b: &[u8], at: usize) -> usize {
    (usize::from(b[at]) << 16) | (usize::from(b[at + 1]) << 8) | usize::from(b[at + 2])
}

/// `cmc_wind_300_2010052400_p012.grib`, a regular lat/lon grid of simple
/// packing with no bit-map, with its GDS stating `ni` × `nj`, its BDS
/// packing `bits` bits a value (0 for a constant field), and, with
/// `bitmap`, a Bit Map Section of no bits inserted before the BDS.
fn grib1(ni: u16, nj: u16, bits: u8, bitmap: bool) -> Vec<u8> {
    let mut b =
        include_bytes!("../../fieldglass-grib1/tests/fixtures/cmc_wind_300_2010052400_p012.grib")
            .to_vec();
    let pds = 8;
    assert_eq!(b[pds + 7] & 0x40, 0, "the fixture has no bit-map");
    let gds = pds + u24_at(&b, pds);
    b[gds + 6..gds + 8].copy_from_slice(&ni.to_be_bytes());
    b[gds + 8..gds + 10].copy_from_slice(&nj.to_be_bytes());
    let bds = gds + u24_at(&b, gds);
    b[bds + 10] = bits;
    if bitmap {
        b[pds + 7] |= 0x40;
        // Six octets: the length, no unused bits, and table reference 0,
        // a bit-map that follows, of no bits.
        b.splice(bds..bds, [0, 0, 6, 0, 0, 0]);
        let total = b.len();
        b[4..7].copy_from_slice(&[(total >> 16) as u8, (total >> 8) as u8, total as u8]);
    }
    b
}

/// A GRIB1 grid past the cap whose sections agree with it is the reader's
/// limit through a session.
#[test]
fn a_grib1_grid_past_the_cap_is_a_limit_not_damage() {
    let err = refusal(grib1(65_535, 65_535, 0, false));
    assert_eq!(err.code(), "unsupported", "{}", err.message());
    assert!(
        err.message()
            .contains(&limit_words("the grid 65535×65535", 4_294_836_225)),
        "{}",
        err.message()
    );
}

/// Past the cap, a GRIB1 grid whose own sections are too short for its
/// points is damaged: a bit-map of fewer bits, or simple packing of fewer
/// values with no bit-map. Each was the cap before.
#[test]
fn a_grib1_grid_past_the_cap_is_checked_for_damage_first() {
    let short_data = refusal(grib1(65_535, 65_535, 16, false));
    assert_eq!(short_data.code(), "decode", "{}", short_data.message());
    assert!(
        short_data
            .message()
            .contains("are required (at message 0, section 4"),
        "{}",
        short_data.message()
    );
    assert!(
        short_data.message().contains("but 4294836225 are required"),
        "{}",
        short_data.message()
    );

    let short_bitmap = refusal(grib1(65_535, 65_535, 0, true));
    assert_eq!(short_bitmap.code(), "decode", "{}", short_bitmap.message());
    assert!(
        short_bitmap
            .message()
            .contains("BMS holds 0 bits but the grid has 4294836225 points"),
        "{}",
        short_bitmap.message()
    );
}

/// The GRIB1 cap is inclusive, shown as for GRIB2 with a 40-bit packing:
/// at the cap, the width is refused, and a point past it, the grid.
#[test]
fn the_grib1_cap_is_inclusive() {
    let at = refusal(grib1(8192, 8192, 40, false));
    assert_eq!(at.code(), "unsupported", "{}", at.message());
    assert!(
        at.message().contains("wider than the 32 bits"),
        "{}",
        at.message()
    );
    let over = refusal(grib1(41_605, 1_613, 40, false));
    assert!(
        over.message()
            .contains(&limit_words("the grid 41605×1613", CAP + 1)),
        "{}",
        over.message()
    );
}

/// `healpix_n4_ring.grib2` with Nside `nside`, §3 stating `count` points and
/// §5 `bits` bits a value: §3 starts at byte 37, with Nside at 68, and §5 at
/// 113.
fn healpix(nside: u32, count: u32, bits: u8) -> Vec<u8> {
    let mut b =
        include_bytes!("../../fieldglass-grib2/tests/fixtures/healpix_n4_ring.grib2").to_vec();
    assert_eq!(
        b[68..72],
        4u32.to_be_bytes(),
        "Nside is where the fixture has it"
    );
    b[43..47].copy_from_slice(&count.to_be_bytes());
    b[68..72].copy_from_slice(&nside.to_be_bytes());
    b[118..122].copy_from_slice(&count.to_be_bytes());
    b[132] = bits;
    b
}

/// A HEALPix grid is held to the cap by its 12 × Nside² pixels, after §3's
/// count is checked against them. Nside 2,366 is 67,175,472 pixels.
#[test]
fn a_healpix_grid_past_the_cap_is_a_limit_after_its_count_is_checked() {
    let err = refusal(healpix(2366, 67_175_472, 0));
    assert_eq!(err.code(), "unsupported", "{}", err.message());
    assert!(
        err.message()
            .contains(&limit_words("the HEALPix grid of Nside 2366", 67_175_472)),
        "{}",
        err.message()
    );
    for (bytes, rule) in [
        (healpix(2366, 67_175_471, 0), "grib2.grid.point-count"),
        (healpix(2366, 67_175_472, 24), "grib2.data.values"),
    ] {
        let err = refusal(bytes);
        assert_eq!(err.code(), "decode", "{}", err.message());
        assert_eq!(err.rule(), Some(rule), "{}", err.message());
    }
}

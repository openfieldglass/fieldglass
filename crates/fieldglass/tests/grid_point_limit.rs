//! A GRIB grid past the 67,108,864 points one field may hold is a limit of
//! this reader, not damage (#2556): a session refuses it as `unsupported`,
//! saying the file may be fine or may be damaged, and the GRIB2 validator
//! still reports it as the `fieldglass.grib2.point-limit` finding. A grid
//! whose own sections are too short for the points it states is damage
//! whatever its size, so that is checked first and is still `decode`. A
//! matrix of values past its cell cap (#2572) and a spectral field past its
//! truncation or bi-Fourier cap (#2607) are the same kind of limit.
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

/// A session's refusal of a GRIB2 grid past the cap names the validator's
/// finding for it (#2573): the error's `rule` is `point-limit`, on the wire
/// as in Rust, and its location is the finding's, so a host can tell the two
/// are one refusal. `Finding::refused` still makes no finding of it: only
/// the validator reports a reader limit. GRIB1 has no rule table, so its
/// refusal names none.
#[test]
fn a_grib2_refusal_past_the_cap_names_the_validators_finding() {
    for bytes in [
        grib2(10_000, 10_000, 100_000_000, 0, 255),
        healpix(2366, 67_175_472, 0),
    ] {
        let err = refusal(bytes.clone());
        assert_eq!(err.code(), "unsupported", "{}", err.message());
        assert_eq!(err.rule(), Some("fieldglass.grib2.point-limit"));
        let wire = serde_json::to_value(err.clone().in_javascript()).expect("serialize");
        assert_eq!(wire["rule"], "fieldglass.grib2.point-limit", "{wire}");
        assert!(fieldglass::Finding::refused(&err).is_none());

        let found = fieldglass::validate_grib2(bytes).expect("in memory");
        let [f] = found.as_slice() else {
            panic!("{found:#?}");
        };
        assert_eq!(Some(f.rule()), err.rule());
        assert_eq!(err.location(), Some(f.location()), "{found:#?}");
    }

    let grib1 = refusal(grib1(65_535, 65_535, 0, false));
    assert_eq!(grib1.code(), "unsupported", "{}", grib1.message());
    assert_eq!(grib1.rule(), None);
}

/// A GRIB2 matrix of values past the cell cap is the same kind of limit
/// (#2572). No session decodes a matrix, so the reader's error is converted
/// as a session converts one: `unsupported`, naming the rule and the place
/// of the finding `validate_grib2` gives for it. The message is
/// `matrix_reshape_16x31.grib2` with §5 octets 27-30, NR and NC, set to
/// 65535 and a §6 bit map setting none of its 496 points.
#[test]
fn a_grib2_matrix_past_the_cell_cap_names_the_validators_finding() {
    let base: &[u8] =
        include_bytes!("../../fieldglass-grib2/tests/fixtures/matrix_reshape_16x31.grib2");
    let mut sections = std::collections::HashMap::new();
    let mut at = 16;
    while &base[at..at + 4] != b"7777" {
        let len = u32::from_be_bytes(base[at..at + 4].try_into().expect("4")) as usize;
        sections.insert(base[at + 4], at..at + len);
        at += len;
    }
    let (s5, s6, s7) = (&sections[&5], &sections[&6], &sections[&7]);
    let mut bytes = base[..s6.start].to_vec();
    bytes[s5.start + 5..s5.start + 9].copy_from_slice(&0u32.to_be_bytes()); // no point has values
    bytes[s5.start + 22..s5.start + 26].copy_from_slice(&0u32.to_be_bytes()); // coded values
    bytes[s5.start + 26..s5.start + 30].fill(0xFF); // NR, NC
    bytes.extend_from_slice(&(6u32 + 62).to_be_bytes());
    bytes.extend_from_slice(&[6, 0]); // §6, a bit map follows
    bytes.resize(bytes.len() + 62, 0); // 496 points, none present
    bytes.extend_from_slice(&[0, 0, 0, 5, 7]); // an empty §7
    bytes.extend_from_slice(&base[s7.end..]); // 7777
    let total = bytes.len() as u64;
    bytes[8..16].copy_from_slice(&total.to_be_bytes());

    let reader = fieldglass_grib2::Grib2Reader::from_bytes(bytes.clone()).expect("opens");
    let err = Error::from(reader.decode_matrix_message(0).expect_err("past the cap"));
    assert_eq!(err.code(), "unsupported", "{}", err.message());
    assert_eq!(err.rule(), Some("fieldglass.grib2.matrix-cell-limit"));
    assert!(
        err.message()
            .contains("The file may be fine, or it may be damaged."),
        "{}",
        err.message()
    );
    let wire = serde_json::to_value(err.clone().in_javascript()).expect("serialize");
    assert_eq!(wire["rule"], "fieldglass.grib2.matrix-cell-limit", "{wire}");
    assert!(fieldglass::Finding::refused(&err).is_none());

    let found = fieldglass::validate_grib2(bytes).expect("in memory");
    let [f] = found.as_slice() else {
        panic!("{found:#?}");
    };
    assert_eq!(Some(f.rule()), err.rule());
    assert_eq!(err.location(), Some(f.location()), "{found:#?}");
    assert_eq!(f.location().section, Some(5));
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

/// 8192 × 8193 points, 8,192 past the cap and a whole number of bytes at
/// one bit a point.
const EDGE_NI: u16 = 8192;
/// See [`EDGE_NI`].
const EDGE_NJ: u16 = 8193;
/// One bit for each of [`EDGE_NI`] × [`EDGE_NJ`] points, in bytes.
const EDGE_BYTES: usize = 8192 * 8193 / 8;

/// [`grib2`] on [`EDGE_NI`] × [`EDGE_NJ`] points, rebuilt with a §6 of an
/// inline bit map of `bitmap` bytes, or of none, and a §7 of `data` bytes
/// of packed data, each zero, at `bits` bits a value.
fn grib2_sized(bits: u8, bitmap: Option<usize>, data: usize) -> Vec<u8> {
    let points = u32::from(EDGE_NI) * u32::from(EDGE_NJ);
    let base = grib2(u32::from(EDGE_NI), u32::from(EDGE_NJ), points, bits, 255);
    let len = |n: usize| u32::try_from(n).expect("small").to_be_bytes();
    let mut b = base[..176].to_vec();
    match bitmap {
        Some(n) => {
            b.extend_from_slice(&len(6 + n));
            b.extend_from_slice(&[6, 0]);
            b.resize(b.len() + n, 0);
        }
        None => b.extend_from_slice(&[0, 0, 0, 6, 6, 255]),
    }
    b.extend_from_slice(&len(5 + data));
    b.push(7);
    b.resize(b.len() + data, 0);
    b.extend_from_slice(b"7777");
    let total = b.len() as u64;
    b[8..16].copy_from_slice(&total.to_be_bytes());
    b
}

/// The checks made before the cap count a section's length as its decode
/// counts it: a section of exactly enough bytes for the grid's points is
/// not damage, and the reader's limit refuses it, while one a byte short
/// is damage.
#[test]
fn a_grib2_section_of_exactly_enough_bytes_past_the_cap_is_no_damage() {
    let grid = format!("the grid {EDGE_NI}×{EDGE_NJ}");
    let points = u64::from(EDGE_NI) * u64::from(EDGE_NJ);
    for (exact, short, rule) in [
        // 1-bit simple packing, no bit map.
        (
            grib2_sized(1, None, EDGE_BYTES),
            grib2_sized(1, None, EDGE_BYTES - 1),
            "grib2.data.values",
        ),
        // A constant field with an inline bit map.
        (
            grib2_sized(0, Some(EDGE_BYTES), 0),
            grib2_sized(0, Some(EDGE_BYTES - 1), 0),
            "grib2.bitmap.length",
        ),
    ] {
        let err = refusal(exact);
        assert_eq!(err.code(), "unsupported", "{rule}: {}", err.message());
        assert!(
            err.message().contains(&limit_words(&grid, points)),
            "{}",
            err.message()
        );
        let err = refusal(short);
        assert_eq!(err.code(), "decode", "{rule}: {}", err.message());
        assert_eq!(err.rule(), Some(rule), "{}", err.message());
    }
}

/// [`grib1`] on [`EDGE_NI`] × [`EDGE_NJ`] points, rebuilt with a Bit Map
/// Section of `bitmap` bytes, or none, and a BDS of `data` bytes of packed
/// data, each zero, at `bits` bits a value, no unused bits.
fn grib1_sized(bits: u8, bitmap: Option<usize>, data: usize) -> Vec<u8> {
    let base = grib1(EDGE_NI, EDGE_NJ, bits, false);
    let u24 = |n: usize| [(n >> 16) as u8, (n >> 8) as u8, n as u8];
    let pds = 8;
    let gds = pds + u24_at(&base, pds);
    let bds = gds + u24_at(&base, gds);
    let mut b = base[..bds].to_vec();
    if let Some(n) = bitmap {
        b[pds + 7] |= 0x40;
        b.extend_from_slice(&u24(6 + n));
        b.extend_from_slice(&[0, 0, 0]);
        b.resize(b.len() + n, 0);
    }
    let mut header = base[bds..bds + 11].to_vec();
    header[..3].copy_from_slice(&u24(11 + data));
    header[3] &= 0xF0;
    b.extend_from_slice(&header);
    b.resize(b.len() + data, 0);
    b.extend_from_slice(b"7777");
    let total = b.len();
    b[4..7].copy_from_slice(&u24(total));
    b
}

/// As for GRIB2: a GRIB1 section of exactly enough bytes is the reader's
/// limit, and one a byte short is damage.
#[test]
fn a_grib1_section_of_exactly_enough_bytes_past_the_cap_is_no_damage() {
    let grid = format!("the grid {EDGE_NI}×{EDGE_NJ}");
    let points = u64::from(EDGE_NI) * u64::from(EDGE_NJ);
    for (exact, short, words) in [
        // 1-bit `grid_simple`, no bit-map.
        (
            grib1_sized(1, None, EDGE_BYTES),
            grib1_sized(1, None, EDGE_BYTES - 1),
            "BDS holds 67117048 values but 67117056 are required",
        ),
        // A constant field with a bit-map.
        (
            grib1_sized(0, Some(EDGE_BYTES), 0),
            grib1_sized(0, Some(EDGE_BYTES - 1), 0),
            "BMS holds 67117048 bits but the grid has 67117056 points",
        ),
    ] {
        let err = refusal(exact);
        assert_eq!(err.code(), "unsupported", "{words}: {}", err.message());
        assert!(
            err.message().contains(&limit_words(&grid, points)),
            "{}",
            err.message()
        );
        let err = refusal(short);
        assert_eq!(err.code(), "decode", "{words}: {}", err.message());
        assert!(err.message().contains(words), "{}", err.message());
    }
}

/// The sections of the one GRIB2 message in `bytes`, each by its number.
fn grib2_sections(bytes: &[u8]) -> std::collections::HashMap<u8, std::ops::Range<usize>> {
    let mut sections = std::collections::HashMap::new();
    let mut at = 16;
    while &bytes[at..at + 4] != b"7777" {
        let len = u32::from_be_bytes(bytes[at..at + 4].try_into().expect("4")) as usize;
        sections.insert(bytes[at + 4], at..at + len);
        at += len;
    }
    sections
}

/// `spectral_simple_t63.grib2` with J, K and M set to `t`, `bits` bits a
/// value and an empty §7.
fn grib2_spectral(t: u32, bits: u8) -> Vec<u8> {
    let base: &[u8] =
        include_bytes!("../../fieldglass-grib2/tests/fixtures/spectral_simple_t63.grib2");
    let sections = grib2_sections(base);
    let (s3, s5, s7) = (&sections[&3], &sections[&5], &sections[&7]);
    let mut bytes = base[..s7.start].to_vec();
    for at in [14, 18, 22] {
        bytes[s3.start + at..s3.start + at + 4].copy_from_slice(&t.to_be_bytes());
    }
    bytes[s5.start + 19] = bits;
    bytes.extend_from_slice(&[0, 0, 0, 5, 7]); // an empty §7
    bytes.extend_from_slice(&base[s7.end..]); // 7777
    let total = bytes.len() as u64;
    bytes[8..16].copy_from_slice(&total.to_be_bytes());
    bytes
}

/// `spectral_simple_t63.grib1` with J, K and M set to `t`, `bits` bits a
/// value and a BDS cut to its header and the one pad octet.
fn grib1_spectral(t: u16, bits: u8) -> Vec<u8> {
    let base: &[u8] =
        include_bytes!("../../fieldglass-grib1/tests/fixtures/spectral_simple_t63.grib1");
    let len_at = |at: usize| u32::from_be_bytes([0, base[at], base[at + 1], base[at + 2]]) as usize;
    let gds = 8 + len_at(8);
    let bds = gds + len_at(gds);
    let mut bytes = base[..bds + 16].to_vec();
    bytes[bds..bds + 3].copy_from_slice(&16u32.to_be_bytes()[1..]);
    bytes[bds + 10] = bits;
    for at in [gds + 6, gds + 8, gds + 10] {
        bytes[at..at + 2].copy_from_slice(&t.to_be_bytes());
    }
    bytes.extend_from_slice(b"7777");
    let total = bytes.len() as u32;
    bytes[4..7].copy_from_slice(&total.to_be_bytes()[1..]);
    bytes
}

/// A spectral field past T8192 is a limit of this reader too (#2607):
/// GRIB1 states `J` in 16 bits and GRIB2 in 32. A session refuses it as
/// `unsupported` in the hedged words, and a GRIB2 refusal names the
/// validator's `fieldglass.grib2.truncation-limit` finding and its place,
/// §3. A §7 too short for the values the truncation states is damage,
/// found first.
#[test]
fn a_spectral_field_past_the_truncation_cap_is_a_limit_not_damage() {
    let bytes = grib2_spectral(10_000, 0);
    let err = refusal(bytes.clone());
    assert_eq!(err.code(), "unsupported", "{}", err.message());
    assert_eq!(err.rule(), Some("fieldglass.grib2.truncation-limit"));
    assert!(
        err.message()
            .contains("The file may be fine, or it may be damaged."),
        "{}",
        err.message()
    );
    let wire = serde_json::to_value(err.clone().in_javascript()).expect("serialize");
    assert_eq!(wire["rule"], "fieldglass.grib2.truncation-limit", "{wire}");
    assert!(fieldglass::Finding::refused(&err).is_none());
    let found = fieldglass::validate_grib2(bytes).expect("in memory");
    let f = found
        .iter()
        .find(|f| f.rule() == "fieldglass.grib2.truncation-limit")
        .unwrap_or_else(|| panic!("{found:#?}"));
    assert_eq!(f.severity(), Severity::Fatal);
    assert_eq!(err.location(), Some(f.location()), "{found:#?}");
    assert_eq!(f.location().section, Some(3));

    let damaged = refusal(grib2_spectral(10_000, 8));
    assert_eq!(damaged.code(), "decode", "{}", damaged.message());
    assert_eq!(damaged.rule(), Some("grib2.data.values"));

    let grib1 = refusal(grib1_spectral(10_000, 0));
    assert_eq!(grib1.code(), "unsupported", "{}", grib1.message());
    assert_eq!(grib1.rule(), None);
    assert!(
        grib1.message().contains("spectral truncation T10000 has"),
        "{}",
        grib1.message()
    );
    let damaged = refusal(grib1_spectral(10_000, 8));
    assert_eq!(damaged.code(), "decode", "{}", damaged.message());
}

/// A GRIB2 bi-Fourier field past the coefficient cap is the same kind of
/// limit (#2607). No session decodes one, so the reader's error is
/// converted as a session converts one: `unsupported`, naming the rule and
/// the place of the finding `validate_grib2` gives for it. The message is
/// `bifourier_rectangle_keepaxes.grib2` with N and M set to 4096, a
/// rectangle of 67,141,636 coefficients, §3's and §5's counts to match and
/// 0 bits a packed value.
#[test]
fn a_bifourier_field_past_the_coefficient_cap_names_the_validators_finding() {
    let mut bytes =
        include_bytes!("../../fieldglass-grib2/tests/fixtures/bifourier_rectangle_keepaxes.grib2")
            .to_vec();
    let sections = grib2_sections(&bytes);
    let (s3, s5) = (sections[&3].clone(), sections[&5].clone());
    let rect: u32 = 4 * 4097 * 4097;
    bytes[s3.start + 6..s3.start + 10].copy_from_slice(&rect.to_be_bytes());
    bytes[s3.start + 15..s3.start + 19].copy_from_slice(&4096u32.to_be_bytes());
    bytes[s3.start + 19..s3.start + 23].copy_from_slice(&4096u32.to_be_bytes());
    bytes[s5.start + 5..s5.start + 9].copy_from_slice(&rect.to_be_bytes());
    bytes[s5.start + 19] = 0;

    let reader = fieldglass_grib2::Grib2Reader::from_bytes(bytes.clone()).expect("opens");
    let err = Error::from(
        reader
            .decode_bifourier_message(0)
            .expect_err("past the cap"),
    );
    assert_eq!(err.code(), "unsupported", "{}", err.message());
    assert_eq!(err.rule(), Some("fieldglass.grib2.bifourier-limit"));
    let found = fieldglass::validate_grib2(bytes).expect("in memory");
    let [f] = found.as_slice() else {
        panic!("{found:#?}");
    };
    assert_eq!(Some(f.rule()), err.rule());
    assert_eq!(err.location(), Some(f.location()), "{found:#?}");
    assert_eq!(f.location().section, Some(3));
}

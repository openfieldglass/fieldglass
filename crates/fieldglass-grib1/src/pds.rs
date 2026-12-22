use fieldglass_core::FieldglassError;

use crate::tables::{CENTRE_ECMWF, CENTRE_NCEP};

/// Section 1, the Product Definition Section — what the field is, and when.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProductDefinition {
    /// Length of the section in bytes, from its own 3-octet length prefix.
    pub section_len: u32,
    /// Parameter table version. Values from 128 select a center-local table.
    pub table_version: u8,
    /// Originating center code (WMO Common Code Table C-1), which together
    /// with `table_version` selects the parameter table.
    pub originating_centre: u8,
    /// Generating process / model id, defined by the originating center.
    pub generating_process: u8,
    /// Predefined grid number (ON388 Table B). Only meaningful when `has_gds`
    /// is false, where it is the message's only grid definition.
    pub grid_number: u8,
    /// True if a Grid Description Section follows.
    pub has_gds: bool,
    /// True if a Bit Map Section follows.
    pub has_bms: bool,
    /// Parameter id, resolved against Table 2 for `table_version`.
    pub parameter_id: u8,
    /// Level (fixed surface) type, ON388 Table 3.
    pub level_type: u8,
    /// First level value byte (interpretation depends on level_type).
    pub level_value_1: u8,
    /// Second level value byte (interpretation depends on level_type).
    pub level_value_2: u8,
    /// Year within the century (1–100).
    pub reference_year: u8,
    /// Reference month, 1–12.
    pub reference_month: u8,
    /// Reference day of the month, 1–31.
    pub reference_day: u8,
    /// Reference hour, 0–23 UTC.
    pub reference_hour: u8,
    /// Reference minute, 0–59.
    pub reference_minute: u8,
    /// Time unit indicator (WMO Table 4).
    pub time_unit: u8,
    /// P1: forecast period / start of time range.
    pub p1: u8,
    /// P2: end of time range (used with time_range).
    pub p2: u8,
    /// Time range indicator (WMO Table 5).
    pub time_range: u8,
    /// Century (e.g. 21 for the 2000s).
    pub century: u8,
    /// Sub-center code, meaningful only paired with `originating_centre`.
    pub sub_centre: u8,
    /// Decimal scale factor (signed).
    pub decimal_scale_factor: i16,
}

/// Parse the Product Definition Section starting at `bytes[0]`.
/// `bytes` should begin immediately after the Indicator Section (offset 8 in the message).
pub(crate) fn parse_product_definition(bytes: &[u8]) -> Result<ProductDefinition, FieldglassError> {
    if bytes.len() < 28 {
        return Err(FieldglassError::Parse(format!(
            "PDS requires at least 28 bytes, got {}",
            bytes.len()
        )));
    }
    let section_len = u32::from_be_bytes([0, bytes[0], bytes[1], bytes[2]]);
    if section_len < 28 {
        return Err(FieldglassError::Parse(format!(
            "PDS section_len {section_len} is below minimum of 28"
        )));
    }
    if bytes.len() < section_len as usize {
        return Err(FieldglassError::Parse(format!(
            "PDS section_len {section_len} exceeds available bytes {}",
            bytes.len()
        )));
    }

    let flag = bytes[7];
    let has_gds = flag & 0x80 != 0;
    let has_bms = flag & 0x40 != 0;

    // PDS decimal scale factor D is sign-magnitude per WMO (octet 27 high
    // bit is sign, low 15 bits are magnitude) — NOT two's-complement.
    // Reading it as plain i16 turns small negatives like -2 (wire 0x8002)
    // into -32766, which silently scales every decoded value to infinity.
    let decimal_scale_factor =
        fieldglass_core::bits::sign_magnitude_i16(u16::from_be_bytes([bytes[26], bytes[27]]));

    Ok(ProductDefinition {
        section_len,
        table_version: bytes[3],
        originating_centre: bytes[4],
        generating_process: bytes[5],
        grid_number: bytes[6],
        has_gds,
        has_bms,
        parameter_id: bytes[8],
        level_type: bytes[9],
        level_value_1: bytes[10],
        level_value_2: bytes[11],
        reference_year: bytes[12],
        reference_month: bytes[13],
        reference_day: bytes[14],
        reference_hour: bytes[15],
        reference_minute: bytes[16],
        time_unit: bytes[17],
        p1: bytes[18],
        p2: bytes[19],
        time_range: bytes[20],
        century: bytes[24],
        sub_centre: bytes[25],
        decimal_scale_factor,
    })
}

/// MARS types that are a whole ensemble's product rather than one member:
/// `em` (17, ensemble mean) and `es` (18, ensemble standard deviation).
const MARS_TYPE_EM: u8 = 17;
const MARS_TYPE_ES: u8 = 18;

/// A field of a PDS extension: its first octet and its width in octets.
type Field = (usize, usize);

/// Where one ECMWF local definition keeps its perturbation number and its
/// ensemble size, as (first octet, width), and whether its number is a member
/// whatever the size. Each layout is the definition's `grib1/local.98.<n>.def`.
///
/// Most definitions are a member only with an ensemble size above 0, the rule
/// eccodes 2.39.0 and later (ECC-1954) follow in mapping them to GRIB2
/// template 4.1 or 4.11. 15, 18, 26, 30 and 218 map to those templates
/// whatever they hold, so their number is a member at any size.
///
/// `None` for a definition that carries no perturbation number and ensemble
/// size (2 to 11, 20 to 22, 24, 25, 29, 32 to 35, 38, 39, 190 and 191; 4
/// and 29 have a number but no size, and 7 and 21 a size but no number), and
/// for three that do but are not read: 13, wave spectra, which eccodes maps
/// to templates 4.99 and 4.100; 19, the extreme forecast index and shift of
/// tails, whose number is a quantile; and 192, several local definitions in
/// one, whose offsets depend on the definitions inside it.
fn ecmwf_member_layout(definition: u8) -> Option<(Field, Field, bool)> {
    let one = ((50, 1), (51, 1));
    let (number, size) = match definition {
        1 | 14 | 17 | 18 | 26 | 27 | 28 | 30 | 31 | 36 | 37 | 40 | 49 | 50 | 218 | 244 | 245 => one,
        12 | 16 => ((50, 2), (63, 2)),
        15 => ((50, 2), (56, 2)),
        23 => ((50, 2), (81, 2)),
        _ => return None,
    };
    let any_size = matches!(definition, 15 | 18 | 26 | 30 | 218);
    Some((number, size, any_size))
}

/// The ensemble member a message names in its center's PDS extension, or
/// `None` where it names none that this reads (#1793). `pds` is the parsed
/// section and `octets` the section's bytes from its first octet, at least
/// `pds.section_len` long.
///
/// FM 92 GRIB1 has no octet for the member, so it is read from the two
/// extensions that carry one:
///
/// - ECMWF's local definitions, which ECMWF uses for center 98 and for any
///   center whose sub-center is 98. Octet 41 is the definition and 43 the
///   MARS type. Where the definition carries a perturbation number (eccodes
///   `number`) and an ensemble size, both are read at the octets that
///   definition gives them, and the number is the member where the ensemble
///   size is above 0, as eccodes 2.39.0 and later (ECC-1954) map the message
///   to template 4.1 or 4.11. The exceptions:
///   - 15, 18, 26, 30 and 218 are a member at any ensemble size, as eccodes
///     maps them;
///   - 13 (wave spectra), 19 (the extreme forecast index and shift of tails,
///     whose number is a quantile) and 192 (several definitions in one) have
///     none;
///   - the ensemble mean (`em`) or standard deviation (`es`) has none in any
///     definition, being no member of the ensemble;
///   - a two-octet number above 255 has none, since the member is a `u8`.
///
///   A control forecast is member 0.
/// - NCEP's ensemble extension, for center 7, when octet 41 (the application)
///   is 1, an ensemble, as ON388 Appendix C and eccodes' `grib1/local.7.def`
///   read it. Octet 42 is the type and 43 the identification number. The
///   member is what NCEP's own GRIB1 to GRIB2 converter (cnvgrib,
///   `pds2pdtens.F90`) writes as template 4.1's perturbation number: 0 for a
///   control (type 1), high or low resolution, and the identification number
///   for a negatively or positively perturbed forecast (types 2 and 3). A
///   cluster (4) or the whole ensemble (5) is no member. (cnvgrib itself is
///   triggered by sub-center 2, NCEP's ensemble products; this follows ON388
///   and eccodes instead.)
///
/// An NCEP pair's negative and positive perturbation (`n1` and `p1`) have one
/// number, as they do in GRIB2, where the type of ensemble forecast tells them
/// apart.
pub(crate) fn ensemble_member(pds: &ProductDefinition, octets: &[u8]) -> Option<u8> {
    // Only the section's own octets, never what follows it.
    let section = octets.get(..usize::try_from(pds.section_len).ok()?)?;
    // PDS octet n is `section[n - 1]`.
    let octet = |n: usize| section.get(n - 1).copied();
    // The unsigned value of `width` octets from octet `n`, big-endian.
    let value = |(n, width): (usize, usize)| {
        section
            .get(n - 1..n - 1 + width)?
            .iter()
            .try_fold(0u32, |acc, &b| Some((acc << 8) | u32::from(b)))
    };
    if pds.originating_centre == CENTRE_ECMWF || pds.sub_centre == CENTRE_ECMWF {
        let (number, size, any_size) = ecmwf_member_layout(octet(41)?)?;
        let (number, size) = (value(number)?, value(size)?);
        if matches!(octet(43)?, MARS_TYPE_EM | MARS_TYPE_ES) || !(any_size || size > 0) {
            return None;
        }
        u8::try_from(number).ok()
    } else if pds.originating_centre == CENTRE_NCEP {
        if octet(41)? != 1 {
            return None;
        }
        match octet(42)? {
            1 => Some(0),
            2 | 3 => octet(43),
            _ => None,
        }
    } else {
        None
    }
}

/// The PDS fields [`ensemble_member`] read a member from, each as `(first
/// octet, width)`: the member's number and, for ECMWF, the ensemble's size.
/// Empty when it read no member, and for NCEP's control, which is 0 by its
/// type (octet 42) and read from no octet. `pds` and `octets` are as
/// [`ensemble_member`] takes them.
///
/// What a caller clears from the extension to compare two members of one
/// ensemble for everything but which member each is and how large the
/// ensemble says it is (#2292).
pub(crate) fn ensemble_member_fields(pds: &ProductDefinition, octets: &[u8]) -> Vec<Field> {
    if ensemble_member(pds, octets).is_none() {
        return Vec::new();
    }
    if pds.originating_centre == CENTRE_ECMWF || pds.sub_centre == CENTRE_ECMWF {
        octets
            .get(40)
            .and_then(|&definition| ecmwf_member_layout(definition))
            .map(|(number, size, _)| vec![number, size])
            .unwrap_or_default()
    } else {
        // NCEP: `ensemble_member` named a member, so octet 41 is 1, and the
        // member is octet 43 for a perturbed forecast (types 2 and 3).
        match octets.get(41) {
            Some(2 | 3) => vec![(43, 1)],
            _ => Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Build a minimum-valid 28-byte PDS with the trailing two octets (the
    /// decimal scale factor D) set to `d_bytes`.
    fn pds_with_d(d_bytes: [u8; 2]) -> [u8; 28] {
        let mut bytes = [0u8; 28];
        bytes[0..3].copy_from_slice(&[0, 0, 28]);
        bytes[26] = d_bytes[0];
        bytes[27] = d_bytes[1];
        bytes
    }

    #[test]
    fn decimal_scale_factor_negative_uses_sign_magnitude() {
        // 0x8002 = sign bit set, magnitude 2 → D = -2.
        // Two's-complement decode would give -32766 and silently scale every
        // decoded value by 10^32766 → +inf. Regression test for the bug
        // surfaced by comparing real ECMWF files against eccodes.
        let bytes = pds_with_d([0x80, 0x02]);
        let pds = parse_product_definition(&bytes).expect("PDS parses");
        assert_eq!(pds.decimal_scale_factor, -2);
    }

    #[test]
    fn decimal_scale_factor_positive() {
        let bytes = pds_with_d([0x00, 0x03]);
        let pds = parse_product_definition(&bytes).expect("PDS parses");
        assert_eq!(pds.decimal_scale_factor, 3);
    }

    #[test]
    fn decimal_scale_factor_zero() {
        let bytes = pds_with_d([0x00, 0x00]);
        let pds = parse_product_definition(&bytes).expect("PDS parses");
        assert_eq!(pds.decimal_scale_factor, 0);
    }

    /// A PDS of `len` octets from `centre` and `sub_centre`, with the octets
    /// from 41 set to `extension`, even past the section's end, where the
    /// next section's bytes would be; the rest 0.
    fn extended(centre: u8, sub_centre: u8, len: u8, extension: &[(usize, u8)]) -> Vec<u8> {
        let mut bytes = vec![0u8; usize::from(len).max(90) + 16];
        bytes[0..3].copy_from_slice(&[0, 0, len]);
        bytes[4] = centre;
        bytes[25] = sub_centre;
        for &(octet, value) in extension {
            bytes[octet - 1] = value;
        }
        bytes
    }

    fn member(bytes: &[u8]) -> Option<u8> {
        let pds = parse_product_definition(bytes).expect("PDS parses");
        ensemble_member(&pds, bytes)
    }

    /// ECMWF local definition 1: definition, MARS type (pf = 11), number,
    /// ensemble size.
    fn ecmwf_member(definition: u8, mars_type: u8, number: u8, size: u8) -> [(usize, u8); 4] {
        [(41, definition), (43, mars_type), (50, number), (51, size)]
    }

    #[test]
    fn an_ecmwf_member_is_octet_50_of_an_ensemble() {
        let pf = ecmwf_member(1, 11, 7, 50);
        assert_eq!(member(&extended(98, 0, 52, &pf)), Some(7));
        assert_eq!(
            member(&extended(98, 0, 56, &ecmwf_member(36, 11, 3, 25))),
            Some(3)
        );
        // Another center using ECMWF's definitions by its sub-center.
        assert_eq!(member(&extended(80, 98, 52, &pf)), Some(7));
        assert_eq!(member(&extended(7, 98, 52, &pf)), Some(7));
        // The control.
        assert_eq!(
            member(&extended(98, 0, 52, &ecmwf_member(1, 10, 0, 50))),
            Some(0)
        );
    }

    /// ECC-1954 (eccodes 2.39.0): a definition that carries a perturbation
    /// number and an ensemble size is a member where the size is above 0.
    #[test]
    fn an_ecmwf_definition_with_a_sized_ensemble_is_a_member() {
        for definition in [1, 14, 17, 27, 28, 31, 36, 37, 40, 49, 50, 244, 245] {
            let pf = ecmwf_member(definition, 11, 5, 50);
            assert_eq!(member(&extended(98, 0, 60, &pf)), Some(5), "{definition}");
            let no_size = ecmwf_member(definition, 11, 5, 0);
            assert_eq!(member(&extended(98, 0, 60, &no_size)), None, "{definition}");
        }
    }

    /// The ensemble mean and standard deviation are no member in any
    /// definition, whatever eccodes maps them to.
    #[test]
    fn an_ecmwf_mean_or_spread_is_no_member() {
        for definition in [1, 14, 15, 17, 18, 26, 30, 36, 40, 50, 218, 244, 245] {
            for mars_type in [17, 18] {
                let derived = ecmwf_member(definition, mars_type, 0, 50);
                assert_eq!(
                    member(&extended(98, 0, 90, &derived)),
                    None,
                    "{definition} {mars_type}"
                );
            }
        }
    }

    /// Definitions 12, 15, 16 and 23 keep the number in octets 50-51 and the
    /// ensemble size in two octets of their own.
    #[test]
    fn a_two_octet_number_is_read_where_its_definition_puts_it() {
        let wide = |definition: u8, number: u16, size_at: usize, size: u16| {
            let [nh, nl] = number.to_be_bytes();
            let [sh, sl] = size.to_be_bytes();
            [
                (41, definition),
                (43, 11),
                (50, nh),
                (51, nl),
                (size_at, sh),
                (size_at + 1, sl),
            ]
        };
        assert_eq!(member(&extended(98, 0, 80, &wide(16, 9, 63, 51))), Some(9));
        assert_eq!(member(&extended(98, 0, 120, &wide(12, 9, 63, 51))), Some(9));
        assert_eq!(
            member(&extended(98, 0, 84, &wide(23, 11, 81, 25))),
            Some(11)
        );
        // The size's high octet alone is above 0.
        assert_eq!(
            member(&extended(98, 0, 84, &wide(23, 11, 81, 256))),
            Some(11)
        );
        assert_eq!(member(&extended(98, 0, 84, &wide(23, 11, 81, 0))), None);
        // A size of 0 at the definition's octets, past a number that is not.
        assert_eq!(member(&extended(98, 0, 80, &wide(16, 9, 63, 0))), None);
        // Above 255 there is no `u8` member.
        assert_eq!(member(&extended(98, 0, 80, &wide(16, 300, 63, 400))), None);
        // Definition 15 is a member whatever its size, at octet 56.
        assert_eq!(member(&extended(98, 0, 60, &wide(15, 8, 56, 0))), Some(8));
        // A section that ends inside the size has none.
        assert_eq!(member(&extended(98, 0, 81, &wide(23, 11, 81, 25))), None);
    }

    /// 18, 26, 30 and 218 are a member at any ensemble size; 13 (wave
    /// spectra), 19 (the extreme forecast index, whose number is a quantile)
    /// and 192 never are.
    #[test]
    fn each_ecmwf_definition_follows_its_own_rule() {
        let at = |definition, mars_type, size| {
            member(&extended(
                98,
                0,
                106,
                &ecmwf_member(definition, mars_type, 2, size),
            ))
        };
        assert_eq!(at(30, 11, 0), Some(2));
        assert_eq!(at(30, 18, 50), None);
        assert_eq!(at(18, 11, 0), Some(2));
        assert_eq!(at(26, 11, 0), Some(2));
        assert_eq!(at(218, 11, 0), Some(2));
        assert_eq!(at(244, 11, 0), None);
        assert_eq!(at(19, 11, 0), None);
        assert_eq!(at(13, 11, 50), None);
        assert_eq!(at(19, 11, 50), None);
        assert_eq!(at(192, 11, 50), None);
    }

    #[test]
    fn an_ecmwf_message_that_is_no_member_has_none() {
        // No ensemble size, the mean (17) and the spread (18).
        for ext in [
            ecmwf_member(1, 11, 7, 0),
            ecmwf_member(1, 17, 0, 50),
            ecmwf_member(1, 18, 0, 50),
            // Another local definition: 5, forecast probability, numbers its
            // probabilities in octet 50.
            ecmwf_member(5, 11, 7, 50),
        ] {
            assert_eq!(member(&extended(98, 0, 52, &ext)), None, "{ext:?}");
        }
        // Rome, with its own sub-center, writes no ECMWF definition.
        assert_eq!(
            member(&extended(80, 0, 52, &ecmwf_member(1, 11, 7, 50))),
            None
        );
    }

    #[test]
    fn a_member_past_the_section_is_not_read() {
        // A 45-octet section ends before octets 50 and 51, which are then
        // the next section's bytes: they are not read.
        assert_eq!(
            member(&extended(98, 0, 45, &ecmwf_member(1, 11, 7, 50))),
            None
        );
        assert_eq!(
            member(&extended(98, 0, 50, &ecmwf_member(1, 11, 7, 50))),
            None
        );
        assert_eq!(
            member(&extended(98, 0, 51, &ecmwf_member(1, 11, 7, 50))),
            Some(7)
        );
        // NCEP's type is octet 42, its identification number 43.
        let p5 = [(41, 1), (42, 3), (43, 5)];
        assert_eq!(member(&extended(7, 2, 41, &p5)), None);
        assert_eq!(member(&extended(7, 2, 42, &p5)), None);
        assert_eq!(member(&extended(7, 2, 43, &p5)), Some(5));
        assert_eq!(
            member(&extended(98, 0, 28, &ecmwf_member(1, 11, 7, 50))),
            None
        );
        assert_eq!(member(&extended(7, 2, 28, &p5)), None);
    }

    #[test]
    fn an_ncep_member_is_read_from_its_type() {
        let ncep = |kind: u8, id: u8| member(&extended(7, 2, 45, &[(41, 1), (42, kind), (43, id)]));
        assert_eq!(ncep(1, 1), Some(0), "high-resolution control");
        assert_eq!(ncep(1, 2), Some(0), "low-resolution control");
        assert_eq!(ncep(2, 1), Some(1), "n1");
        assert_eq!(ncep(3, 1), Some(1), "p1");
        assert_eq!(ncep(3, 20), Some(20));
        assert_eq!(ncep(4, 1), None, "a cluster");
        assert_eq!(ncep(5, 0), None, "the whole ensemble");
        assert_eq!(ncep(0, 3), None, "no type ON388 defines");
        // Octet 41 is not 1, an ensemble.
        let other = extended(7, 2, 45, &[(41, 2), (42, 3), (43, 5)]);
        assert_eq!(member(&other), None);
        // Another center with NCEP's octets.
        let ukmo = extended(74, 2, 45, &[(41, 1), (42, 3), (43, 5)]);
        assert_eq!(member(&ukmo), None);
    }

    fn member_fields(bytes: &[u8]) -> Vec<Field> {
        let pds = parse_product_definition(bytes).expect("PDS parses");
        ensemble_member_fields(&pds, bytes)
    }

    /// The octets a member is read from are where its definition puts the
    /// number and the ensemble size, one octet or two each, and NCEP's octet
    /// 43 for a perturbed forecast; none where no member is read, or the
    /// member is a control by its type (#2292).
    #[test]
    fn the_member_field_is_where_the_number_was_read() {
        assert_eq!(
            member_fields(&extended(98, 0, 52, &ecmwf_member(1, 11, 7, 50))),
            [(50, 1), (51, 1)]
        );
        let sixteen = extended(98, 0, 64, &[(41, 16), (43, 11), (51, 9), (64, 51)]);
        assert_eq!(member_fields(&sixteen), [(50, 2), (63, 2)]);
        // The mean is no member, so nothing is cleared.
        assert_eq!(
            member_fields(&extended(98, 0, 52, &ecmwf_member(1, 17, 0, 50))),
            []
        );
        let ncep =
            |kind: u8, id: u8| member_fields(&extended(7, 2, 45, &[(41, 1), (42, kind), (43, id)]));
        assert_eq!(ncep(3, 5), [(43, 1)]);
        assert_eq!(ncep(2, 1), [(43, 1)]);
        assert_eq!(ncep(1, 2), [], "a control's member is its type");
        assert_eq!(ncep(4, 1), [], "a cluster");
    }
}

//! GRIB2 Bit-Map Section (§6).
//!
//! §6 carries an optional per-grid-point presence mask. The "bit-map
//! indicator" (octet 6) tells the decoder how to obtain the bitmap:
//!
//! - `0` — bitmap is included in this section (octets 7+, MSB-first packed
//!   bits).
//! - `1..=253` — predefined bitmap (rare; not used by NCEP / ECMWF
//!   operational products).
//! - `254` — a bitmap defined earlier in the same message applies, which a
//!   message that carries several fields uses (FM 92 code form, Note 4). The
//!   reader resolves it when it scans the message, pointing the field's
//!   `bms_range` at the §6 that defined the bitmap (#1840), so this module
//!   sees that section. A 254 the reader could not resolve reaches the parser
//!   here and is refused as damage, [`FieldglassError::Parse`].
//! - `255` — no bitmap; every grid point is present.
//!
//! Spec reference: WMO Manual on Codes Vol I.2 (FM 92 GRIB Edition 2),
//! Section 6 + Code Table 6.0.

use crate::section::{SECTION_HEADER_LEN, SectionHeader};
use fieldglass_core::FieldglassError;
use fieldglass_core::bitmap::unpack_bitmap;
use fieldglass_core::error::counted;

/// Section number for the Bit-Map Section.
pub(crate) const BMS_SECTION_NUMBER: u8 = 6;

/// "A bit-map is present and applies to this product" — bitmap follows
/// inline at octet 7.
pub(crate) const BMS_INDICATOR_PRESENT: u8 = 0;

/// "A bit-map previously defined in the same GRIB2 message is used."
/// [`crate::Grib2Reader`] resolves it to the section that defined the bitmap;
/// the parser refuses one that reaches it unresolved.
pub(crate) const BMS_INDICATOR_PREVIOUS: u8 = 254;

/// "A bit-map is not present" — every grid point in §7 is real.
pub(crate) const BMS_INDICATOR_NONE: u8 = 255;

/// Byte offset of the indicator within §6 — straight after the 5-byte header.
///
/// Public because a caller that only needs to know *whether* a message has a
/// bitmap should not pay for one: [`parse_bit_map_with_header`] materializes a
/// `bool` per grid point, which is the right cost when the flags are about to
/// be used and an eight-fold amplification when they are not (#463).
pub(crate) const BMS_INDICATOR_OFFSET: usize = SECTION_HEADER_LEN;

/// Minimum byte length of a BMS — header (5) + indicator (1).
const BMS_MIN_LEN: usize = SECTION_HEADER_LEN + 1;

/// Parsed contents of the Bit-Map Section.
#[derive(Debug, Clone)]
pub(crate) struct BitMapSection {
    /// Bit-map indicator (WMO Code Table 6.0). `Some(bitmap)` only when
    /// `indicator == 0`; for indicator 1..=254 the `bitmap` field is empty
    /// (predefined / reuse-previous handling lives outside this section).
    pub indicator: u8,
    /// Decoded per-grid-point presence flags, populated only when
    /// `indicator == 0`. Length equals the expected grid-point count
    /// passed at parse time; trailing pad bits in the last byte are
    /// discarded.
    pub bitmap: Vec<bool>,
}

impl BitMapSection {
    /// `true` when the section carries an inline bitmap that callers
    /// should consult per grid point.
    pub(crate) fn has_inline_bitmap(&self) -> bool {
        self.indicator == BMS_INDICATOR_PRESENT
    }
}

#[cfg(test)]
/// Parse the Bit-Map Section starting at `bytes[0]`. `grid_points` is the
/// number of points the bitmap is expected to cover (taken from §3 GDS) —
/// trailing pad bits in the last byte are discarded.
pub(crate) fn parse_bit_map(
    bytes: &[u8],
    grid_points: usize,
) -> Result<BitMapSection, FieldglassError> {
    let header = crate::section::parse_section_header(bytes)?;
    parse_bit_map_with_header(bytes, header, grid_points)
}

/// Variant for callers that have already read the section header.
pub(crate) fn parse_bit_map_with_header(
    bytes: &[u8],
    header: SectionHeader,
    grid_points: usize,
) -> Result<BitMapSection, FieldglassError> {
    if header.number != BMS_SECTION_NUMBER {
        return Err(FieldglassError::Parse(format!(
            "expected BMS (section {BMS_SECTION_NUMBER}), got section {}",
            header.number
        ))
        .citing(&crate::rules::SECTION_ORDER));
    }
    let len = header.length as usize;
    if len < BMS_MIN_LEN {
        return Err(FieldglassError::Parse(format!(
            "BMS section length {len} is below the {BMS_MIN_LEN}-byte minimum"
        ))
        .citing(&crate::rules::SECTION_LENGTH));
    }
    if bytes.len() < len {
        return Err(FieldglassError::Parse(format!(
            "BMS declares length {len} but only {} available",
            counted(bytes.len(), "byte")
        ))
        .citing(&crate::rules::SECTION_LENGTH));
    }

    let indicator = bytes[BMS_INDICATOR_OFFSET];
    let bitmap = match indicator {
        BMS_INDICATOR_PRESENT => decode_inline_bitmap(&bytes[6..len], grid_points)?,
        BMS_INDICATOR_NONE => Vec::new(),
        // The reader points a 254 at the §6 that defined its bitmap, so one
        // that reaches here has none: Code Table 6.0 gives 254 a meaning only
        // when an earlier field of the message defined a bitmap for a grid of
        // this size, so the message is damaged (#1061).
        BMS_INDICATOR_PREVIOUS => {
            return Err(FieldglassError::Parse(format!(
                "BMS indicator {indicator} applies a bitmap defined earlier in the same \
                 message, and none earlier in it defines one for a grid of this size"
            ))
            .citing(&crate::rules::BITMAP_PREVIOUS));
        }
        // 1..=253: predefined bitmap indexes. Surface as unsupported with
        // the code in the message so callers can act on it specifically.
        n => {
            return Err(FieldglassError::UnsupportedSection(format!(
                "BMS indicator {n} (predefined bitmap) is not supported"
            )));
        }
    };

    Ok(BitMapSection { indicator, bitmap })
}

/// Unpack the MSB-first inline bitmap bytes into one `bool` per grid point,
/// with the proved `fieldglass_core::bitmap::unpack_bitmap`. Errors when the
/// byte slice is shorter than `ceil(grid_points / 8)`: the bitmap has one bit
/// per grid point (Section 6, octet 7 onwards), so a shorter one cannot say
/// which points are present.
fn decode_inline_bitmap(bytes: &[u8], grid_points: usize) -> Result<Vec<bool>, FieldglassError> {
    unpack_bitmap(bytes, grid_points)
        .ok_or_else(|| bitmap_short(bytes.len() as u64, grid_points as u64))
}

/// The refusal of an inline bit map of `held` bytes for a grid of
/// `grid_points` points, fewer than the one bit a point it needs.
pub(crate) fn bitmap_short(held: u64, grid_points: u64) -> FieldglassError {
    FieldglassError::Parse(format!(
        "BMS bitmap needs {counted_a} for {counted_b}, got {held}",
        counted_a = counted(grid_points.div_ceil(8), "byte"),
        counted_b = counted(grid_points, "point")
    ))
    .citing(&crate::rules::BITMAP_LENGTH)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Build a BMS with indicator 0 and an inline bitmap whose bits match
    /// the given `flags` (one bool per grid point).
    fn build_bms_inline(flags: &[bool]) -> Vec<u8> {
        let bitmap_bytes = flags.len().div_ceil(8);
        let len = SECTION_HEADER_LEN as u32 + 1 + bitmap_bytes as u32;
        let mut buf = Vec::with_capacity(len as usize);
        buf.extend_from_slice(&len.to_be_bytes());
        buf.push(BMS_SECTION_NUMBER);
        buf.push(BMS_INDICATOR_PRESENT);
        let mut packed = vec![0u8; bitmap_bytes];
        for (i, &b) in flags.iter().enumerate() {
            if b {
                packed[i / 8] |= 1 << (7 - (i % 8));
            }
        }
        buf.extend_from_slice(&packed);
        buf
    }

    #[test]
    fn parses_inline_bitmap_round_trip() {
        let flags = [
            true, false, true, true, false, false, true, false, true, true,
        ];
        let bytes = build_bms_inline(&flags);
        let bms = parse_bit_map(&bytes, flags.len()).expect("parse");
        assert_eq!(bms.indicator, BMS_INDICATOR_PRESENT);
        assert!(bms.has_inline_bitmap());
        assert_eq!(bms.bitmap, flags);
    }

    #[test]
    fn parses_no_bitmap_indicator() {
        let mut buf: Vec<u8> = Vec::new();
        let len = (SECTION_HEADER_LEN + 1) as u32;
        buf.extend_from_slice(&len.to_be_bytes());
        buf.push(BMS_SECTION_NUMBER);
        buf.push(BMS_INDICATOR_NONE);
        let bms = parse_bit_map(&buf, 1024).expect("parse");
        assert_eq!(bms.indicator, BMS_INDICATOR_NONE);
        assert!(!bms.has_inline_bitmap());
        assert!(bms.bitmap.is_empty());
    }

    #[test]
    fn rejects_reuse_previous_indicator() {
        let mut buf: Vec<u8> = Vec::new();
        let len = (SECTION_HEADER_LEN + 1) as u32;
        buf.extend_from_slice(&len.to_be_bytes());
        buf.push(BMS_SECTION_NUMBER);
        buf.push(BMS_INDICATOR_PREVIOUS);
        let err = parse_bit_map(&buf, 1024).expect_err("must reject");
        assert!(
            err.to_string()
                .contains("defined earlier in the same message"),
            "names the earlier bitmap, got: {err}",
        );
        // Code Table 6.0 gives 254 a meaning only when an earlier §6 of the
        // message defined a bitmap, so one that reaches here is damage
        // (#1061).
        assert!(matches!(err.kind(), FieldglassError::Parse(_)), "{err:?}");
    }

    #[test]
    fn rejects_predefined_indicator() {
        let mut buf: Vec<u8> = Vec::new();
        let len = (SECTION_HEADER_LEN + 1) as u32;
        buf.extend_from_slice(&len.to_be_bytes());
        buf.push(BMS_SECTION_NUMBER);
        buf.push(42); // predefined bitmap id 42
        let err = parse_bit_map(&buf, 1024).expect_err("must reject");
        assert!(
            err.to_string().contains("predefined bitmap"),
            "names predefined, got: {err}",
        );
    }

    #[test]
    fn rejects_truncated_inline_bitmap() {
        // Declare the section length too short to hold the bitmap bytes
        // for the requested grid-point count.
        let mut buf: Vec<u8> = Vec::new();
        let len = (SECTION_HEADER_LEN + 1 + 1) as u32; // 1 byte = 8 points max
        buf.extend_from_slice(&len.to_be_bytes());
        buf.push(BMS_SECTION_NUMBER);
        buf.push(BMS_INDICATOR_PRESENT);
        buf.push(0xFF);
        let err = parse_bit_map(&buf, 100).expect_err("must reject");
        assert!(
            err.to_string().contains("BMS bitmap needs"),
            "names bitmap-size shortfall, got: {err}",
        );
    }

    #[test]
    fn rejects_wrong_section_number() {
        let mut bytes = build_bms_inline(&[true, false]);
        bytes[4] = 5;
        assert!(parse_bit_map(&bytes, 2).is_err());
    }

    #[test]
    fn rejects_section_length_below_minimum() {
        // Section header says length = 5 (just the 5-byte preamble), below
        // the 6-byte BMS minimum that includes the indicator octet.
        let mut buf: Vec<u8> = Vec::new();
        buf.extend_from_slice(&5u32.to_be_bytes());
        buf.push(BMS_SECTION_NUMBER);
        let err = parse_bit_map(&buf, 1024).expect_err("must reject");
        assert!(
            err.to_string().contains("BMS section length"),
            "error names BMS length shortfall, got: {err}",
        );
    }

    #[test]
    fn rejects_bytes_shorter_than_declared_length() {
        // Declare length 100 but provide only 6 bytes — the bounds check
        // must reject before reading the indicator.
        let mut buf: Vec<u8> = Vec::new();
        buf.extend_from_slice(&100u32.to_be_bytes());
        buf.push(BMS_SECTION_NUMBER);
        buf.push(BMS_INDICATOR_NONE);
        let err = parse_bit_map(&buf, 1024).expect_err("must reject");
        assert!(
            err.to_string().contains("BMS declares length"),
            "error names declared-length overshoot, got: {err}",
        );
    }

    #[test]
    fn drops_pad_bits_in_last_byte() {
        // 10-bit bitmap encoded in 2 bytes — only the first 10 bits matter,
        // the remaining 6 pad bits should be ignored.
        let flags = [true; 10];
        let mut bytes = build_bms_inline(&flags);
        // Flip the pad bits to 1s — the decoder must still report 10 trues.
        *bytes.last_mut().unwrap() |= 0b0011_1111;
        let bms = parse_bit_map(&bytes, 10).expect("parse");
        assert_eq!(bms.bitmap.len(), 10);
        assert!(bms.bitmap.iter().all(|b| *b));
    }
}

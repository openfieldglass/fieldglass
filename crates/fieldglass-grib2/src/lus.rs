//! GRIB2 Local Use Section (§2).
//!
//! §2 is **optional**. Centers use it for opaque, center-specific metadata;
//! the WMO spec deliberately does not define its contents. We surface the
//! byte range so callers (and future center-specific decoders) can pull the
//! raw bytes without re-walking sections.

use crate::section::SectionHeader;
use fieldglass_core::FieldglassError;
use fieldglass_core::error::counted;

/// Section number for the Local Use Section.
pub(crate) const LUS_SECTION_NUMBER: u8 = 2;

/// Parsed contents of the Local Use Section. The body is opaque, so only the
/// length is kept: the reader records the section's byte range from it.
#[derive(Debug, Clone, Copy)]
pub(crate) struct LocalUseSection {
    /// Length of the section in bytes, from its own 4-octet length prefix.
    pub section_length: u32,
}

#[cfg(test)]
/// Parse the Local Use Section starting at `bytes[0]`.
pub(crate) fn parse_local_use(bytes: &[u8]) -> Result<LocalUseSection, FieldglassError> {
    let header = crate::section::parse_section_header(bytes)?;
    parse_local_use_with_header(bytes, header)
}

/// Variant for callers that have already read the section header.
pub(crate) fn parse_local_use_with_header(
    bytes: &[u8],
    header: SectionHeader,
) -> Result<LocalUseSection, FieldglassError> {
    if header.number != LUS_SECTION_NUMBER {
        return Err(FieldglassError::Parse(format!(
            "expected LUS (section {LUS_SECTION_NUMBER}), got section {}",
            header.number
        ))
        .citing(&crate::rules::SECTION_ORDER));
    }
    let len = header.length as usize;
    if bytes.len() < len {
        return Err(FieldglassError::Parse(format!(
            "LUS declares length {len} but only {} available",
            counted(bytes.len(), "byte")
        ))
        .citing(&crate::rules::SECTION_LENGTH));
    }
    Ok(LocalUseSection {
        section_length: header.length,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::section::SECTION_HEADER_LEN;

    fn build_lus(local_data: &[u8]) -> Vec<u8> {
        let len = (SECTION_HEADER_LEN + local_data.len()) as u32;
        let mut buf = Vec::with_capacity(len as usize);
        buf.extend_from_slice(&len.to_be_bytes());
        buf.push(LUS_SECTION_NUMBER);
        buf.extend_from_slice(local_data);
        buf
    }

    #[test]
    fn parses_lus_with_payload() {
        let bytes = build_lus(&[0xAA, 0xBB, 0xCC, 0xDD]);
        let lus = parse_local_use(&bytes).expect("parse");
        assert_eq!(lus.section_length, 9);
    }

    #[test]
    fn parses_empty_payload() {
        let bytes = build_lus(&[]);
        let lus = parse_local_use(&bytes).expect("parse");
        assert_eq!(lus.section_length, 5);
    }

    #[test]
    fn rejects_wrong_section_number() {
        let mut bytes = build_lus(&[0xAA]);
        bytes[4] = 1; // claim to be IDS
        let err = parse_local_use(&bytes).expect_err("must reject");
        assert!(err.to_string().contains("section"));
    }

    #[test]
    fn rejects_length_exceeding_buffer() {
        let mut bytes = build_lus(&[0xAA, 0xBB]);
        bytes[0..4].copy_from_slice(&100u32.to_be_bytes());
        assert!(parse_local_use(&bytes).is_err());
    }
}

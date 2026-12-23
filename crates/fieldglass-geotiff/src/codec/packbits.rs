//! PackBits (compression 32773), TIFF 6.0 section 9: a run-length code of a
//! header byte `n` and what follows it.
//!
//! - `n` from 0 to 127: the next `n + 1` bytes, as they are.
//! - `n` from -127 to -1: the next byte, `1 - n` times.
//! - `n` of -128: nothing.

use fieldglass_core::FieldglassError;
use fieldglass_core::error::counted;

/// Decode one PackBits block to at most `limit` bytes.
pub(super) fn decode(data: &[u8], limit: usize) -> Result<Vec<u8>, FieldglassError> {
    // Two input bytes make at most 128 output bytes, so a buffer this large
    // never reallocates and never outgrows the limit.
    let bound = data.len().div_ceil(2).saturating_mul(128);
    let mut out = Vec::with_capacity(limit.min(bound));
    let mut at = 0;
    while let Some(&header) = data.get(at) {
        at += 1;
        let n = header as i8;
        let (run, literal) = match n {
            0..=127 => (usize::from(header) + 1, true),
            -128 => continue,
            _ => (usize::from(n.unsigned_abs()) + 1, false),
        };
        if run > limit - out.len() {
            return Err(super::past_limit("PackBits", limit));
        }
        if literal {
            let bytes = data.get(at..at + run).ok_or_else(|| {
                FieldglassError::Parse(format!(
                    "TIFF: a PackBits block ends inside a literal run of {counted_a}",
                    counted_a = counted(run, "byte")
                ))
            })?;
            out.extend_from_slice(bytes);
            at += run;
        } else {
            let &byte = data.get(at).ok_or_else(|| {
                FieldglassError::Parse(
                    "TIFF: a PackBits block ends before the byte its last run repeats".to_owned(),
                )
            })?;
            out.resize(out.len() + run, byte);
            at += 1;
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The worked example in TIFF 6.0 section 9.
    #[test]
    fn decodes_the_spec_example() {
        let packed = [
            0xFE, 0xAA, 0x02, 0x80, 0x00, 0x2A, 0xFD, 0xAA, 0x03, 0x80, 0x00, 0x2A, 0x22, 0xF7,
            0xAA,
        ];
        let unpacked = [
            0xAA, 0xAA, 0xAA, 0x80, 0x00, 0x2A, 0xAA, 0xAA, 0xAA, 0xAA, 0x80, 0x00, 0x2A, 0x22,
            0xAA, 0xAA, 0xAA, 0xAA, 0xAA, 0xAA, 0xAA, 0xAA, 0xAA, 0xAA,
        ];
        assert_eq!(decode(&packed, 24).unwrap(), unpacked);
    }

    #[test]
    fn minus_128_is_a_no_op() {
        assert_eq!(decode(&[0x80, 0x00, 7, 0x80], 1).unwrap(), [7]);
    }

    #[test]
    fn a_run_past_the_limit_is_refused() {
        // 128 copies of 5, into room for 127.
        let err = decode(&[0x81, 5], 127).unwrap_err();
        assert!(
            err.to_string().contains("decodes past the 127 bytes"),
            "{err}"
        );
        assert_eq!(decode(&[0x81, 5], 128).unwrap(), [5; 128]);
        let err = decode(&[0x01, 1, 2], 1).unwrap_err();
        assert!(err.to_string().contains("decodes past"), "{err}");
    }

    #[test]
    fn a_run_cut_short_is_refused() {
        let err = decode(&[0x03, 1, 2], 10).unwrap_err();
        assert!(err.to_string().contains("inside a literal run"), "{err}");
        let err = decode(&[0xFF], 10).unwrap_err();
        assert!(err.to_string().contains("before the byte"), "{err}");
    }
}

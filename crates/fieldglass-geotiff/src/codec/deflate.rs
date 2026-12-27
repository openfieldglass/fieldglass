//! Deflate (compression 8, and 32946), a zlib stream (RFC 1950) per block, as
//! libtiff's `tif_zip.c` reads and writes it.
//!
//! The loop is `fieldglass-zarr`'s `deflate::inflate` with the zlib framing
//! only: `miniz_oxide`'s own `decompress_to_vec_*_with_limit` grows its buffer
//! with `Vec::resize`, which can reserve nearly twice the limit on the last
//! step (#981), so the buffer here grows with
//! [`output_limits::grow_toward`] and is never larger than the limit.

use fieldglass_core::FieldglassError;
use fieldglass_core::output_limits;

/// Inflate one zlib stream to at most `limit` bytes.
pub(super) fn inflate_zlib(data: &[u8], limit: usize) -> Result<Vec<u8>, FieldglassError> {
    use miniz_oxide::inflate::TINFLStatus;
    use miniz_oxide::inflate::core::{DecompressorOxide, decompress, inflate_flags};

    // The block's size is stated by the IFD, not the stream, so the first
    // buffer is cut to what this stream could fill (#986).
    let hint = limit.min(output_limits::inflate_bound(data.len()));
    // One slice that never wraps, so a back-reference reaches anything
    // already written; the zlib header and Adler-32 trailer are checked.
    let flags = inflate_flags::TINFL_FLAG_USING_NON_WRAPPING_OUTPUT_BUF
        | inflate_flags::TINFL_FLAG_PARSE_ZLIB_HEADER;
    let mut out = Vec::new();
    output_limits::grow_toward(&mut out, hint, limit);
    let mut state = Box::<DecompressorOxide>::default();
    let mut input = data;
    let mut written = 0;
    loop {
        let (status, consumed, produced) = decompress(&mut state, input, &mut out, written, flags);
        written += produced;
        input = input.get(consumed..).unwrap_or_default();
        match status {
            TINFLStatus::Done => {
                out.truncate(written);
                return Ok(out);
            }
            TINFLStatus::HasMoreOutput => {
                if !output_limits::grow_toward(&mut out, hint, limit) {
                    return Err(super::past_limit("Deflate", limit));
                }
            }
            // The status only, never the partial output.
            failed => {
                let why = miniz_oxide::inflate::DecompressError {
                    status: failed,
                    output: Vec::new(),
                };
                return Err(FieldglassError::Parse(format!(
                    "TIFF: a Deflate block failed to inflate: {why}"
                )));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A corrupt stream is refused in words, with no decoder variant name.
    #[test]
    fn a_corrupt_stream_is_refused_in_words() {
        let mut stream = miniz_oxide::deflate::compress_to_vec_zlib(&[0u8; 64], 6);
        let at = stream.len() - 2;
        stream[at] ^= 0xFF; // inside the Adler-32 trailer
        let err = inflate_zlib(&stream, 64).unwrap_err();
        assert_eq!(
            err.to_string(),
            "parse error: TIFF: a Deflate block failed to inflate: Adler32 checksum mismatch"
        );
    }
}

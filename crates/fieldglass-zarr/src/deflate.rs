//! The two DEFLATE wrappers Zarr reaches: zlib and gzip.
//!
//! Both hold the same compressed stream (RFC 1951) behind different framing,
//! and Zarr's two editions ask for different ones — the numcodecs `zlib` codec
//! is RFC 1950 and both the numcodecs `gzip` codec and Zarr v3's `gzip` are
//! RFC 1952. Handing a gzip stream to a zlib reader fails on the first byte, so
//! the distinction is not academic.
//!
//! `miniz_oxide` reads zlib and raw streams; the gzip member header is parsed
//! here, because it is a handful of optional fields and one of them
//! (`FEXTRA`) is length-prefixed in a way a fixed-size skip gets wrong.

use fieldglass_core::FieldglassError;
use fieldglass_core::error::counted;
use fieldglass_core::output_limits;

/// Inflate an RFC 1950 zlib stream to at most `limit` bytes.
pub(crate) fn inflate_zlib(data: &[u8], limit: usize) -> Result<Vec<u8>, FieldglassError> {
    inflate(data, Framing::Zlib, first_guess(data), limit, "zlib")
}

/// The framing around the DEFLATE stream [`inflate`] reads.
#[derive(Clone, Copy)]
pub(crate) enum Framing {
    /// RFC 1950: a two-byte header and an Adler-32 trailer, both checked.
    Zlib,
    /// RFC 1951 alone: what is left of a gzip member once its header is
    /// parsed.
    Raw,
}

/// `miniz_oxide`'s own first guess at a stream's output, twice its length:
/// the start for a buffer whose final length is not known.
pub(crate) fn first_guess(data: &[u8]) -> usize {
    data.len().saturating_mul(2)
}

/// Inflate one DEFLATE stream to at most `limit` bytes, into a buffer that
/// starts at `hint` bytes; `what` names the stream in an error.
///
/// A caller that knows the exact output length passes it as `hint`, so a valid
/// stream fills one zeroed allocation and nothing is copied; growing toward it
/// would briefly hold the old buffer and the new one on each step. A length
/// stated outside the stream is first bounded by [`output_limits::inflate_bound`], so
/// a short stream is not handed more than it could fill (#986).
///
/// `miniz_oxide`'s `decompress_to_vec_*_with_limit` caps what it writes but
/// grows its buffer with `Vec::resize`, whose amortized growth can reserve
/// nearly twice the limit on the last step (#981). So the loop is ours, around
/// the same decoder with the same flags, and grows the buffer with
/// [`output_limits::grow_toward`]: nothing it allocates is larger than `limit`.
pub(crate) fn inflate(
    data: &[u8],
    framing: Framing,
    hint: usize,
    limit: usize,
    what: &str,
) -> Result<Vec<u8>, FieldglassError> {
    use miniz_oxide::inflate::TINFLStatus;
    use miniz_oxide::inflate::core::{DecompressorOxide, decompress, inflate_flags};

    // The output is one slice that never wraps, so a back-reference can reach
    // anything already written.
    let mut flags = inflate_flags::TINFL_FLAG_USING_NON_WRAPPING_OUTPUT_BUF;
    if let Framing::Zlib = framing {
        flags |= inflate_flags::TINFL_FLAG_PARSE_ZLIB_HEADER;
    }
    let mut out = Vec::new();
    // A zero limit leaves the buffer empty, which only an empty stream fits.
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
                    return Err(FieldglassError::Parse(format!(
                        "{what} stream inflates past the {limit}-byte ceiling"
                    )));
                }
            }
            // Only the status: the partial output that `DecompressError`'s
            // `Debug` used to print could put megabytes into the message.
            failed => {
                let why = miniz_oxide::inflate::DecompressError {
                    status: failed,
                    output: Vec::new(),
                };
                return Err(FieldglassError::Parse(format!(
                    "{what} stream failed to inflate: {why}"
                )));
            }
        }
    }
}

/// Inflate an RFC 1952 gzip member: parse the header, inflate the raw stream,
/// and check the trailer's length against what came out.
///
/// The trailing CRC-32 is *not* checked: this crate has no CRC-32 (IEEE)
/// implementation, and the `crc32c` codec's Castagnoli polynomial is a
/// different checksum. The length check below is the part that catches a
/// truncated member, which is the failure that actually happens.
pub(crate) fn inflate_gzip(data: &[u8], limit: usize) -> Result<Vec<u8>, FieldglassError> {
    let body = gzip_body(data)?;
    let out = inflate(body, Framing::Raw, first_guess(body), limit, "gzip")?;
    // ISIZE is the uncompressed length modulo 2^32, which is exactly how the
    // trailer states it, so the comparison is on the low 32 bits.
    let isize_field = u32::from_le_bytes([
        data[data.len() - 4],
        data[data.len() - 3],
        data[data.len() - 2],
        data[data.len() - 1],
    ]);
    if out.len() as u32 != isize_field {
        return Err(FieldglassError::Parse(format!(
            "gzip member decoded to {counted_a} but its trailer declares {isize_field}",
            counted_a = counted(out.len(), "byte")
        )));
    }
    Ok(out)
}

/// The raw DEFLATE bytes of a gzip member: everything between the header's
/// optional fields and the eight-byte trailer.
fn gzip_body(data: &[u8]) -> Result<&[u8], FieldglassError> {
    /// Header up to and including the OS byte, plus the eight-byte trailer.
    const FIXED: usize = 10 + 8;
    if data.len() < FIXED {
        return Err(FieldglassError::Parse(format!(
            "gzip member is {counted_a}, too short to hold a header and a trailer",
            counted_a = counted(data.len(), "byte")
        )));
    }
    if data[0] != 0x1F || data[1] != 0x8B {
        return Err(FieldglassError::Parse(
            "gzip member does not start with the 1f 8b magic".to_string(),
        ));
    }
    // RFC 1952 §2.3.1 defines method 8, DEFLATE, and reserves 0 to 7, so any
    // other method is a damaged member, not one this reader leaves alone
    // (#1061).
    if data[2] != 8 {
        return Err(FieldglassError::Parse(format!(
            "gzip compression method {} is not 8, DEFLATE, the only method RFC 1952 \
             defines",
            data[2]
        )));
    }
    let flags = data[3];
    let mut pos = 10usize;
    let end = data.len() - 8;

    // FEXTRA: a two-byte length then that many bytes.
    if flags & 0x04 != 0 {
        let len_bytes = data
            .get(pos..pos + 2)
            .ok_or_else(|| truncated("FEXTRA length"))?;
        let extra = u16::from_le_bytes([len_bytes[0], len_bytes[1]]) as usize;
        pos = pos
            .checked_add(2 + extra)
            .filter(|&p| p <= end)
            .ok_or_else(|| truncated("FEXTRA field"))?;
    }
    // FNAME and FCOMMENT: NUL-terminated strings.
    for (bit, what) in [(0x08u8, "FNAME"), (0x10, "FCOMMENT")] {
        if flags & bit != 0 {
            let rest = data.get(pos..end).ok_or_else(|| truncated(what))?;
            let nul = rest
                .iter()
                .position(|&b| b == 0)
                .ok_or_else(|| truncated(what))?;
            pos += nul + 1;
        }
    }
    // FHCRC: a two-byte header checksum.
    if flags & 0x02 != 0 {
        pos = pos
            .checked_add(2)
            .filter(|&p| p <= end)
            .ok_or_else(|| truncated("FHCRC field"))?;
    }
    data.get(pos..end)
        .ok_or_else(|| truncated("deflate stream"))
}

fn truncated(what: &str) -> FieldglassError {
    FieldglassError::Parse(format!("gzip member ends inside its {what}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Build a gzip member around a raw deflate stream, with whichever optional
    /// header fields are asked for. Hand-built rather than produced by an
    /// encoder, so the test states the framing rather than replaying it.
    fn gzip(payload: &[u8], flags: u8, extras: &[u8]) -> Vec<u8> {
        let raw = miniz_oxide::deflate::compress_to_vec(payload, 6);
        let mut out = vec![0x1F, 0x8B, 8, flags, 0, 0, 0, 0, 0, 0xFF];
        out.extend_from_slice(extras);
        out.extend_from_slice(&raw);
        out.extend_from_slice(&0u32.to_le_bytes()); // CRC-32, not checked
        out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        out
    }

    #[test]
    fn inflates_a_plain_gzip_member() {
        let payload: Vec<u8> = (0..200u8).collect();
        assert_eq!(
            inflate_gzip(&gzip(&payload, 0, &[]), 1 << 20).unwrap(),
            payload
        );
    }

    /// Each optional header field moves the start of the deflate stream, and
    /// `FEXTRA` moves it by an amount only its own length prefix states. A
    /// fixed-size skip decodes garbage here.
    #[test]
    fn skips_every_optional_header_field() {
        let payload = b"the quick brown fox".to_vec();
        // FEXTRA (0x04): two length bytes then five bytes of subfield.
        let extra = [0x05, 0x00, 1, 2, 3, 4, 5];
        assert_eq!(
            inflate_gzip(&gzip(&payload, 0x04, &extra), 1 << 20).unwrap(),
            payload
        );
        // FNAME (0x08) and FCOMMENT (0x10), both NUL-terminated.
        assert_eq!(
            inflate_gzip(&gzip(&payload, 0x08, b"chunk.bin\0"), 1 << 20).unwrap(),
            payload
        );
        assert_eq!(
            inflate_gzip(&gzip(&payload, 0x18, b"chunk.bin\0a comment\0"), 1 << 20).unwrap(),
            payload
        );
        // FHCRC (0x02): two more bytes before the stream.
        assert_eq!(
            inflate_gzip(&gzip(&payload, 0x02, &[0xAB, 0xCD]), 1 << 20).unwrap(),
            payload
        );
    }

    /// A zlib stream is not a gzip member and vice versa; each reader must
    /// refuse the other's framing rather than inflate it into noise.
    #[test]
    fn the_two_wrappers_are_not_interchangeable() {
        let payload = b"wrapped".to_vec();
        let zlib = miniz_oxide::deflate::compress_to_vec_zlib(&payload, 6);
        assert_eq!(inflate_zlib(&zlib, 1 << 20).unwrap(), payload);
        assert!(inflate_gzip(&zlib, 1 << 20).is_err());
        assert!(inflate_zlib(&gzip(&payload, 0, &[]), 1 << 20).is_err());
    }

    /// A member whose trailer disagrees with what came out is truncated or
    /// corrupt, and saying so beats handing back a short chunk.
    #[test]
    fn refuses_a_member_whose_trailer_disagrees() {
        let payload = b"length matters".to_vec();
        let mut member = gzip(&payload, 0, &[]);
        let len = member.len();
        member[len - 4] ^= 0xFF;
        let err = inflate_gzip(&member, 1 << 20).unwrap_err();
        assert!(
            matches!(&err, FieldglassError::Parse(m) if m.contains("trailer declares")),
            "got {err:?}"
        );
    }

    #[test]
    fn refuses_truncated_and_foreign_members() {
        assert!(inflate_gzip(&[0x1F, 0x8B, 8], 1 << 20).is_err());
        assert!(inflate_gzip(&[0u8; 32], 1 << 20).is_err());
        // RFC 1952 §2.3.1 defines only method 8, DEFLATE, and reserves 0 to
        // 7, so any other method is a damaged member (#1061).
        for method in [0u8, 7, 9, 255] {
            let mut wrong = gzip(b"x", 0, &[]);
            wrong[2] = method;
            let err = inflate_gzip(&wrong, 1 << 20).unwrap_err();
            assert!(
                matches!(&err, FieldglassError::Parse(m) if m.contains("RFC 1952")),
                "method {method}: {err:?}"
            );
        }
        // FNAME with no terminator inside the member.
        let mut unterminated = gzip(b"x", 0x08, &[]);
        unterminated[3] = 0x08;
        assert!(inflate_gzip(&unterminated, 1 << 20).is_err());
    }

    #[test]
    fn the_ceiling_is_enforced() {
        let payload = vec![0u8; 4096];
        assert!(inflate_gzip(&gzip(&payload, 0, &[]), 64).is_err());
        let zlib = miniz_oxide::deflate::compress_to_vec_zlib(&payload, 6);
        assert!(inflate_zlib(&zlib, 64).is_err());
    }

    /// Both framings give what `miniz_oxide`'s own unbounded decoders give, at
    /// the exact length and past it, and the buffer never holds more than the
    /// limit (#981).
    #[test]
    fn inflate_matches_miniz_and_reserves_within_the_limit() {
        let ramp: Vec<u8> = (0..300_001u64).map(|i| (i * i % 251) as u8).collect();
        for payload in [Vec::new(), vec![0; 1 << 20], ramp] {
            for level in [0, 6, 10] {
                let zlib = miniz_oxide::deflate::compress_to_vec_zlib(&payload, level);
                let raw = miniz_oxide::deflate::compress_to_vec(&payload, level);
                for limit in [payload.len(), payload.len() * 3 + 5] {
                    let got = inflate_zlib(&zlib, limit).unwrap();
                    assert_eq!(
                        got,
                        miniz_oxide::inflate::decompress_to_vec_zlib(&zlib).unwrap()
                    );
                    assert!(got.capacity() <= limit, "capacity {}", got.capacity());
                    let got = inflate(&raw, Framing::Raw, first_guess(&raw), limit, "raw").unwrap();
                    assert_eq!(got, miniz_oxide::inflate::decompress_to_vec(&raw).unwrap());
                    assert!(got.capacity() <= limit, "capacity {}", got.capacity());
                }
            }
        }
    }

    /// The densest streams `miniz_oxide` writes stay inside
    /// [`output_limits::inflate_bound`], so a valid stream whose length is stated
    /// always starts at that length (#986).
    #[test]
    fn the_densest_streams_stay_within_the_inflate_bound() {
        let zeros = vec![0u8; 8 << 20];
        for level in [1, 6, 9, 10] {
            let zlib = miniz_oxide::deflate::compress_to_vec_zlib(&zeros, level);
            let raw = miniz_oxide::deflate::compress_to_vec(&zeros, level);
            for stream in [zlib, raw] {
                assert!(
                    zeros.len() <= output_limits::inflate_bound(stream.len()),
                    "level {level}: {} bytes from {}",
                    zeros.len(),
                    stream.len()
                );
            }
        }
    }

    /// A corrupt stream names the decoder's status and nothing more. Before
    /// #981 the message printed every byte inflated before the failure.
    #[test]
    fn a_corrupt_stream_reports_its_status_not_its_output() {
        let mut zlib = miniz_oxide::deflate::compress_to_vec_zlib(&[0u8; 100_000], 6);
        let at = zlib.len() - 2;
        zlib[at] ^= 0xFF; // inside the Adler-32 trailer
        let err = inflate_zlib(&zlib, 100_000).unwrap_err();
        let FieldglassError::Parse(m) = err else {
            panic!("{err:?}")
        };
        assert_eq!(
            m,
            "zlib stream failed to inflate: Adler32 checksum mismatch"
        );
    }
}

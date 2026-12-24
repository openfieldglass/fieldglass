//! Turning one block's stored bytes into its uncompressed bytes.
//!
//! Each decompressor writes at most `limit` bytes, the most the block can hold,
//! and refuses a stream that has more (a decompression bomb). Its buffer
//! starts at what the block needs, cut to what the stream's own length could
//! decode to at most, so a few bytes that claim a large block are not handed
//! a large buffer (the bounds in [`fieldglass_core::output_limits`]). A
//! stream that ends short of the block is refused by the caller, which knows
//! how much it needs.
//!
//! The deflate and zstd wrappers are the Zarr crate's (`fieldglass-zarr`'s
//! `deflate.rs` and `zstd.rs`), copied rather than shared: a format crate
//! depends on no other (ADR-0010 decision 6), and `core` carries no
//! decompressor, since the GRIB-only browser build is measured against it.

use fieldglass_core::FieldglassError;

#[cfg(feature = "codecs")]
mod deflate;
#[cfg(feature = "codecs")]
mod lzw;
#[cfg(feature = "codecs")]
mod packbits;
#[cfg(feature = "codecs")]
mod zstd;

/// A TIFF compression this crate decodes, by its `Compression` (259) code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Codec {
    /// 1: stored as is.
    None,
    /// 5: LZW, as TIFF 6.0 section 13 and libtiff write it.
    Lzw,
    /// 8, and 32946, its older code: a zlib stream (RFC 1950).
    Deflate,
    /// 32773: PackBits run lengths (TIFF 6.0 section 9).
    PackBits,
    /// 50000: one zstd frame (RFC 8878), as libtiff writes it.
    Zstd,
}

impl Codec {
    /// The codec for a compression code, or `None` for one this crate
    /// doesn't decode.
    pub(crate) fn from_code(code: u16) -> Option<Self> {
        Some(match code {
            1 => Self::None,
            5 => Self::Lzw,
            8 | 32946 => Self::Deflate,
            32773 => Self::PackBits,
            50000 => Self::Zstd,
            _ => return None,
        })
    }

    /// Its name, for an error.
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::None => "uncompressed",
            Self::Lzw => "LZW",
            Self::Deflate => "Deflate",
            Self::PackBits => "PackBits",
            Self::Zstd => "ZSTD",
        }
    }
}

/// A name for a compression code this crate doesn't decode, for the error
/// that says so.
pub(crate) fn unsupported_name(code: u16) -> Option<&'static str> {
    Some(match code {
        2 => "CCITT modified Huffman",
        3 => "CCITT Group 3",
        4 => "CCITT Group 4",
        6 => "old-style JPEG",
        7 => "JPEG",
        32809 => "ThunderScan",
        34661 => "JBIG",
        34676 => "SGI LogL",
        34677 => "SGI LogLuv",
        34712 => "JPEG 2000",
        34887 => "LERC",
        34925 => "LZMA",
        50001 => "WebP",
        50002 => "JPEG XL",
        _ => return None,
    })
}

/// The error for a stream that decodes past the `limit` bytes its block holds.
#[cfg(feature = "codecs")]
fn past_limit(codec: &str, limit: usize) -> FieldglassError {
    FieldglassError::Parse(format!(
        "TIFF: a {codec} block decodes past the {counted_a} a block of this image holds",
        counted_a = fieldglass_core::error::counted(limit, "byte")
    ))
}

/// Decompress `stored` to at most `limit` bytes.
///
/// `Codec::None` is never passed here: an uncompressed block is its stored
/// bytes.
///
/// # Errors
///
/// [`FieldglassError::Parse`] for a stream that is corrupt or decodes past
/// `limit`, and [`FieldglassError::UnsupportedSection`] when the crate was
/// built without the `codecs` feature.
pub(crate) fn decompress(
    codec: Codec,
    stored: &[u8],
    limit: usize,
) -> Result<Vec<u8>, FieldglassError> {
    #[cfg(feature = "codecs")]
    {
        match codec {
            Codec::None => Ok(stored[..stored.len().min(limit)].to_vec()),
            Codec::Deflate => deflate::inflate_zlib(stored, limit),
            Codec::Lzw => lzw::decode(stored, limit),
            Codec::PackBits => packbits::decode(stored, limit),
            Codec::Zstd => zstd::decompress(stored, limit),
        }
    }
    #[cfg(not(feature = "codecs"))]
    {
        let _ = (stored, limit);
        Err(needs_codecs(codec))
    }
}

/// The refusal of a compressed block in a build without the `codecs`
/// feature.
#[cfg(not(feature = "codecs"))]
pub(crate) fn needs_codecs(codec: Codec) -> FieldglassError {
    FieldglassError::UnsupportedSection(format!(
        "TIFF: {} blocks are decoded only with fieldglass-geotiff's `codecs` feature, \
         which this build leaves out",
        codec.name()
    ))
}

//! Decoding strips and tiles into samples (#1977).
//!
//! A block goes through four steps, each as libtiff 4.7 (in GDAL 3.12) does
//! it, and each checked against GDAL on the fixture matrix:
//!
//! 1. Decompress, to at most the bytes the block holds ([`crate::codec`]).
//! 2. Undo the predictor, row by row. Horizontal differencing (2, TIFF 6.0
//!    section 14) adds each sample to the one a pixel before it, wrapping at
//!    the sample's width, after the bytes are put in the machine's order.
//!    The floating-point predictor (3, Adobe's TIFF Technical Note 3) adds
//!    each byte of the row to the byte a pixel before it, then gathers each
//!    sample's bytes back from the planes the writer spread them across,
//!    most significant first, whatever the file's byte order. Of the
//!    blocks decoded here, only LZW, Deflate and ZSTD ones have one:
//!    libtiff runs a predictor only inside the codecs that set one up, so
//!    under any other compression the parser reads the tag as 1 and lists
//!    it ([`Ifd::predictor`]).
//! 3. Read the samples in the file's byte order, or most significant byte
//!    first after predictor 3.
//! 4. Lay them out band by band, row by row, and cut away the padding of a
//!    tile that runs past the image's edge.

use fieldglass_core::error::counted;
use std::ops::Range;

use fieldglass_core::array::{ArrayError, ChunkGrid, copy_block, field_element_count};
use fieldglass_core::bits::{f64_to_half, half_to_f32};
use fieldglass_core::byte_shuffle::unshuffle;
use fieldglass_core::bytes::read_exact;
use fieldglass_core::{ByteRange, ByteSource, FieldglassError};

use crate::codec::{self, Codec};
use crate::ifd::{Block, BlockLayout, ByteOrder, Ifd, SampleType};
use crate::parse::ifd_location;

/// The most bytes one strip or tile may decode to: 256 MiB, core's
/// [`MAX_CHUNK_BYTES`](fieldglass_core::array::MAX_CHUNK_BYTES), the limit
/// the NetCDF and Zarr readers hold one chunk to. A block is decoded whole, so a larger
/// one is refused before it is read, and the refusal says the file may be
/// fine or damaged, as the block's size is one the file states (#2508). A
/// block is also held to the most samples one field may hold
/// ([`fieldglass_core::array::MAX_FIELD_POINTS`], 64 Mi), since it is
/// decoded whole to samples, checked first, as
/// [`ArrayError::ChunkFieldTooLarge`], which names the block's count
/// (#2813). At 64 Mi samples of four bytes or fewer
/// that comes before this limit, so only a block of 64-bit samples reaches
/// this one, as [`ArrayError::ChunkTooLarge`]. GDAL's own COGs use tiles of
/// 512 x 512, 2 MiB of `f64`.
pub(crate) const MAX_BLOCK_BYTES: u64 = fieldglass_core::array::MAX_CHUNK_BYTES;

/// The most bytes a compressed block may be stored as: twice
/// [`MAX_BLOCK_BYTES`]. No codec here stores a block at more than about one
/// and a half times its size (LZW's 12-bit codes for single bytes), so a
/// larger one could only decode past the limit. Refused before it is read,
/// as [`ArrayError::StoredChunkTooLarge`].
const MAX_STORED_BYTES: u64 = 2 * MAX_BLOCK_BYTES;

/// Samples of one type, in the order a decode presents them: band by band,
/// row by row, left to right.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum Samples {
    /// Unsigned 8-bit integers.
    U8(Vec<u8>),
    /// Unsigned 16-bit integers.
    U16(Vec<u16>),
    /// Unsigned 32-bit integers.
    U32(Vec<u32>),
    /// Unsigned 64-bit integers.
    U64(Vec<u64>),
    /// Signed 8-bit integers.
    I8(Vec<i8>),
    /// Signed 16-bit integers.
    I16(Vec<i16>),
    /// Signed 32-bit integers.
    I32(Vec<i32>),
    /// Signed 64-bit integers.
    I64(Vec<i64>),
    /// IEEE 754 single precision.
    F32(Vec<f32>),
    /// IEEE 754 double precision.
    F64(Vec<f64>),
    /// IEEE 754 half precision, each widened to the `f32` it equals: every
    /// half is a float, so nothing is rounded, and infinities and NaNs stay
    /// what they are.
    F16(Vec<f32>),
}

impl Samples {
    /// The type of every sample.
    #[must_use]
    pub fn sample_type(&self) -> SampleType {
        match self {
            Self::U8(_) => SampleType::U8,
            Self::U16(_) => SampleType::U16,
            Self::U32(_) => SampleType::U32,
            Self::U64(_) => SampleType::U64,
            Self::I8(_) => SampleType::I8,
            Self::I16(_) => SampleType::I16,
            Self::I32(_) => SampleType::I32,
            Self::I64(_) => SampleType::I64,
            Self::F32(_) => SampleType::F32,
            Self::F64(_) => SampleType::F64,
            Self::F16(_) => SampleType::F16,
        }
    }

    /// How many samples there are.
    #[must_use]
    pub fn len(&self) -> usize {
        match self {
            Self::U8(v) => v.len(),
            Self::U16(v) => v.len(),
            Self::U32(v) => v.len(),
            Self::U64(v) => v.len(),
            Self::I8(v) => v.len(),
            Self::I16(v) => v.len(),
            Self::I32(v) => v.len(),
            Self::I64(v) => v.len(),
            Self::F32(v) | Self::F16(v) => v.len(),
            Self::F64(v) => v.len(),
        }
    }

    /// Whether there are none, as for an empty region.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// One sample, of one of the types [`Samples`] holds: what
/// [`Ifd::nodata`] gives.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub enum SampleValue {
    /// An unsigned 8-bit integer.
    U8(u8),
    /// An unsigned 16-bit integer.
    U16(u16),
    /// An unsigned 32-bit integer.
    U32(u32),
    /// An unsigned 64-bit integer.
    U64(u64),
    /// A signed 8-bit integer.
    I8(i8),
    /// A signed 16-bit integer.
    I16(i16),
    /// A signed 32-bit integer.
    I32(i32),
    /// A signed 64-bit integer.
    I64(i64),
    /// IEEE 754 single precision.
    F32(f32),
    /// IEEE 754 double precision.
    F64(f64),
    /// IEEE 754 half precision, widened to the `f32` it equals.
    F16(f32),
}

impl SampleValue {
    /// Its type.
    #[must_use]
    pub fn sample_type(self) -> SampleType {
        match self {
            Self::U8(_) => SampleType::U8,
            Self::U16(_) => SampleType::U16,
            Self::U32(_) => SampleType::U32,
            Self::U64(_) => SampleType::U64,
            Self::I8(_) => SampleType::I8,
            Self::I16(_) => SampleType::I16,
            Self::I32(_) => SampleType::I32,
            Self::I64(_) => SampleType::I64,
            Self::F32(_) => SampleType::F32,
            Self::F64(_) => SampleType::F64,
            Self::F16(_) => SampleType::F16,
        }
    }

    /// As a double: exact for every type except a 64-bit integer of more
    /// than 53 significant bits, which rounds to the nearest double, as
    /// every sample of such a band does when read as doubles. A NaN stays a
    /// NaN.
    #[must_use]
    pub fn to_f64(self) -> f64 {
        match self {
            Self::U8(v) => f64::from(v),
            Self::U16(v) => f64::from(v),
            Self::U32(v) => f64::from(v),
            #[expect(clippy::cast_precision_loss, reason = "documented: rounds past 2^53")]
            Self::U64(v) => v as f64,
            Self::I8(v) => f64::from(v),
            Self::I16(v) => f64::from(v),
            Self::I32(v) => f64::from(v),
            #[expect(clippy::cast_precision_loss, reason = "documented: rounds past 2^53")]
            Self::I64(v) => v as f64,
            Self::F32(v) | Self::F16(v) => f64::from(v),
            Self::F64(v) => v,
        }
    }
}

/// One strip or tile, decoded: the part of the image it covers and its
/// samples there.
///
/// A tile past the image's right or bottom edge is cut to the image, so
/// `samples` holds exactly `bands × rows × columns` samples, band by band,
/// row by row. A chunky image's block holds every band; a planar one's
/// (planar configuration 2) holds the one band of its plane.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct DecodedBlock {
    bands: Range<u64>,
    rows: Range<u64>,
    columns: Range<u64>,
    samples: Samples,
}

impl DecodedBlock {
    /// The bands it holds, counted from 0.
    #[must_use]
    pub fn bands(&self) -> Range<u64> {
        self.bands.clone()
    }

    /// The image rows it covers.
    #[must_use]
    pub fn rows(&self) -> Range<u64> {
        self.rows.clone()
    }

    /// The image columns it covers.
    #[must_use]
    pub fn columns(&self) -> Range<u64> {
        self.columns.clone()
    }

    /// Its samples.
    #[must_use]
    pub fn samples(&self) -> &Samples {
        &self.samples
    }

    /// Its samples, by value.
    #[must_use]
    pub fn into_samples(self) -> Samples {
        self.samples
    }
}

/// How an IFD's blocks decode, worked out and checked once.
struct Plan {
    sample: SampleType,
    /// Bytes in one sample.
    width: usize,
    /// The file's byte order.
    big_endian: bool,
    predictor: u16,
    codec: Codec,
    /// `FillOrder` 2: each stored byte is bit-reversed before it is
    /// decompressed, as libtiff reverses it for every codec this crate
    /// decodes.
    reverse_bits: bool,
    /// Samples in one pixel of a block: every band for chunky, one for
    /// planar.
    per_pixel: u64,
    /// The image's bands.
    bands: u64,
    image_rows: u64,
    image_columns: u64,
    /// Rows in a block: the tile's, or the strip's.
    block_rows: u64,
    /// Columns in a block: the tile's, or the image's for a strip.
    block_columns: u64,
    tiled: bool,
    /// Bytes in one row of a block.
    row_bytes: usize,
    /// Bytes in a whole block: what a decompressor may write at most.
    full: usize,
}

/// The bytes with the bits of each reversed: what libtiff makes of a block
/// stored with `FillOrder` 2 before it decodes it (`TIFFReverseBits`).
pub(crate) fn reverse_bits(stored: &[u8]) -> Vec<u8> {
    stored.iter().map(|b| b.reverse_bits()).collect()
}

/// Where one block is in the image, and what it must decode to.
struct Placement {
    bands: Range<u64>,
    rows: Range<u64>,
    columns: Range<u64>,
    /// Bytes the block must decode to at least: a whole tile, or a strip's
    /// rows inside the image (the last strip may stop there).
    needed: usize,
}

impl Placement {
    fn shape(&self) -> [u64; 3] {
        [
            self.bands.end - self.bands.start,
            self.rows.end - self.rows.start,
            self.columns.end - self.columns.start,
        ]
    }

    fn origin(&self) -> [u64; 3] {
        [self.bands.start, self.rows.start, self.columns.start]
    }
}

/// The owner's wording for imagery (decision 1 on #1975), with why. It says
/// nothing of the structure or footprint: no host shows them until the
/// inspect view lands (#1980).
fn imagery(why: &str) -> FieldglassError {
    FieldglassError::UnsupportedSection(format!(
        "TIFF: this is an image, not a data field ({why}); its pixels aren't decoded"
    ))
}

/// What kind of image `ifd` is, when it is imagery rather than a data field
/// (#1975): the short name a `LeftOutCause::Imagery` code carries, and the
/// words [`imagery`] gives it. `None` for a data field, and for a
/// transparency mask, which is refused for its one-bit samples instead.
///
/// [`Plan::of`] asks it after the checks for damage, in this order, so an
/// RGB JPEG is an RGB image.
fn imagery_of(ifd: &Ifd) -> Option<(String, String)> {
    let named = |kind: &str, why: &str| Some((kind.to_owned(), why.to_owned()));
    match ifd.photometric() {
        None | Some(0 | 1) => {}
        Some(2) => return named("RGB", "photometric interpretation RGB"),
        Some(3) => return named("palette", "a palette image"),
        Some(4) => return None,
        Some(5) => return named("separated color", "separated color, such as CMYK"),
        Some(6) => return named("YCbCr", "YCbCr color"),
        Some(8..=10) => return named("CIE L*a*b*", "CIE L*a*b* color"),
        Some(p) => {
            let kind = format!("photometric interpretation {p}");
            return Some((kind.clone(), kind));
        }
    }
    if matches!(ifd.compression(), 6 | 7) {
        return named("JPEG", "JPEG-compressed");
    }
    if ifd.has_color_map() {
        return named("color map", "it has a color map");
    }
    None
}

/// The kind of image `refusal` refuses `ifd` as, when it refuses it as
/// imagery: [`imagery_of`]'s short name. `None` for any other refusal. Told by
/// the refusal's words, which [`Plan::of`] builds by the same functions, as
/// [`refused_compression`] tells a compression.
pub(crate) fn refused_as_imagery(ifd: &Ifd, refusal: &FieldglassError) -> Option<String> {
    let (kind, why) = imagery_of(ifd)?;
    (imagery(&why).to_string() == refusal.kind().to_string()).then_some(kind)
}

fn unsupported(message: String) -> FieldglassError {
    FieldglassError::UnsupportedSection(format!("TIFF: {message}"))
}

fn malformed(message: String) -> FieldglassError {
    FieldglassError::Parse(format!("TIFF: {message}"))
}

/// The refusal of compression `code`, which this crate doesn't decode.
pub(crate) fn unsupported_compression(code: u16) -> FieldglassError {
    unsupported(match codec::unsupported_name(code) {
        Some(name) => format!("compression {code} ({name}) is not decoded"),
        None => format!("compression {code} is not one this crate knows"),
    })
}

/// The compression `refusal` refuses `ifd` for, by name, when that is what
/// it refuses (#1136): one this crate doesn't decode, or, in a build without
/// the `codecs` feature, any compression at all. `None` for any other
/// refusal, such as a JPEG image, which is refused as imagery. Told by the
/// refusal's words, which [`Plan::of`] builds by the same functions, so the
/// two can't disagree about which check refused.
pub(crate) fn refused_compression(ifd: &Ifd, refusal: &FieldglassError) -> Option<String> {
    let code = ifd.compression();
    let (name, error) = match Codec::from_code(code) {
        None => (
            codec::unsupported_name(code)
                .map_or_else(|| format!("compression {code}"), str::to_owned),
            unsupported_compression(code),
        ),
        #[cfg(not(feature = "codecs"))]
        Some(codec) if codec != Codec::None => {
            (codec.name().to_owned(), codec::needs_codecs(codec))
        }
        Some(_) => return None,
    };
    (error.to_string() == refusal.kind().to_string()).then_some(name)
}

impl Plan {
    fn of(ifd: &Ifd) -> Result<Self, FieldglassError> {
        // `SampleFormat`: TIFF 6.0 defines 1 to 4, and libtiff adds 5 and 6
        // (complex integer and floating point). Any other value names no
        // format, so the IFD is damaged rather than one this crate leaves
        // alone. Damage is checked before any refusal of valid content, so a
        // palette image with a bad sample format reads as damaged (#1061).
        //
        // Each sample's value is read with the crate's repair
        // ([`Ifd::sample_type`]), so a value past the last sample is ignored.
        // A tag with no values at all, or with fewer values than samples
        // that differ, or a sample of no bits, says nothing about the pixels
        // either.
        let samples = usize::from(ifd.samples_per_pixel());
        for (name, values) in [
            ("BitsPerSample", ifd.bits_per_sample()),
            ("SampleFormat", ifd.sample_format()),
        ] {
            if let Some(why) = crate::ifd::per_sample_fault(name, values, samples) {
                return Err(malformed(why));
            }
        }
        let bits = crate::ifd::per_sample(ifd.bits_per_sample(), samples).unwrap_or_default();
        let formats = crate::ifd::per_sample(ifd.sample_format(), samples).unwrap_or_default();
        if let Some(format) = formats.iter().find(|f| !(1..=6).contains(*f)) {
            return Err(malformed(format!(
                "sample format {format} is none TIFF defines (1 to 4, and libtiff's 5 and 6)"
            )));
        }
        if bits.contains(&0) {
            return Err(malformed("a sample has 0 bits".to_owned()));
        }
        // `PhotometricInterpretation`, the same way: a value no TIFF
        // specification or registered extension defines says nothing about
        // the pixels, so the IFD is damaged (#1061), not imagery.
        if let Some(p) = ifd.photometric().filter(|p| !defined_photometric(*p)) {
            return Err(malformed(format!(
                "photometric interpretation {p} is none TIFF or a registered extension defines"
            )));
        }
        // Imagery next: an RGB JPEG is refused as imagery, not as an
        // unsupported compression.
        if ifd.photometric() == Some(4) {
            return Err(unsupported(
                "this IFD is a transparency mask, whose one-bit samples are not decoded".to_owned(),
            ));
        }
        if let Some((_, why)) = imagery_of(ifd) {
            return Err(imagery(&why));
        }
        let sample = ifd.sample_type().ok_or_else(|| {
            unsupported(format!(
                "{} are not decoded; this crate decodes 8-, 16-, 32- and 64-bit integers and \
                 16-, 32- and 64-bit floating point, the same for every sample",
                ifd.samples_named()
            ))
        })?;
        let codec = Codec::from_code(ifd.compression())
            .ok_or_else(|| unsupported_compression(ifd.compression()))?;
        let predictor = ifd.predictor();
        match predictor {
            1 | 2 => {}
            3 if matches!(sample, SampleType::F16 | SampleType::F32 | SampleType::F64) => {}
            3 => {
                return Err(malformed(format!(
                    "the floating-point predictor (3) is for floating-point samples, not \
                     {} ones",
                    sample.words()
                )));
            }
            p => {
                return Err(malformed(format!(
                    "predictor {p} is none TIFF defines (1, 2 or 3)"
                )));
            }
        }
        let width = sample_bytes(sample);
        let bands = u64::from(ifd.samples_per_pixel());
        let planar = ifd.planar_configuration() == 2;
        let per_pixel = if planar { 1 } else { bands };
        let blocks = ifd.blocks();
        let (block_rows, block_columns, tiled) = match blocks.layout() {
            BlockLayout::Strips { rows_per_strip } => (rows_per_strip, ifd.width(), false),
            BlockLayout::Tiles { width, length } => (length, width, true),
        };
        // The block is decoded whole, so its size is checked before
        // anything is read: its samples against the most one field holds,
        // its bytes against `MAX_BLOCK_BYTES`.
        fieldglass_core::array::check_chunk_points(&[block_rows, block_columns, per_pixel])?;
        let row = block_columns
            .checked_mul(per_pixel)
            .and_then(|n| n.checked_mul(width as u64));
        let full = row.and_then(|r| r.checked_mul(block_rows));
        let (row_bytes, full) = match (row, full) {
            (Some(row), Some(full)) if full <= MAX_BLOCK_BYTES => (row as usize, full as usize),
            _ => {
                return Err(ArrayError::ChunkTooLarge {
                    bytes: full.unwrap_or(u64::MAX),
                    limit: MAX_BLOCK_BYTES,
                }
                .into());
            }
        };
        // Without `codecs` only uncompressed blocks decode, so a compressed
        // IFD is refused here, before anything is read, as
        // `decode_refusal` promises, and not first at a block. Last, so
        // damage and the size limits are reported as with the feature.
        #[cfg(not(feature = "codecs"))]
        if codec != Codec::None {
            return Err(codec::needs_codecs(codec));
        }
        Ok(Self {
            sample,
            width,
            big_endian: ifd.byte_order == ByteOrder::BigEndian,
            predictor,
            codec,
            reverse_bits: ifd.fill_order == 2,
            per_pixel,
            bands,
            image_rows: ifd.height(),
            image_columns: ifd.width(),
            block_rows,
            block_columns,
            tiled,
            row_bytes,
            full,
        })
    }

    /// Where block `index` is, in TIFF order (see [`Blocks`](crate::Blocks)).
    fn place(&self, ifd: &Ifd, index: usize) -> Result<Placement, FieldglassError> {
        let blocks = ifd.blocks();
        let len = blocks.len();
        if index >= len {
            return Err(ArrayError::ChunkIndexOutOfRange {
                axis: 0,
                index: index as u64,
                extent: len as u64,
            }
            .into());
        }
        let index = index as u64;
        let per_plane = blocks.across() * blocks.down();
        let plane = index / per_plane;
        let row = index % per_plane / blocks.across();
        let column = index % blocks.across();
        let bands = if self.per_pixel == 1 && self.bands > 1 {
            plane..plane + 1
        } else {
            0..self.bands
        };
        // Inside the image by construction: the grid was built from it.
        let top = row * self.block_rows;
        let left = column * self.block_columns;
        let rows = top..(top + self.block_rows).min(self.image_rows);
        let columns = left..(left + self.block_columns).min(self.image_columns);
        let needed = if self.tiled {
            self.full
        } else {
            // At most `full`, which fits.
            (rows.end - rows.start) as usize * self.row_bytes
        };
        Ok(Placement {
            bands,
            rows,
            columns,
            needed,
        })
    }

    /// The bytes of a stored block to read: an uncompressed block's first
    /// `needed`, a compressed block's all.
    fn stored_range(
        &self,
        range: ByteRange,
        at: &Placement,
        index: usize,
    ) -> Result<ByteRange, FieldglassError> {
        if self.codec == Codec::None {
            if range.len < at.needed as u64 {
                return Err(malformed(format!(
                    "uncompressed block {index} is {counted_a}, short of the {} its rows take",
                    at.needed,
                    counted_a = counted(range.len, "byte")
                )));
            }
            return Ok(ByteRange::new(range.start, at.needed as u64));
        }
        if range.len > MAX_STORED_BYTES {
            return Err(ArrayError::StoredChunkTooLarge {
                bytes: range.len,
                limit: MAX_BLOCK_BYTES,
            }
            .into());
        }
        Ok(range)
    }

    /// Decode a block's stored bytes into samples of type `T`, laid out
    /// band by band and cut to the image.
    fn decode<T: Sample>(
        &self,
        stored: &[u8],
        at: &Placement,
        index: usize,
    ) -> Result<Vec<T>, FieldglassError> {
        let reversed;
        let stored = if self.reverse_bits {
            reversed = reverse_bits(stored);
            &reversed[..]
        } else {
            stored
        };
        let mut raw = if self.codec == Codec::None {
            // `stored_range` read exactly `needed`; a caller of
            // `decode_block` may hand more.
            stored
                .get(..at.needed)
                .ok_or_else(|| {
                    malformed(format!(
                        "uncompressed block {index} is {counted_a}, short of the {} its rows take",
                        at.needed,
                        counted_a = counted(stored.len(), "byte")
                    ))
                })?
                .to_vec()
        } else {
            let mut out =
                codec::decompress(self.codec, stored, self.full).map_err(|e| in_block(e, index))?;
            if out.len() < at.needed {
                return Err(malformed(format!(
                    "{} block {index} decodes to {counted_a}, short of the {} it holds",
                    self.codec.name(),
                    at.needed,
                    counted_a = counted(out.len(), "byte")
                )));
            }
            out.truncate(at.needed);
            out
        };
        let stride = self.per_pixel as usize;
        let mut big_endian = self.big_endian;
        if self.predictor == 3 {
            for row in raw.chunks_exact_mut(self.row_bytes) {
                for i in stride..row.len() {
                    row[i] = row[i].wrapping_add(row[i - stride]);
                }
                let gathered = unshuffle(row, self.width);
                row.copy_from_slice(&gathered);
            }
            big_endian = true;
        }
        let mut values: Vec<T> = raw
            .chunks_exact(self.width)
            .map(|b| T::read(b, big_endian))
            .collect();
        if self.predictor == 2 {
            let row_samples = self.row_bytes / self.width;
            for row in values.chunks_exact_mut(row_samples) {
                for i in stride..row.len() {
                    row[i] = row[i].add_bits(row[i - stride]);
                }
            }
        }
        let [bands, rows, columns] = at.shape();
        if stride == 1 && columns == self.block_columns {
            values.truncate((rows * columns) as usize);
            return Ok(values);
        }
        let row_samples = self.block_columns as usize * stride;
        let mut out = Vec::with_capacity((bands * rows * columns) as usize);
        for band in 0..bands as usize {
            for row in 0..rows as usize {
                let start = row * row_samples + band;
                out.extend(
                    values[start..]
                        .iter()
                        .step_by(stride)
                        .take(columns as usize)
                        .copied(),
                );
            }
        }
        Ok(out)
    }
}

/// Whether a `PhotometricInterpretation` is one a specification defines:
/// TIFF 6.0's 0 to 6 and its CIE L*a*b* (8), Adobe's ICC and ITU L*a*b* (9,
/// 10, TIFF Technical Note 4 and RFC 2301), SGI's LogL and LogLuv (32844,
/// 32845, as libtiff names them), and DNG's color filter array, linear raw,
/// depth and semantic mask (32803, 34892, 51177, 52527). 7 is none of them.
fn defined_photometric(p: u16) -> bool {
    matches!(
        p,
        0..=6 | 8..=10 | 32803 | 32844 | 32845 | 34892 | 51177 | 52527
    )
}

/// Name the block in a decompressor's error, whose text names only the codec.
fn in_block(err: FieldglassError, index: usize) -> FieldglassError {
    match err {
        FieldglassError::Parse(m) => FieldglassError::Parse(match m.strip_prefix("TIFF: ") {
            Some(rest) => format!("TIFF: block {index}: {rest}"),
            None => m,
        }),
        other => other,
    }
}

/// Bytes in one sample of a type.
fn sample_bytes(sample: SampleType) -> usize {
    match sample {
        SampleType::U8 | SampleType::I8 => 1,
        SampleType::U16 | SampleType::I16 | SampleType::F16 => 2,
        SampleType::U32 | SampleType::I32 | SampleType::F32 => 4,
        SampleType::U64 | SampleType::I64 | SampleType::F64 => 8,
    }
}

/// One sample type, as the decode reads it.
trait Sample: Copy + Default {
    /// Read one sample from its bytes, in the order given.
    fn read(bytes: &[u8], big_endian: bool) -> Self;
    /// Add `other`'s bits to these, wrapping at the sample's width: the sum
    /// horizontal differencing undoes, for every type, as libtiff does it.
    fn add_bits(self, other: Self) -> Self;
    /// GDAL's no-data value for an unwritten block, from `GDAL_NODATA`'s text.
    fn from_nodata(text: &str) -> Self;
    /// Wrap decoded samples.
    fn wrap(values: Vec<Self>) -> Samples;
}

macro_rules! integer_sample {
    ($t:ty, $variant:ident, $nodata:ident) => {
        impl Sample for $t {
            fn read(bytes: &[u8], big_endian: bool) -> Self {
                let array = bytes.try_into().unwrap_or_default();
                if big_endian {
                    <$t>::from_be_bytes(array)
                } else {
                    <$t>::from_le_bytes(array)
                }
            }
            fn add_bits(self, other: Self) -> Self {
                self.wrapping_add(other)
            }
            fn from_nodata(text: &str) -> Self {
                $nodata(text)
            }
            fn wrap(values: Vec<Self>) -> Samples {
                Samples::$variant(values)
            }
        }
    };
}

macro_rules! float_sample {
    ($t:ty, $bits:ty, $variant:ident) => {
        impl Sample for $t {
            fn read(bytes: &[u8], big_endian: bool) -> Self {
                <$t>::from_bits(<$bits as Sample>::read(bytes, big_endian))
            }
            fn add_bits(self, other: Self) -> Self {
                <$t>::from_bits(self.to_bits().wrapping_add(other.to_bits()))
            }
            fn from_nodata(text: &str) -> Self {
                // GDAL's double cast to the band's type.
                cpl_atof_m(text) as $t
            }
            fn wrap(values: Vec<Self>) -> Samples {
                Samples::$variant(values)
            }
        }
    };
}

/// GDAL's double no-data, cast to a narrower integer as `GDALCopyWords`
/// casts it: rounded half away from zero, clamped to the type, NaN to 0.
/// Rust's float-to-integer `as` clamps and sends NaN to 0 the same way.
macro_rules! nodata_through_f64 {
    ($name:ident, $t:ty) => {
        fn $name(text: &str) -> $t {
            cpl_atof_m(text).round() as $t
        }
    };
}

nodata_through_f64!(nodata_u8, u8);
nodata_through_f64!(nodata_u16, u16);
nodata_through_f64!(nodata_u32, u32);
nodata_through_f64!(nodata_i8, i8);
nodata_through_f64!(nodata_i16, i16);
nodata_through_f64!(nodata_i32, i32);

integer_sample!(u8, U8, nodata_u8);
integer_sample!(u16, U16, nodata_u16);
integer_sample!(u32, U32, nodata_u32);
integer_sample!(u64, U64, nodata_u64);
integer_sample!(i8, I8, nodata_i8);
integer_sample!(i16, I16, nodata_i16);
integer_sample!(i32, I32, nodata_i32);
integer_sample!(i64, I64, nodata_i64);
float_sample!(f32, u32, F32);
float_sample!(f64, u64, F64);

/// A half-precision sample, as its bits until the block is decoded: the
/// predictors work on the bits, and [`Sample::wrap`] widens each to `f32`.
#[derive(Clone, Copy, Default)]
struct Half(u16);

impl Sample for Half {
    fn read(bytes: &[u8], big_endian: bool) -> Self {
        Self(<u16 as Sample>::read(bytes, big_endian))
    }
    fn add_bits(self, other: Self) -> Self {
        Self(self.0.wrapping_add(other.0))
    }
    fn from_nodata(text: &str) -> Self {
        Self(f64_to_half(cpl_atof_m(text)))
    }
    fn wrap(values: Vec<Self>) -> Samples {
        Samples::F16(values.into_iter().map(|h| half_to_f32(h.0)).collect())
    }
}

/// A number in text as GDAL 3.12's `CPLAtofM` reads it (`cpl_strtod.cpp`),
/// the parser behind `GDAL_NODATA` on a band that is not a 64-bit integer
/// and behind a band's scale and offset in `GDAL_METADATA`:
///
/// - the decimal mark is a comma when one comes before any `.` in the first
///   50 bytes (`"0,01"` is 0.01), and a point otherwise;
/// - spaces, tabs, carriage returns and line feeds in front are skipped;
/// - `1.#QNAN`, `1.#SNAN`, `-1.#QNAN` and `-1.#IND` are NaN, and `1.#INF`
///   and `-1.#INF` (any case) infinite, as Windows' C library prints them;
/// - otherwise one `+` is skipped and the longest number at the front of
///   the digits, signs, exponent marks and decimal marks there is read (as
///   `fast_float` reads it), past the range of a double to an infinity;
/// - with no number there, `inf`, `infinity` or `nan` (any case, `-inf`
///   and `-infinity` too) is read, and anything else is 0.
pub(crate) fn cpl_atof_m(text: &str) -> f64 {
    cpl_strtod(text).value
}

/// What C's `isspace` takes for white space in the "C" locale, which is
/// what `strtoll` and `strtoull` skip.
const C_SPACE: [char; 6] = [' ', '\t', '\n', '\x0b', '\x0c', '\r'];

/// The white space `CPLAtofM` skips at the front of a number.
const ATOF_SPACE: [char; 4] = [' ', '\t', '\r', '\n'];

/// A number [`cpl_strtod`] read, and how much of the text it is.
struct Number {
    value: f64,
    /// The text holds a number and nothing else but white space around it.
    whole: bool,
    /// The number was written in digits, and one before its exponent is not
    /// 0, so it is neither zero nor infinite, whatever a double made of it.
    nonzero: bool,
    /// The number was written in digits.
    digits: bool,
}

impl Number {
    /// `value`, spelled as a name that ends where `rest` starts.
    fn named(value: f64, rest: &str) -> Self {
        Self {
            value,
            whole: rest.trim_matches(C_SPACE).is_empty(),
            nonzero: false,
            digits: false,
        }
    }
}

/// [`cpl_atof_m`], saying how it read the text.
fn cpl_strtod(text: &str) -> Number {
    let comma = text
        .bytes()
        .take(50)
        .find(|&b| matches!(b, b',' | b'.' | 0))
        .is_some_and(|b| b == b',');
    let text = text.trim_start_matches(ATOF_SPACE);
    let starts = |prefix: &str| text.starts_with(prefix);
    let starts_ci = |prefix: &str| {
        text.get(..prefix.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
    };
    // Windows pads these with zeros to the precision asked for.
    let windows = |value: f64, prefix: &str| {
        let rest = text.get(prefix.len()..).unwrap_or_default();
        Number::named(value, rest.trim_start_matches('0'))
    };
    for prefix in ["-1.#QNAN", "-1.#IND", "1.#QNAN", "1.#SNAN"] {
        if starts(prefix) {
            return windows(f64::NAN, prefix);
        }
    }
    if starts_ci("-1.#INF") {
        return windows(f64::NEG_INFINITY, "-1.#INF");
    }
    if starts_ci("1.#INF") {
        return windows(f64::INFINITY, "1.#INF");
    }
    // `+-5` reads as -5, which is not what it says.
    let two_signs = text.starts_with("+-") || text.starts_with("++");
    let body = text.strip_prefix('+').unwrap_or(text);
    let point = if comma { b',' } else { b'.' };
    // The longest number at the front, found in one pass in the grammar
    // `fast_float` and Rust's parser share over these bytes: an optional
    // `-`, digits with at most one decimal mark and at least one digit, and
    // an exponent only when it has a digit. A `+` here, after the one
    // skipped, is no number, as `fast_float` reads it.
    let end = number_end(body.as_bytes(), point);
    let number = if end == 0 {
        None
    } else {
        let span: String = body[..end]
            .chars()
            .map(|c| if comma && c == ',' { '.' } else { c })
            .collect();
        span.parse::<f64>().ok()
    };
    if let Some(value) = number {
        let mantissa = body[..end].split(['e', 'E']).next().unwrap_or_default();
        return Number {
            value,
            whole: !two_signs && body[end..].trim_matches(C_SPACE).is_empty(),
            nonzero: mantissa.bytes().any(|b| matches!(b, b'1'..=b'9')),
            digits: true,
        };
    }
    let named = |name: &str| {
        body.get(..name.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(name))
    };
    for (name, value) in [
        ("-infinity", f64::NEG_INFINITY),
        ("-inf", f64::NEG_INFINITY),
        ("infinity", f64::INFINITY),
        ("inf", f64::INFINITY),
        ("nan", f64::NAN),
    ] {
        if named(name) {
            return Number::named(value, &body[name.len()..]);
        }
    }
    Number {
        value: 0.0,
        whole: false,
        nonzero: false,
        digits: false,
    }
}

/// The space GDAL skips before a `GDAL_NODATA` on a band of `sample`: C's
/// on a 64-bit integer band (`strtoll`), `CPLAtofM`'s on any other.
pub(crate) fn nodata_space(sample: SampleType) -> &'static [char] {
    match sample {
        SampleType::U64 | SampleType::I64 => &C_SPACE,
        _ => &ATOF_SPACE,
    }
}

/// Whether a `GDAL_NODATA` text looks to group thousands with a comma, as
/// `1,000` does: a whole part that is not zero, one comma and three digits.
/// GDAL never reads it so.
pub(crate) fn groups_thousands(text: &str, sample: SampleType) -> bool {
    thousands(
        text.trim_start_matches(nodata_space(sample))
            .trim_end_matches(C_SPACE),
    )
}

fn thousands(number: &str) -> bool {
    let number = number.strip_prefix(['-', '+']).unwrap_or(number);
    let digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    number.split_once(',').is_some_and(|(whole, group)| {
        digits(whole) && whole.bytes().any(|b| b != b'0') && group.len() == 3 && digits(group)
    })
}

/// A `GDAL_METADATA` scale or offset as `CPLAtofM` reads it, and how that
/// differs from what the text states, in words that follow the text.
pub(crate) fn number_read(text: &str) -> (f64, Option<&'static str>) {
    let number = cpl_strtod(text);
    let why = if thousands(
        text.trim_start_matches(ATOF_SPACE)
            .trim_end_matches(C_SPACE),
    ) {
        Some("whose comma GDAL reads as a decimal mark, not between thousands")
    } else if !number.whole {
        Some("which GDAL does not read whole as a number")
    } else if number.digits
        && (number.value.is_infinite() || (number.nonzero && number.value == 0.0))
    {
        Some("which a double does not hold")
    } else {
        None
    };
    (number.value, why)
}

/// How `GDAL_NODATA`'s text is read as other than it states, when `masked`
/// is the value GDAL reads from it for a band of `sample`, in words that
/// follow the text. `None` when the two agree.
///
/// A float band's rounding to its own precision is no difference: it is the
/// only way the band can hold the value. Nor is rounding a double makes of
/// more digits than it holds, on a band that is read through one.
pub(crate) fn nodata_misread(
    text: &str,
    sample: SampleType,
    masked: SampleValue,
) -> Option<String> {
    let other = || {
        Some(format!(
            "which the band's type, {}, does not read as written",
            sample.words()
        ))
    };
    let wide = match masked {
        SampleValue::U64(v) => Some(i128::from(v)),
        SampleValue::I64(v) => Some(i128::from(v)),
        _ => None,
    };
    if groups_thousands(text, sample) {
        let why = match sample {
            SampleType::U64 | SampleType::I64 => {
                "which GDAL reads only up to its comma, not across thousands"
            }
            _ => "whose comma GDAL reads as a decimal mark, not between thousands",
        };
        return Some(why.to_owned());
    }
    // A 64-bit integer is checked against the text itself, all 64 bits of
    // it: a double does not tell one from the next past 2^53.
    if let Some(wide) = wide
        && states_integer(text, wide, &['.', ','])
    {
        return None;
    }
    let number = cpl_strtod(text);
    if !number.whole {
        return Some("which GDAL does not read whole as a number".to_owned());
    }
    if wide.is_some() {
        return other();
    }
    let read = masked.to_f64();
    // Past the range of a double or of the band, or too near zero for it.
    let lost = number.digits && (read.is_infinite() || (number.nonzero && read == 0.0));
    let float = matches!(sample, SampleType::F16 | SampleType::F32 | SampleType::F64);
    if lost || (!float && read != number.value) {
        other()
    } else {
        None
    }
}

/// Whether `text` states `read`, the integer C's `atoi`, `strtoll` or
/// `strtoull` takes from its front. It does when it is that whole number,
/// followed by nothing but a zero fraction and a zero exponent, or when it is
/// a zero written any way.
///
/// `marks` are the characters that may start the fraction. A 64-bit band's
/// `GDAL_NODATA` takes a point or a comma, as `CPLAtofM` does for the
/// no-data of every other band. A `GDAL_METADATA` `sample` takes a point
/// only, as in the C locale, so `1,000` is not a spelling of 1 there: it may
/// as well mean 1000.
pub(crate) fn states_integer(text: &str, read: i128, marks: &[char]) -> bool {
    let text = text.trim_matches(C_SPACE);
    let (mantissa, exponent) = text.split_once(['e', 'E']).unwrap_or((text, "0"));
    let (whole, fraction) = mantissa.split_once(marks).unwrap_or((mantissa, ""));
    let digits = whole.strip_prefix(['+', '-']).unwrap_or(whole);
    let exponent = exponent.strip_prefix(['+', '-']).unwrap_or(exponent);
    let all_digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    let zeros = |s: &str| s.bytes().all(|b| b == b'0');
    if !zeros(fraction)
        || exponent.is_empty()
        || !all_digits(exponent)
        || (digits.is_empty() && fraction.is_empty())
    {
        return false;
    }
    if zeros(digits) {
        read == 0
    } else {
        zeros(exponent) && whole.parse() == Ok(read)
    }
}

/// Where the longest decimal number at the front of `bytes` ends, 0 when
/// there is none: `-`? digits [`point` digits] with a digit on one side of
/// the point, then [`e`|`E` [`+`|`-`] digits] only when the exponent has
/// a digit. One pass, so a long no-data costs its length and no more.
fn number_end(bytes: &[u8], point: u8) -> usize {
    let digits = |from: usize| {
        bytes
            .get(from..)
            .unwrap_or_default()
            .iter()
            .take_while(|b| b.is_ascii_digit())
            .count()
    };
    let mut at = usize::from(bytes.first() == Some(&b'-'));
    let whole = digits(at);
    at += whole;
    let mut fraction = 0;
    if bytes.get(at) == Some(&point) {
        fraction = digits(at + 1);
        if whole + fraction > 0 {
            at += 1 + fraction;
        }
    }
    if whole + fraction == 0 {
        return 0;
    }
    if matches!(bytes.get(at), Some(b'e' | b'E')) {
        let sign = usize::from(matches!(bytes.get(at + 1), Some(b'+' | b'-')));
        let exponent = digits(at + 1 + sign);
        if exponent > 0 {
            at += 1 + sign + exponent;
        }
    }
    at
}

/// The sign and the leading digits of the no-data text, as C's `strtoll`
/// and `strtoull` read them; `None` for digits past `u64::MAX`.
fn nodata_digits(text: &str) -> (bool, Option<u64>) {
    let text = text.trim_start_matches(C_SPACE);
    let (negative, digits) = match text.as_bytes().first() {
        Some(b'-') => (true, &text[1..]),
        Some(b'+') => (false, &text[1..]),
        _ => (false, text),
    };
    let magnitude = digits
        .bytes()
        .take_while(u8::is_ascii_digit)
        .try_fold(0u64, |n, d| {
            n.checked_mul(10)?.checked_add(u64::from(d - b'0'))
        });
    (negative, magnitude)
}

/// A 64-bit integer band's no-data: GDAL reads it as an integer, not through
/// a double, so all 64 bits survive (`strtoll`, saturating).
fn nodata_i64(text: &str) -> i64 {
    match nodata_digits(text) {
        (false, m) => m.and_then(|m| i64::try_from(m).ok()).unwrap_or(i64::MAX),
        (true, m) => m
            .and_then(|m| 0i64.checked_sub_unsigned(m))
            .unwrap_or(i64::MIN),
    }
}

/// An unsigned 64-bit band's no-data (`strtoull`): digits past `u64::MAX`
/// give `u64::MAX` whatever the sign, and a minus sign negates any other
/// value modulo 2^64.
fn nodata_u64(text: &str) -> u64 {
    match nodata_digits(text) {
        (_, None) => u64::MAX,
        (false, Some(m)) => m,
        (true, Some(m)) => m.wrapping_neg(),
    }
}

/// Every sample of an unwritten block: the no-data value, or 0 without one,
/// as GDAL fills it (`GTiffRasterBand::NullBlock`).
fn fill<T: Sample>(ifd: &Ifd, count: usize) -> Vec<T> {
    let value = ifd.gdal_nodata().map_or_else(T::default, T::from_nodata);
    vec![value; count]
}

/// Call `$f::<T>` for the sample type of `$plan`, wrapping what it returns.
macro_rules! by_type {
    ($plan:expr, $f:ident ( $($arg:expr),* )) => {
        match $plan.sample {
            SampleType::U8 => $f($($arg),*).map(<u8 as Sample>::wrap),
            SampleType::U16 => $f($($arg),*).map(<u16 as Sample>::wrap),
            SampleType::U32 => $f($($arg),*).map(<u32 as Sample>::wrap),
            SampleType::U64 => $f($($arg),*).map(<u64 as Sample>::wrap),
            SampleType::I8 => $f($($arg),*).map(<i8 as Sample>::wrap),
            SampleType::I16 => $f($($arg),*).map(<i16 as Sample>::wrap),
            SampleType::I32 => $f($($arg),*).map(<i32 as Sample>::wrap),
            SampleType::I64 => $f($($arg),*).map(<i64 as Sample>::wrap),
            SampleType::F32 => $f($($arg),*).map(<f32 as Sample>::wrap),
            SampleType::F64 => $f($($arg),*).map(<f64 as Sample>::wrap),
            SampleType::F16 => $f($($arg),*).map(<Half as Sample>::wrap),
        }
    };
}

fn decode_typed<T: Sample>(
    plan: &Plan,
    stored: &[u8],
    at: &Placement,
    index: usize,
) -> Result<Vec<T>, FieldglassError> {
    plan.decode::<T>(stored, at, index)
}

fn read_block_typed<T: Sample, S: ByteSource + ?Sized>(
    ifd: &Ifd,
    plan: &Plan,
    source: &S,
    at: &Placement,
    index: usize,
) -> Result<Vec<T>, FieldglassError> {
    match ifd.blocks().get(index) {
        Some(Block::At(range)) => {
            let range = plan.stored_range(range, at, index)?;
            source.prefetch(&[range])?;
            let stored = read_exact(source, range)?;
            plan.decode::<T>(&stored, at, index)
        }
        // `place` checked the index, so this is an unwritten block.
        _ => {
            let [bands, rows, columns] = at.shape();
            Ok(fill(ifd, (bands * rows * columns) as usize))
        }
    }
}

fn read_region_typed<T: Sample, S: ByteSource + ?Sized>(
    ifd: &Ifd,
    plan: &Plan,
    source: &S,
    region: &[Range<u64>],
) -> Result<Vec<T>, FieldglassError> {
    let grid = ChunkGrid::new(
        vec![plan.bands, plan.image_rows, plan.image_columns],
        vec![plan.per_pixel, plan.block_rows, plan.block_columns],
    )?;
    let covering = grid.chunks_covering(region)?;
    let lens: Vec<u64> = region
        .iter()
        .map(|r| r.end.saturating_sub(r.start))
        .collect();
    let count = field_element_count(&lens)?;
    let blocks = ifd.blocks();
    let mut wanted = Vec::new();
    let mut jobs = Vec::with_capacity(covering.len());
    for position in covering {
        let (plane, row, column) = (position[0], position[1], position[2]);
        // Inside the grid, which `Blocks` was built for.
        let index = ((plane * blocks.down() + row) * blocks.across() + column) as usize;
        let at = plan.place(ifd, index)?;
        let range = match blocks.get(index) {
            Some(Block::At(range)) => {
                let range = plan.stored_range(range, &at, index)?;
                wanted.push(range);
                Some(range)
            }
            _ => None,
        };
        jobs.push((index, at, range));
    }
    // One batch for every block the region needs (ADR-0005).
    if !wanted.is_empty() {
        source.prefetch(&wanted)?;
    }
    let mut out = vec![T::default(); count];
    for (index, at, range) in jobs {
        // Once a tile or strip (#1527).
        fieldglass_core::cancel::check()?;
        let decoded = match range {
            Some(range) => plan.decode::<T>(&read_exact(source, range)?, &at, index)?,
            None => {
                let [bands, rows, columns] = at.shape();
                fill(ifd, (bands * rows * columns) as usize)
            }
        };
        copy_block(&decoded, &at.shape(), &at.origin(), region, &mut out);
    }
    Ok(out)
}

impl Ifd {
    /// Why this IFD's pixels can't be decoded, or `None` when they can: what
    /// [`read_region`](Self::read_region) and the other decode methods
    /// return before reading anything.
    ///
    /// Imagery is refused by decision (#1975): photometric interpretation
    /// other than black- or white-is-zero, JPEG compression, or a color map.
    /// So are samples that are not 8-, 16-, 32- or 64-bit integers or 16-,
    /// 32- or 64-bit floating point (a one-bit mask among them), a compression
    /// this crate does not decode, and, in a build without the `codecs`
    /// feature, any compression at all. Each is
    /// [`FieldglassError::UnsupportedSection`]. A sample format, a
    /// photometric interpretation or a predictor TIFF does not define, or
    /// the floating-point predictor on integers, is
    /// [`FieldglassError::Parse`], checked before the rest. A block of more
    /// samples than one field may hold is [`ArrayError::ChunkFieldTooLarge`], and
    /// one larger than this release's limit (256 MiB)
    /// [`ArrayError::ChunkTooLarge`], checked in that order (see the
    /// [crate docs](crate#decoding-samples)); both are
    /// [`FieldglassError::Array`].
    #[must_use]
    pub fn decode_refusal(&self) -> Option<FieldglassError> {
        self.plan().err()
    }

    /// The no-data value, `GDAL_NODATA` cast to the sample type as GDAL
    /// casts it: an integer rounded half away from zero, NaN to 0; a 64-bit
    /// integer read as an integer, all 64 bits; a double narrowed to `f32`
    /// as a cast narrows it, past its range to an infinity; a double rounded
    /// to half precision for a `Float16` band, to the nearest half, ties to
    /// even, from 65520 up to an infinity, as IEEE 754 rounds. A
    /// float32 band whose tag says
    /// `-9999.9` gives `-9999.900390625`, a `Float16` band whose tag says
    /// `-9999` gives -10000, and an `Int16` band whose tag says `-9999.5`
    /// gives -10000. The text is read as GDAL reads it (`CPLAtofM`): a comma
    /// before any point is the decimal mark, and `1.#QNAN` is NaN. A text
    /// read as other than it states, by more than the band's own rounding,
    /// is listed in [`Tiff::problems`](crate::Tiff::problems) with the value
    /// given here.
    ///
    /// It is the value a writer that fills with this no-data value stores,
    /// so it is what to compare samples against. For a `Float16` band that
    /// holds for a writer that rounds as IEEE 754 does. GDAL 3.12 does, except
    /// for a double strictly between 65504 and 65520 of either sign, which it
    /// writes as an infinity, in data and in an unwritten block alike; IEEE
    /// rounds it to ±65504. On such a band with no-data 65519 this masks
    /// 65504, and GDAL's cells hold an infinity, which is not masked (the
    /// crate's `tests/fixtures/NOTICE.md`, "Known divergences"). On an integer band whose
    /// text has a fraction, GDAL's mask band compares against the text
    /// truncated instead (-9999 for `-9999.5`), and [`GeoTiffArrays`]
    /// masks that value as well, as `missing_value`. On a `Float16` band,
    /// GDAL 3.12's mask band compares in single precision against the text
    /// as a float, which no half equals when the text is not a half (-9999),
    /// so it hides nothing there, not even an unwritten block GDAL itself
    /// fills with -10000; GDAL's statistics leave those cells out, as this
    /// does.
    ///
    /// [`GeoTiffArrays`]: crate::GeoTiffArrays
    ///
    /// `None` when the IFD has no `GDAL_NODATA` or an empty one, when its
    /// samples are not of one [`SampleType`], and, for an 8-, 16- or 32-bit
    /// integer band, when the text names a value outside the type's range
    /// (`-9999` or `300` on a `Byte` band, `-1` on a `UInt16` one) or NaN.
    /// GDAL then masks nothing (`GDALNoDataMaskBand::IsNoDataInRange`), so
    /// no stored value is no-data, though an unwritten block
    /// ([`Block::Sparse`]) still reads as the text cast to the type, rounded
    /// and clamped, NaN as 0. Such a text is listed in
    /// [`Tiff::problems`](crate::Tiff::problems) under the rule
    /// `gdal.tiff.nodata`.
    #[must_use]
    pub fn nodata(&self) -> Option<SampleValue> {
        self.nodata_both().map(|(rounded, _)| rounded)
    }

    /// The no-data value as [`nodata`](Self::nodata) gives it, and, for an
    /// integer band whose text has a fraction, the text truncated toward
    /// zero as well, when that is another value: GDAL fills an unwritten
    /// block with the first (`GDALCopyWords` rounds) but its mask band hides
    /// the second (`GDALNoDataMaskBand` compares against
    /// `static_cast<T>(nodata)`), so both are no-data. The text is parsed
    /// once.
    pub(crate) fn nodata_both(&self) -> Option<(SampleValue, Option<SampleValue>)> {
        let text = self.gdal_nodata().filter(|text| !text.is_empty())?;
        let sample = self.sample_type()?;
        // A 64-bit integer is read as an integer, never through a double.
        match sample {
            SampleType::U64 => return Some((SampleValue::U64(nodata_u64(text)), None)),
            SampleType::I64 => return Some((SampleValue::I64(nodata_i64(text)), None)),
            _ => {}
        }
        let value = cpl_atof_m(text);
        let range = match sample {
            SampleType::U8 => Some((0.0, f64::from(u8::MAX))),
            SampleType::I8 => Some((f64::from(i8::MIN), f64::from(i8::MAX))),
            SampleType::U16 => Some((0.0, f64::from(u16::MAX))),
            SampleType::I16 => Some((f64::from(i16::MIN), f64::from(i16::MAX))),
            SampleType::U32 => Some((0.0, f64::from(u32::MAX))),
            SampleType::I32 => Some((f64::from(i32::MIN), f64::from(i32::MAX))),
            _ => None,
        };
        if let Some((min, max)) = range {
            // NaN is in no range.
            if !(value >= min && value <= max) {
                return None;
            }
        }
        // In range, so each cast below is exact for the integer it is given.
        let as_sample = |v: f64| match sample {
            SampleType::U8 => SampleValue::U8(v as u8),
            SampleType::U16 => SampleValue::U16(v as u16),
            SampleType::U32 => SampleValue::U32(v as u32),
            SampleType::I8 => SampleValue::I8(v as i8),
            SampleType::I16 => SampleValue::I16(v as i16),
            SampleType::I32 => SampleValue::I32(v as i32),
            SampleType::F32 => SampleValue::F32(v as f32),
            SampleType::F16 => SampleValue::F16(half_to_f32(f64_to_half(v))),
            _ => SampleValue::F64(v),
        };
        if range.is_none() {
            return Some((as_sample(value), None));
        }
        let rounded = as_sample(value.round());
        let truncated = as_sample(value.trunc());
        Some((rounded, (truncated != rounded).then_some(truncated)))
    }

    fn plan(&self) -> Result<Plan, FieldglassError> {
        Plan::of(self).map_err(|e| self.locate(e))
    }

    pub(crate) fn locate(&self, err: FieldglassError) -> FieldglassError {
        err.at(ifd_location(self.index, self.offset))
    }

    /// Decode block `index` (in TIFF order, as [`Blocks::get`](crate::Blocks::get)
    /// numbers them) from its stored bytes, which the caller read from the
    /// block's [`Block::At`] range.
    ///
    /// An uncompressed block uses its first bytes and ignores any past what
    /// its rows take. A compressed one must decode to at least what the block
    /// holds (a whole tile, or a strip's rows inside the image) and to no
    /// more than a whole block (a tile, or `rows_per_strip` rows).
    ///
    /// # Errors
    ///
    /// What [`decode_refusal`](Self::decode_refusal) gives; an index past
    /// the last block ([`ArrayError::ChunkIndexOutOfRange`]);
    /// [`FieldglassError::Parse`] for a stream that is corrupt, ends short
    /// of the block, or decodes past it. Every error is located at this IFD
    /// (see the [crate docs](crate#where-an-error-is)).
    pub fn decode_block(
        &self,
        index: usize,
        stored: &[u8],
    ) -> Result<DecodedBlock, FieldglassError> {
        let result = (|| {
            let plan = Plan::of(self)?;
            let at = plan.place(self, index)?;
            let samples = by_type!(plan, decode_typed(&plan, stored, &at, index))?;
            Ok(DecodedBlock {
                bands: at.bands,
                rows: at.rows,
                columns: at.columns,
                samples,
            })
        })();
        result.map_err(|e| self.locate(e))
    }

    /// Read block `index` from `source` and decode it, as
    /// [`decode_block`](Self::decode_block) does.
    ///
    /// An unwritten block ([`Block::Sparse`]) reads as GDAL reads it: every
    /// sample the `GDAL_NODATA` value, cast to the sample type, or 0 when
    /// there is none. An uncompressed block reads only the bytes its rows
    /// take.
    ///
    /// # Errors
    ///
    /// As [`decode_block`](Self::decode_block), and also
    /// [`ArrayError::StoredChunkTooLarge`] for a compressed block stored as
    /// more than twice what a block may decode to (512 MiB in this
    /// release), before it is read, and whatever the source returns.
    pub fn read_block<S: ByteSource + ?Sized>(
        &self,
        source: &S,
        index: usize,
    ) -> Result<DecodedBlock, FieldglassError> {
        let result = (|| {
            let plan = Plan::of(self)?;
            let at = plan.place(self, index)?;
            let samples = by_type!(plan, read_block_typed(self, &plan, source, &at, index))?;
            Ok(DecodedBlock {
                bands: at.bands,
                rows: at.rows,
                columns: at.columns,
                samples,
            })
        })();
        result.map_err(|e| self.locate(e))
    }

    /// Read the samples of a region of the image: one half-open range each
    /// of bands, rows and columns, in that order. The result holds the
    /// product of their lengths, band by band, row by row, whatever the
    /// planar configuration.
    ///
    /// Only the blocks the region touches are read, announced to `source` in
    /// one [`ByteSource::prefetch`] batch before any is read. An empty range
    /// (one that starts where it ends) on any axis reads nothing.
    ///
    /// # Errors
    ///
    /// As [`read_block`](Self::read_block);
    /// [`FieldglassError::InvalidRequest`] for a range that starts after it
    /// ends, on any axis, before anything else is checked (#2748);
    /// [`ArrayError::WrongRank`] for a
    /// region of other than three ranges; [`ArrayError::PointOutOfRange`]
    /// for one that runs past the image; [`ArrayError::RegionTooLarge`] for
    /// one that touches more than
    /// [`MAX_PLANNED_CHUNKS`](fieldglass_core::array::MAX_PLANNED_CHUNKS)
    /// blocks;
    /// [`ArrayError::FieldTooLarge`] for more samples than one field may
    /// hold; and, before anything is read, the image's own refusals from
    /// [`decode_refusal`](Self::decode_refusal), such as
    /// [`ArrayError::ChunkFieldTooLarge`] for a block of more samples than
    /// one field may hold and [`ArrayError::ChunkTooLarge`] for one past
    /// 256 MiB.
    pub fn read_region<S: ByteSource + ?Sized>(
        &self,
        source: &S,
        region: &[Range<u64>],
    ) -> Result<Samples, FieldglassError> {
        // The caller's request, at no place in the file.
        fieldglass_core::array::check_region_runs_forward(region)?;
        let result = (|| {
            let plan = Plan::of(self)?;
            by_type!(plan, read_region_typed(self, &plan, source, region))
        })();
        result.map_err(|e| self.locate(e))
    }
}

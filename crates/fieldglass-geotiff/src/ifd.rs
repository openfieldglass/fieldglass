//! One image file directory: its raw entries, the fields read from them, and
//! where its strips or tiles are.

use fieldglass_core::ByteRange;
use fieldglass_core::error::counted;

use crate::gdal_metadata::BandMetadata;
use crate::tag;

/// The order multi-byte numbers are stored in, from the file's first two
/// bytes: `II` for little-endian, `MM` for big-endian.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ByteOrder {
    /// `II`: least significant byte first.
    LittleEndian,
    /// `MM`: most significant byte first.
    BigEndian,
}

/// Which of the two TIFF layouts a file uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum TiffVariant {
    /// Magic 42: 32-bit offsets, so a file of at most 4 GiB.
    Classic,
    /// Magic 43: 64-bit offsets and counts.
    BigTiff,
}

/// The type of an entry's values, from its two-byte type code.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum FieldType {
    /// 1: unsigned 8-bit integer.
    Byte,
    /// 2: 8-bit characters, ending in a NUL.
    Ascii,
    /// 3: unsigned 16-bit integer.
    Short,
    /// 4: unsigned 32-bit integer.
    Long,
    /// 5: two `Long`s, a numerator and a denominator.
    Rational,
    /// 6: signed 8-bit integer.
    SByte,
    /// 7: bytes with no stated meaning.
    Undefined,
    /// 8: signed 16-bit integer.
    SShort,
    /// 9: signed 32-bit integer.
    SLong,
    /// 10: two `SLong`s, a numerator and a denominator.
    SRational,
    /// 11: IEEE 754 single precision.
    Float,
    /// 12: IEEE 754 double precision.
    Double,
    /// 13: a 32-bit offset to another IFD.
    Ifd,
    /// 16: unsigned 64-bit integer (BigTIFF).
    Long8,
    /// 17: signed 64-bit integer (BigTIFF).
    SLong8,
    /// 18: a 64-bit offset to another IFD (BigTIFF).
    Ifd8,
    /// A type code neither TIFF 6.0 nor BigTIFF defines. TIFF 6.0 tells a
    /// reader to skip such a field, so its value is never located.
    Unknown(u16),
}

impl FieldType {
    /// The type a code names.
    #[must_use]
    pub(crate) fn from_code(code: u16) -> Self {
        match code {
            1 => Self::Byte,
            2 => Self::Ascii,
            3 => Self::Short,
            4 => Self::Long,
            5 => Self::Rational,
            6 => Self::SByte,
            7 => Self::Undefined,
            8 => Self::SShort,
            9 => Self::SLong,
            10 => Self::SRational,
            11 => Self::Float,
            12 => Self::Double,
            13 => Self::Ifd,
            16 => Self::Long8,
            17 => Self::SLong8,
            18 => Self::Ifd8,
            other => Self::Unknown(other),
        }
    }

    /// The code as the file stores it.
    #[must_use]
    pub fn code(self) -> u16 {
        match self {
            Self::Byte => 1,
            Self::Ascii => 2,
            Self::Short => 3,
            Self::Long => 4,
            Self::Rational => 5,
            Self::SByte => 6,
            Self::Undefined => 7,
            Self::SShort => 8,
            Self::SLong => 9,
            Self::SRational => 10,
            Self::Float => 11,
            Self::Double => 12,
            Self::Ifd => 13,
            Self::Long8 => 16,
            Self::SLong8 => 17,
            Self::Ifd8 => 18,
            Self::Unknown(code) => code,
        }
    }

    /// Bytes in one value, or `None` for an unknown type.
    #[must_use]
    pub fn size(self) -> Option<u64> {
        match self {
            Self::Byte | Self::Ascii | Self::SByte | Self::Undefined => Some(1),
            Self::Short | Self::SShort => Some(2),
            Self::Long | Self::SLong | Self::Float | Self::Ifd => Some(4),
            Self::Rational
            | Self::SRational
            | Self::Double
            | Self::Long8
            | Self::SLong8
            | Self::Ifd8 => Some(8),
            Self::Unknown(_) => None,
        }
    }
}

/// Where an entry's value bytes are.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ValueLocation {
    /// Small enough to sit in the entry itself (4 bytes in classic TIFF, 8 in
    /// BigTIFF). These are the value's bytes, in the file's byte order.
    Inline(Vec<u8>),
    /// Elsewhere in the file. The range is checked to lie inside it.
    At(ByteRange),
    /// Where the entry says its values are, but that runs past the end of the
    /// file, so they are not read. A count too large for a 64-bit length
    /// gives a length of `u64::MAX`. [`Tiff::problems`](crate::Tiff::problems)
    /// lists the entry unless it is one the IFD can't be read without. Then
    /// the first IFD is refused, and for an IFD after the first the chain
    /// ends before it instead.
    PastEnd(ByteRange),
    /// The type is unknown, so the value's length is too, and the field is
    /// skipped as TIFF 6.0 says.
    Unsized,
}

/// One 12-byte (classic) or 20-byte (BigTIFF) IFD entry, as the file wrote it.
///
/// Every entry is kept, including tags this crate gives no meaning to and a
/// second entry for a tag already seen, so nothing in a directory is lost.
/// The typed fields on [`Ifd`] read the first entry for each tag, and
/// [`Tiff::problems`](crate::Tiff::problems) lists every second one.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Entry {
    pub(crate) tag: u16,
    pub(crate) field_type: FieldType,
    pub(crate) count: u64,
    pub(crate) location: ValueLocation,
}

impl Entry {
    /// The tag number, such as 256 for `ImageWidth`.
    #[must_use]
    pub fn tag(&self) -> u16 {
        self.tag
    }

    /// The type of its values.
    #[must_use]
    pub fn field_type(&self) -> FieldType {
        self.field_type
    }

    /// How many values it holds, as the entry says.
    #[must_use]
    pub fn count(&self) -> u64 {
        self.count
    }

    /// Where those values are.
    #[must_use]
    pub fn location(&self) -> &ValueLocation {
        &self.location
    }
}

/// What one sample of a pixel is, when [`Ifd::sample_type`] can say.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum SampleType {
    /// Unsigned 8-bit integer.
    U8,
    /// Unsigned 16-bit integer.
    U16,
    /// Unsigned 32-bit integer.
    U32,
    /// Unsigned 64-bit integer.
    U64,
    /// Signed 8-bit integer.
    I8,
    /// Signed 16-bit integer.
    I16,
    /// Signed 32-bit integer.
    I32,
    /// Signed 64-bit integer.
    I64,
    /// IEEE 754 single precision.
    F32,
    /// IEEE 754 double precision.
    F64,
    /// IEEE 754 half precision, GDAL's `Float16`. Decoded samples are `f32`
    /// ([`Samples::F16`](crate::Samples::F16)), which holds every half exactly.
    F16,
}

/// Whether an image is cut into strips or tiles, and their size.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum BlockLayout {
    /// Full-width strips of `rows_per_strip` rows. The last strip of an image
    /// holds whatever rows are left.
    Strips {
        /// Rows in each strip, at most the image's height.
        rows_per_strip: u64,
    },
    /// Tiles of `width` by `length` pixels. Tiles on the right and bottom
    /// edges run past the image; the part outside it is padding.
    Tiles {
        /// Columns in each tile.
        width: u64,
        /// Rows in each tile.
        length: u64,
    },
}

/// Where one strip or tile is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Block {
    /// Its stored (possibly compressed) bytes, checked to lie inside the file.
    At(ByteRange),
    /// Never written: its offset or its byte count is zero. GDAL writes these
    /// for blocks that hold nothing but the no-data value when asked to
    /// (`SPARSE_OK`), and reads them back as no-data. An image's one strip
    /// with a real offset and a count of 0 is not one of these: its count is
    /// computed, as libtiff does (see
    /// [`Action::ByteCountsComputed`](crate::Action::ByteCountsComputed)).
    Sparse,
}

/// The block grid of one IFD and the address of every block in it.
///
/// Blocks are in TIFF order: for planar configuration 2, all of the first
/// sample's blocks, then the second's; within a plane, row by row, left to
/// right.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Blocks {
    pub(crate) layout: BlockLayout,
    pub(crate) across: u64,
    pub(crate) down: u64,
    pub(crate) planes: u64,
    pub(crate) offsets: Vec<u64>,
    pub(crate) byte_counts: Vec<u64>,
    /// The counts used in place of `byte_counts`, one per block, when they
    /// were computed ([`Action::ByteCountsComputed`](crate::Action::ByteCountsComputed)).
    pub(crate) computed: Option<Vec<u64>>,
}

impl Blocks {
    /// Strips or tiles, and their size.
    #[must_use]
    pub fn layout(&self) -> BlockLayout {
        self.layout
    }

    /// Blocks in one row of the grid: 1 for strips.
    #[must_use]
    pub fn across(&self) -> u64 {
        self.across
    }

    /// Rows of blocks in the grid.
    #[must_use]
    pub fn down(&self) -> u64 {
        self.down
    }

    /// Separate grids: the samples per pixel for planar configuration 2,
    /// otherwise 1.
    #[must_use]
    pub fn planes(&self) -> u64 {
        self.planes
    }

    /// Blocks in the image: `across * down * planes`.
    #[must_use]
    pub fn len(&self) -> usize {
        // Checked when the IFD was read: never more than the offsets the file
        // holds.
        (self.across * self.down * self.planes) as usize
    }

    /// Whether the image has no blocks. Never true for an IFD this crate
    /// read, since a zero width or height is refused.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The block at `index` in TIFF order, or `None` past the last one.
    #[must_use]
    pub fn get(&self, index: usize) -> Option<Block> {
        if index >= self.len() {
            return None;
        }
        // Checked when the IFD was read: the counts in use cover every block.
        let count = match &self.computed {
            Some(computed) => computed[index],
            None => self.byte_counts[index],
        };
        let offset = self.offsets[index];
        Some(if offset == 0 || count == 0 {
            Block::Sparse
        } else {
            Block::At(ByteRange::new(offset, count))
        })
    }

    /// The block in sample plane `plane`, grid row `row`, grid column `col`,
    /// or `None` outside the grid.
    #[must_use]
    pub fn at(&self, plane: u64, row: u64, col: u64) -> Option<Block> {
        if plane >= self.planes || row >= self.down || col >= self.across {
            return None;
        }
        let index = (plane * self.down + row) * self.across + col;
        self.get(usize::try_from(index).ok()?)
    }

    /// Every block, in TIFF order.
    pub fn iter(&self) -> impl ExactSizeIterator<Item = Block> + '_ {
        (0..self.len()).map(|i| self.get(i).unwrap_or(Block::Sparse))
    }

    /// The offsets array exactly as stored, including any values past the
    /// last block (some writers pad it; they are kept, and ignored).
    #[must_use]
    pub fn offsets(&self) -> &[u64] {
        &self.offsets
    }

    /// The byte-counts array exactly as stored, like [`offsets`](Self::offsets).
    /// Empty when the IFD has none.
    ///
    /// These are not always the counts [`get`](Self::get) uses: see
    /// [`computed_byte_counts`](Self::computed_byte_counts).
    #[must_use]
    pub fn byte_counts(&self) -> &[u64] {
        &self.byte_counts
    }

    /// The byte counts used in place of the stored ones, one per block, when
    /// this crate computed them as libtiff does: because the IFD has none, or
    /// because its one strip's stored count looks wrong to libtiff. `None`
    /// when [`get`](Self::get) uses the stored counts. Each time, a
    /// [`Problem`](crate::Problem) with
    /// [`Action::ByteCountsComputed`](crate::Action::ByteCountsComputed) says
    /// so.
    #[must_use]
    pub fn computed_byte_counts(&self) -> Option<&[u64]> {
        self.computed.as_deref()
    }
}

/// The GeoTIFF tags of one IFD, as stored. [`Ifd::geo_keys`] reads the key
/// directory, and [`Ifd::grid_geometry`] places the image by them.
#[derive(Debug, Clone, Default, PartialEq)]
#[non_exhaustive]
pub struct GeoTags {
    pub(crate) model_pixel_scale: Option<Vec<f64>>,
    pub(crate) model_tiepoint: Option<Vec<f64>>,
    pub(crate) model_transformation: Option<Vec<f64>>,
    pub(crate) key_directory: Option<Vec<u16>>,
    pub(crate) double_params: Option<Vec<f64>>,
    pub(crate) ascii_params: Option<String>,
    /// The same text as its bytes, which the GeoKeys index by byte offset:
    /// a byte that is not UTF-8 is one byte here and three in `ascii_params`.
    pub(crate) ascii_params_bytes: Option<Vec<u8>>,
}

impl GeoTags {
    /// `ModelPixelScaleTag` (33550): the size of a pixel in model units.
    #[must_use]
    pub fn model_pixel_scale(&self) -> Option<&[f64]> {
        self.model_pixel_scale.as_deref()
    }

    /// `ModelTiepointTag` (33922): raster and model coordinates in sixes.
    #[must_use]
    pub fn model_tiepoint(&self) -> Option<&[f64]> {
        self.model_tiepoint.as_deref()
    }

    /// `ModelTransformationTag` (34264): a 4 x 4 matrix, row by row.
    #[must_use]
    pub fn model_transformation(&self) -> Option<&[f64]> {
        self.model_transformation.as_deref()
    }

    /// `GeoKeyDirectoryTag` (34735): the header and the key entries, as the
    /// file's 16-bit values.
    #[must_use]
    pub fn key_directory(&self) -> Option<&[u16]> {
        self.key_directory.as_deref()
    }

    /// `GeoDoubleParamsTag` (34736).
    #[must_use]
    pub fn double_params(&self) -> Option<&[f64]> {
        self.double_params.as_deref()
    }

    /// `GeoAsciiParamsTag` (34737), up to its first NUL. Its `|` separators
    /// are kept. Bytes that are not UTF-8 become U+FFFD, so a key's offset
    /// into the tag counts bytes, not this text: read the keys with
    /// [`Ifd::geo_keys`].
    #[must_use]
    pub fn ascii_params(&self) -> Option<&str> {
        self.ascii_params.as_deref()
    }

    /// Whether the IFD has any of the six GeoTIFF tags.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.model_pixel_scale.is_none()
            && self.model_tiepoint.is_none()
            && self.model_transformation.is_none()
            && self.key_directory.is_none()
            && self.double_params.is_none()
            && self.ascii_params.is_none()
    }
}

/// One image file directory: an image, an overview, or a mask.
///
/// The fields TIFF gives a default take it when the tag is absent (one
/// sample, one bit, no compression, chunky planar configuration, no
/// predictor, unsigned integers). Every entry is also kept as written, in
/// [`entries`](Self::entries).
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct Ifd {
    pub(crate) index: usize,
    pub(crate) offset: u64,
    pub(crate) next_offset: u64,
    /// The file's, which the decode needs.
    pub(crate) byte_order: ByteOrder,
    pub(crate) entries: Vec<Entry>,
    pub(crate) new_subfile_type: u32,
    pub(crate) width: u64,
    pub(crate) height: u64,
    pub(crate) samples_per_pixel: u16,
    pub(crate) bits_per_sample: Vec<u16>,
    pub(crate) sample_format: Vec<u16>,
    pub(crate) compression: u16,
    pub(crate) photometric: Option<u16>,
    pub(crate) planar_configuration: u16,
    pub(crate) predictor: u16,
    /// `FillOrder` (266): 2 when each stored byte holds its bits least
    /// significant first, else 1.
    pub(crate) fill_order: u16,
    pub(crate) extra_samples: Vec<u16>,
    /// Whether the `ColorMap` was readable: see [`Ifd::has_color_map`].
    pub(crate) color_map: bool,
    /// Whether the `JPEGTables` were readable: see [`Ifd::jpeg_tables`].
    pub(crate) jpeg_tables: bool,
    pub(crate) blocks: Blocks,
    pub(crate) geo: GeoTags,
    pub(crate) gdal_nodata: Option<String>,
    pub(crate) gdal_metadata: Option<String>,
    /// What `gdal_metadata` says of each band it names, by band.
    pub(crate) band_metadata: std::collections::BTreeMap<u16, BandMetadata>,
}

impl Ifd {
    /// Its position in the chain, from 0.
    #[must_use]
    pub fn index(&self) -> usize {
        self.index
    }

    /// Where it starts in the file.
    #[must_use]
    pub fn offset(&self) -> u64 {
        self.offset
    }

    /// Where the next IFD starts, or 0 for the last.
    #[must_use]
    pub fn next_offset(&self) -> u64 {
        self.next_offset
    }

    /// Every entry, in the order the file stores them.
    #[must_use]
    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    /// The first entry for `tag`, if there is one.
    #[must_use]
    pub fn entry(&self, tag: u16) -> Option<&Entry> {
        self.entries.iter().find(|e| e.tag == tag)
    }

    /// `NewSubfileType` (254), 0 when absent.
    #[must_use]
    pub fn new_subfile_type(&self) -> u32 {
        self.new_subfile_type
    }

    /// Bit 0 of `NewSubfileType`: a reduced-resolution version of another
    /// image, which GDAL calls an overview.
    #[must_use]
    pub fn is_reduced_resolution(&self) -> bool {
        self.new_subfile_type & 1 != 0
    }

    /// Bit 1 of `NewSubfileType`: one page of a multi-page file.
    #[must_use]
    pub fn is_page(&self) -> bool {
        self.new_subfile_type & 2 != 0
    }

    /// Bit 2 of `NewSubfileType`: a transparency mask for another image.
    #[must_use]
    pub fn is_mask(&self) -> bool {
        self.new_subfile_type & 4 != 0
    }

    /// Columns.
    #[must_use]
    pub fn width(&self) -> u64 {
        self.width
    }

    /// Rows.
    #[must_use]
    pub fn height(&self) -> u64 {
        self.height
    }

    /// Samples in each pixel.
    #[must_use]
    pub fn samples_per_pixel(&self) -> u16 {
        self.samples_per_pixel
    }

    /// `BitsPerSample` as stored: usually one value per sample, sometimes a
    /// single value for all of them.
    #[must_use]
    pub fn bits_per_sample(&self) -> &[u16] {
        &self.bits_per_sample
    }

    /// `SampleFormat` as stored, like [`bits_per_sample`](Self::bits_per_sample).
    #[must_use]
    pub fn sample_format(&self) -> &[u16] {
        &self.sample_format
    }

    /// The type every sample shares, or `None` when samples differ, or the
    /// combination of bits and format is not one of [`SampleType`]'s (one-bit
    /// masks, 12-bit or 24-bit floating point, complex numbers, an unknown
    /// format).
    ///
    /// Each of the `SamplesPerPixel` samples takes its own `BitsPerSample`
    /// and `SampleFormat` value, read with Fieldglass's repair (see
    /// `sample_types`): a tag of fewer values that agree gives the missing
    /// samples its first value, and values past the last sample are ignored.
    /// An empty tag gives `None`.
    #[must_use]
    pub fn sample_type(&self) -> Option<SampleType> {
        let samples = usize::from(self.samples_per_pixel);
        let bits = uniform(&self.bits_per_sample, samples)?;
        let format = uniform(&self.sample_format, samples)?;
        Some(match (format, bits) {
            (1, 8) => SampleType::U8,
            (1, 16) => SampleType::U16,
            (1, 32) => SampleType::U32,
            (1, 64) => SampleType::U64,
            (2, 8) => SampleType::I8,
            (2, 16) => SampleType::I16,
            (2, 32) => SampleType::I32,
            (2, 64) => SampleType::I64,
            (3, 16) => SampleType::F16,
            (3, 32) => SampleType::F32,
            (3, 64) => SampleType::F64,
            _ => return None,
        })
    }

    /// `Compression` (259): 1 when absent.
    #[must_use]
    pub fn compression(&self) -> u16 {
        self.compression
    }

    /// `PhotometricInterpretation` (262), which TIFF requires but some
    /// writers leave out.
    #[must_use]
    pub fn photometric(&self) -> Option<u16> {
        self.photometric
    }

    /// `PlanarConfiguration` (284): 1 (chunky) or 2 (planar).
    #[must_use]
    pub fn planar_configuration(&self) -> u16 {
        self.planar_configuration
    }

    /// `Predictor` (317): 1 when absent, and 1 under any compression
    /// libtiff runs no predictor with. libtiff runs one only with LZW (5),
    /// Deflate (8 and 32946), PixarLog (32909), LZMA (34925) and ZSTD
    /// (50000), so an uncompressed, PackBits, JPEG or LERC image, say,
    /// reads 1 here. A predictor other than 1 there is listed as
    /// [`Action::TagIgnored`](crate::Action::TagIgnored).
    #[must_use]
    pub fn predictor(&self) -> u16 {
        self.predictor
    }

    /// `ExtraSamples` (338), empty when absent.
    #[must_use]
    pub fn extra_samples(&self) -> &[u16] {
        &self.extra_samples
    }

    /// Whether the IFD has a `ColorMap` (320), as a palette image does.
    ///
    /// A `ColorMap` libtiff ignores is ignored here too, and listed in
    /// [`Tiff::problems`](crate::Tiff::problems) as
    /// [`Action::TagIgnored`](crate::Action::TagIgnored): one whose values
    /// run past the end of the file, of a type that is not an integer, or
    /// without the three times 2<sup>bits</sup> values the bits per sample
    /// call for (and so any at 24 bits or more). Then this is `false`, as if
    /// the tag were absent.
    #[must_use]
    pub fn has_color_map(&self) -> bool {
        self.color_map
    }

    /// Where the `JPEGTables` (347) are, for a JPEG image that has them.
    ///
    /// `JPEGTables` that can't be read are ignored, and listed in
    /// [`Tiff::problems`](crate::Tiff::problems) as
    /// [`Action::TagIgnored`](crate::Action::TagIgnored): values that run
    /// past the end of the file, a type other than `UNDEFINED` or `BYTE`
    /// (TIFF Technical Note 2 gives `UNDEFINED`), or no values at all. Then
    /// this is `None`, as if the tag were absent, and never
    /// [`ValueLocation::PastEnd`] or [`ValueLocation::Unsized`].
    #[must_use]
    pub fn jpeg_tables(&self) -> Option<&ValueLocation> {
        self.jpeg_tables
            .then(|| self.entry(tag::JPEG_TABLES).map(|e| &e.location))
            .flatten()
    }

    /// The strip or tile grid and every block's address.
    #[must_use]
    pub fn blocks(&self) -> &Blocks {
        &self.blocks
    }

    /// The GeoTIFF tags, as stored.
    #[must_use]
    pub fn geo(&self) -> &GeoTags {
        &self.geo
    }

    /// `GDAL_NODATA` (42113): the no-data value as GDAL wrote it, in text,
    /// up to its first NUL.
    #[must_use]
    pub fn gdal_nodata(&self) -> Option<&str> {
        self.gdal_nodata.as_deref()
    }

    /// `GDAL_METADATA` (42112): GDAL's XML, up to its first NUL.
    #[must_use]
    pub fn gdal_metadata(&self) -> Option<&str> {
        self.gdal_metadata.as_deref()
    }

    /// What `GDAL_METADATA` says of band `band`, counted from 0: its scale,
    /// offset, units and description, read as GDAL reads them (#1980).
    /// Empty for a band it says nothing of, for a band past the last, and
    /// when the tag is absent or not well-formed XML; the last is listed in
    /// [`Tiff::problems`](crate::Tiff::problems), as is each fault in the
    /// XML that GDAL reads past and this reads past too, and each scale or
    /// offset read as other than it states.
    ///
    /// A lookup in a map of the bands the tag names, so asking for every
    /// band of an image of many costs no more per band.
    #[must_use]
    pub fn band_metadata(&self, band: u16) -> &BandMetadata {
        self.band_metadata
            .get(&band)
            .unwrap_or(&crate::gdal_metadata::EMPTY)
    }
}

impl Ifd {
    /// Each sample's `(BitsPerSample, SampleFormat)`, the distinct ones in
    /// the order they first appear, or `None` when either tag is empty.
    ///
    /// The samples are the `SamplesPerPixel` ones, each taking its own value
    /// of each tag. TIFF 6.0 says each tag has one value per sample. Any
    /// other count is read with a repair of Fieldglass's own, which is listed
    /// as one: a tag of fewer values that agree gives the missing samples its
    /// first value, and values past the last sample are ignored. libtiff
    /// 4.7.1 is stricter (`TIFFReadDirEntryPersampleShort`): it takes a
    /// single value for every sample, and refuses the IFD for a count below
    /// `SamplesPerPixel` or for values that differ.
    /// [`sample_type`](Self::sample_type) reads them the same way.
    ///
    /// Only the samples a tag holds a value for are paired: every later one
    /// takes both tags' first values, which are the first sample's pair, so
    /// the cost is the values the file holds, not the samples it states
    /// (#2507).
    fn sample_types(&self) -> Option<Vec<(u16, u16)>> {
        let samples = usize::from(self.samples_per_pixel);
        let bits = per_sample(&self.bits_per_sample, samples)?;
        let formats = per_sample(&self.sample_format, samples)?;
        let (&first_bits, &first_format) = (bits.first()?, formats.first()?);
        let mut seen = std::collections::HashSet::new();
        Some(
            (0..bits.len().max(formats.len()))
                .map(|i| {
                    (
                        bits.get(i).copied().unwrap_or(first_bits),
                        formats.get(i).copied().unwrap_or(first_format),
                    )
                })
                .filter(|pair| seen.insert(*pair))
                .collect(),
        )
    }

    /// The samples' type in words, for a type [`SampleType`] doesn't name
    /// (#2470): `12-bit unsigned integer`, or for samples that differ
    /// `mixed samples: 8-bit unsigned integer, 16-bit signed integer`. TIFF
    /// names no types of its own, so this is what an unsupported type is
    /// called where a container would give its spelling. Samples are paired
    /// as [`sample_type`](Self::sample_type) pairs them. At most
    /// `MIXED_LISTED` types are listed, so a crafted list of thousands stays
    /// one short phrase.
    pub(crate) fn sample_words(&self) -> String {
        match self.sample_types().as_deref() {
            None => "unstated sample type".to_owned(),
            Some([(bits, format)]) => sample_word(*bits, *format),
            Some(types) => format!("mixed samples: {}", listed(types)),
        }
    }

    /// The samples, named for a refusal to decode them: `12-bit unsigned
    /// integer samples`, `mixed samples (8-bit unsigned integer, 16-bit
    /// signed integer)`.
    pub(crate) fn samples_named(&self) -> String {
        match self.sample_types().as_deref() {
            None => "samples of unstated type".to_owned(),
            Some([(bits, format)]) => format!("{} samples", sample_word(*bits, *format)),
            Some(types) => format!("mixed samples ({})", listed(types)),
        }
    }
}

/// The values a per-sample tag gives its `samples` samples, read as
/// [`Ifd::sample_types`] reads them: its first `samples` values, one for each
/// sample in order, where a sample past the last value takes the first.
/// `None` when the tag can't be read so ([`per_sample_fault`]).
///
/// A slice of what the file holds rather than a value for every sample, so
/// that a check over the samples costs the values the file holds, not the
/// samples it states (#2507): each sample's value is in it, and each value in
/// it is a sample's.
pub(crate) fn per_sample(values: &[u16], samples: usize) -> Option<&[u16]> {
    values.first()?;
    if short_and_differing(values, samples) {
        return None;
    }
    Some(&values[..values.len().min(samples)])
}

/// Why the per-sample tag `name` can't be read as one value per sample:
/// it has none, or it has fewer values than samples and they differ, so
/// no value is the missing samples' (libtiff refuses the IFD,
/// `TIFFReadDirEntryPersampleShort`). `None` when [`per_sample`] reads it.
pub(crate) fn per_sample_fault(name: &str, values: &[u16], samples: usize) -> Option<String> {
    if values.is_empty() {
        Some(format!("{name} has no values"))
    } else if short_and_differing(values, samples) {
        Some(format!(
            "{name} has {} for {}, and they differ",
            counted(values.len(), "value"),
            counted(samples, "sample")
        ))
    } else {
        None
    }
}

/// Whether `values` are fewer than `samples` and not all the same, so
/// more than one: not the one-for-all shorthand, and no value for the rest.
fn short_and_differing(values: &[u16], samples: usize) -> bool {
    values.len() < samples && values.iter().any(|&v| v != values[0])
}

/// How many of a mixed image's sample types are listed before the rest are
/// counted.
const MIXED_LISTED: usize = 4;

/// The first `MIXED_LISTED` of `types` in words, and a count of the rest.
fn listed(types: &[(u16, u16)]) -> String {
    let mut words: Vec<String> = types
        .iter()
        .take(MIXED_LISTED)
        .map(|&(bits, format)| sample_word(bits, format))
        .collect();
    let more = types.len().saturating_sub(MIXED_LISTED);
    if more > 0 {
        words.push(format!("and {}", counted(more, "other type")));
    }
    words.join(", ")
}

/// One sample's type in words, from its `BitsPerSample` and `SampleFormat`.
/// TIFF 6.0 defines formats 1 to 4; 5 and 6 are libtiff's complex integer
/// and floating point, whose bits are those of the whole complex value, as
/// GDAL writes them, so the words name the two parts. A format no one
/// defines is named by its code alone, since its bits say nothing without
/// it: the decode refuses such an IFD as damaged, but its array is still
/// listed with this as its type.
fn sample_word(bits: u16, format: u16) -> String {
    let kind = match format {
        1 => "unsigned integer",
        2 => "signed integer",
        3 => "floating point",
        4 => "data of undefined format",
        5 | 6 => {
            let kind = if format == 5 {
                "complex signed integer"
            } else {
                "complex floating point"
            };
            return if bits.is_multiple_of(2) && bits > 0 {
                format!("{bits}-bit {kind} (two {}-bit parts)", bits / 2)
            } else {
                format!("{bits}-bit {kind}")
            };
        }
        _ => return format!("sample format {format}"),
    };
    format!("{bits}-bit {kind}")
}

impl SampleType {
    /// The type in words, as [`Ifd::sample_words`] spells it.
    pub(crate) fn words(self) -> String {
        let (bits, format) = match self {
            Self::U8 => (8, 1),
            Self::U16 => (16, 1),
            Self::U32 => (32, 1),
            Self::U64 => (64, 1),
            Self::I8 => (8, 2),
            Self::I16 => (16, 2),
            Self::I32 => (32, 2),
            Self::I64 => (64, 2),
            Self::F16 => (16, 3),
            Self::F32 => (32, 3),
            Self::F64 => (64, 3),
        };
        sample_word(bits, format)
    }
}

/// The one value every one of `samples` samples has, read as
/// [`per_sample`] reads them, or `None` if they differ or there are none.
fn uniform(values: &[u16], samples: usize) -> Option<u16> {
    let (&first, rest) = per_sample(values, samples)?.split_first()?;
    rest.iter().all(|&v| v == first).then_some(first)
}

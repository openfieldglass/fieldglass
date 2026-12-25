//! Reads the structure of TIFF, BigTIFF and GeoTIFF files from the bytes you
//! hand it, and decodes the samples of their strips and tiles.
//!
//! A TIFF file is a header and a chain of image file directories (IFDs). Each
//! IFD describes one image: its size, how its samples are stored, and where
//! each strip or tile of it is in the file. A GeoTIFF adds tags that place the
//! image on the Earth, and GDAL adds two more for a no-data value and per-band
//! metadata. A cloud-optimized GeoTIFF (COG) is the same thing with the IFDs
//! at the front and reduced-resolution copies of the image (overviews) after
//! the first.
//!
//! [`Tiff::read`] reads the header and every IFD in the chain, classic TIFF or
//! BigTIFF, little- or big-endian, and keeps:
//!
//! - every entry of every IFD as written, so no tag is lost, and the typed
//!   fields a reader needs: size, samples, bits and sample format,
//!   compression, predictor, planar configuration, photometric
//!   interpretation, extra samples, and whether a color map or JPEG tables
//!   are present;
//! - the address of every strip and tile, so a caller can fetch exactly the
//!   blocks it wants without reading the IFDs again;
//! - the GeoTIFF tags and GDAL's `GDAL_NODATA` and `GDAL_METADATA`, as stored;
//! - which IFDs are an image's overviews and masks ([`Image`]).
//!
//! ```
//! use fieldglass_geotiff::{BlockLayout, Tiff};
//!
//! // A one-strip, 2 x 1 pixel, 8-bit little-endian TIFF.
//! let mut file = b"II*\0\x08\0\0\0".to_vec();
//! let entries: [(u16, u16, u32, u32); 4] = [
//!     (256, 3, 1, 2),  // ImageWidth
//!     (257, 3, 1, 1),  // ImageLength
//!     (273, 4, 1, 62), // StripOffsets
//!     (279, 4, 1, 2),  // StripByteCounts
//! ];
//! file.extend_from_slice(&(entries.len() as u16).to_le_bytes());
//! for (tag, kind, count, value) in entries {
//!     file.extend_from_slice(&tag.to_le_bytes());
//!     file.extend_from_slice(&kind.to_le_bytes());
//!     file.extend_from_slice(&count.to_le_bytes());
//!     file.extend_from_slice(&value.to_le_bytes());
//! }
//! file.extend_from_slice(&0u32.to_le_bytes()); // no next IFD
//! file.extend_from_slice(&[7, 9]); // the strip, at offset 62
//!
//! let tiff = Tiff::read(&file)?;
//! let ifd = &tiff.ifds()[0];
//! assert_eq!((ifd.width(), ifd.height()), (2, 1));
//! assert_eq!(ifd.blocks().layout(), BlockLayout::Strips { rows_per_strip: 1 });
//! assert_eq!(tiff.images().len(), 1);
//! # Ok::<(), fieldglass_geotiff::FieldglassError>(())
//! ```
//!
//! # Decoding samples
//!
//! [`Ifd::read_region`] reads a region of bands, rows and columns, and returns
//! its [`Samples`] band by band, row by row, whatever the planar
//! configuration. It reads only the blocks the region touches, announced in
//! one [`ByteSource::prefetch`] batch. [`Ifd::read_block`] and
//! [`Ifd::decode_block`] do the same for one strip or tile, the second from
//! bytes the caller already holds.
//!
//! - Compression: none, LZW, Deflate (8 and 32946), PackBits and ZSTD. The
//!   four compressed ones need the `codecs` feature, which is on by default;
//!   without it only uncompressed blocks decode, and this crate depends on
//!   `fieldglass-core` alone. In this release a ZSTD block may state a
//!   window of up to 128 MiB, as libzstd allows and GDAL writes at its
//!   highest levels, and decoding it then holds that much memory however
//!   small the block.
//! - Predictor: none, horizontal differencing (2), and floating point (3),
//!   on LZW, Deflate and ZSTD blocks. Under any compression libtiff runs no
//!   predictor with, uncompressed and PackBits among them, the tag is
//!   ignored and listed, as libtiff ignores it ([`Ifd::predictor`]).
//! - Samples: 8-, 16-, 32- and 64-bit integers, signed and unsigned, and 16-,
//!   32- and 64-bit floating point, the same type for every band. A 16-bit
//!   float (half precision) is widened to the `f32` it equals.
//! - Strips and tiles, chunky and planar. A tile that runs past the image's
//!   edge is cut to the image, and an unwritten block reads as GDAL reads
//!   it: the `GDAL_NODATA` value, or 0.
//!
//! Each block decodes to at most what it holds (a tile, or a strip of
//! `rows_per_strip` rows), and in this release no block may hold more than
//! 256 MiB. A stream that decodes to more, or to less than its block needs,
//! is refused, so a few bytes can't ask for a great deal of memory.
//!
//! Imagery is not decoded (owner decision on #1975): an RGB, palette, YCbCr
//! or other color image, or a JPEG-compressed one, is refused with that
//! reason, though its structure is all here. [`Ifd::decode_refusal`] says
//! what a decode of an IFD would refuse, before reading anything.
//!
//! # Coordinate reference systems
//!
//! [`Ifd::geo_keys`] reads the GeoKey directory, and [`GeoKeys::crs`] the
//! coordinate reference system it states. [`Ifd::grid_geometry`] places
//! the image: the CRS and the tie point and pixel scale, or the
//! `ModelTransformation`, become a [`GridGeometry`] whose point `(i, j)` is
//! the center of pixel `(i, j)`, through the same function CF grid mappings
//! go through (`fieldglass_core::projection::raster_geometry`).
//!
//! A CRS is read from its EPSG code or, for a user-defined one, from its
//! keys. The codes come from a table generated from the EPSG Geodetic
//! Parameter Dataset ([`EPSG_DATASET_VERSION`], by
//! `tools/gen_epsg_table.py`): the geographic and projected CRSs common in
//! weather and climate rasters, the UTM zones of WGS 84, NAD83 and ETRS89,
//! and every ellipsoid, prime meridian and unit a user-defined CRS may name.
//! The EPSG dataset is owned by IOGP and used under its terms of use, which
//! travel with this crate in its `NOTICE`.
//!
//! Positions are latitudes and longitudes on the CRS's own datum: NAD83
//! coordinates are not shifted to WGS 84, as GDAL does not shift them when
//! it reports a file's corners.
//!
//! What is not placed is refused, naming the CRS by its EPSG code or its
//! method, and never placed approximately: a code the table does not hold,
//! a method the placement does not carry (Albers, an ellipsoidal polar
//! stereographic), a prime meridian other than Greenwich, a rotated
//! raster. The refusal says whether the file is damaged
//! ([`FieldglassError::Parse`]) or valid and not placed
//! ([`FieldglassError::UnsupportedSection`]).
//!
//! # What it doesn't do
//!
//! It doesn't shift a CRS's datum or prime meridian, and it doesn't decode
//! 24-bit floating point, or the compressions above that it doesn't
//! list. A one-bit transparency mask is not decoded as samples of its own
//! ([`Ifd::read_region`] refuses one), though [`GeoTiffArrays`] masks the
//! cells an image's mask hides.
//!
//! It doesn't fetch anything. It reads through [`ByteSource`], announcing each
//! batch of ranges with [`ByteSource::prefetch`] before reading them, so the
//! same code reads a buffer in memory or a file fetched over HTTP by range.
//!
//! # Malformed files
//!
//! What GDAL reads past, this crate reads past too, and lists in
//! [`Tiff::problems`] with what it did instead:
//!
//! - a tag the image can be read without (the GeoTIFF tags, `GDAL_NODATA`,
//!   `GDAL_METADATA`, any tag this crate doesn't read) whose value runs past
//!   the end of the file or has the wrong type is ignored, and its entry kept;
//! - a next-IFD offset after the first IFD that leads to an IFD that can't
//!   be read, to one already read (a loop), or to one past this release's
//!   limit (the 65,536th) ends the chain at the IFD that holds it.
//!   [`GeoTiffArrays`] then names the IFD it did not read among what it
//!   leaves out ([`ArraySource::left_out`]), except at a loop, whose IFD is
//!   already read;
//! - missing byte counts for one strip or tile per plane are computed, as
//!   libtiff computes them, and so is the count of an image's one strip when
//!   libtiff judges the stored one wrong: 0, or, uncompressed, past the end
//!   of the file or short of the image's rows. libtiff's check of more than
//!   two strips ("Wrong StripByteCounts") is not made: GDAL loads block
//!   addresses lazily, and libtiff skips the check then. The stored counts
//!   stay in [`Blocks::byte_counts`], and the computed ones are in
//!   [`Blocks::computed_byte_counts`];
//! - a `ColorMap` or `JPEGTables` that libtiff would ignore (see
//!   [`Ifd::has_color_map`] and [`Ifd::jpeg_tables`]) reads as absent.
//!
//! What the image can't be read without is refused with an error whose
//! [`kind`](FieldglassError::kind) is [`FieldglassError::Parse`], naming the
//! IFD and what is wrong: the first
//! IFD past the end of the file, inside the header or unreadable, its size,
//! sample layout or
//! block arrays missing or wrong, a value of one of those past the end of the
//! file, fewer block addresses than the image has blocks, a block past the
//! end of the file. So are two limits on memory, wherever in the chain they
//! are reached: IFDs that overlap or share their values so much that reading
//! them would take more than this release allows (twice the file's size),
//! which is how a small file could otherwise ask for a great deal of memory,
//! and an IFD with more block addresses than this release keeps (2^24), whose
//! kind is [`FieldglassError::UnsupportedSection`]. A file shorter than its
//! header is of kind [`FieldglassError::Parse`] when its first four bytes are
//! a TIFF's, and a file that is not a TIFF at all is
//! [`FieldglassError::InvalidMagic`] itself, with no location.
//!
//! A first IFD refused for a fault that, in a later IFD, would end the chain
//! there with a [`Problem`], cites the rule that problem would carry
//! ([`FieldglassError::rule`]) (#2376, #2391):
//!
//! - `tiff.ifd.chain`: the offset leads to no IFD: it is past the end of the
//!   file or inside the header, or what is there has no room for an entry
//!   count, has 0 entries, or has entries and a next-IFD offset that run past
//!   the end of the file. A first-IFD offset of 0 cites it too;
//! - `fieldglass.tiff.entry-limit`: the IFD has more than the 65,535 entries
//!   this reader reads, and the file holds them;
//! - `tiff.ifd.required-fields`: a tag the image needs is missing, a tag that
//!   is read holds the wrong number of values or a value out of range, or a
//!   strip or tile lies past the end of the file;
//! - `tiff.ifd.entry-value`: the value of a tag that is read is past the end
//!   of the file or of a type that can't hold it;
//! - `tiff.ifd.byte-counts`: the byte counts are missing or too few, or one is
//!   judged wrong, and none can be computed.
//!
//! No other refusal cites a rule: not the header's, the two limits on
//! memory, nor what is refused when a block is decoded.
//!
//! # Where an error is
//!
//! An error from [`Tiff::read`] carries a [`FieldglassErrorLocation`]
//! ([`FieldglassError::location`]; match on [`FieldglassError::kind`] to see
//! past it), and so does each [`Problem`] ([`Problem::location`]). A TIFF has
//! no messages or sections in GRIB's sense, so each IFD counts as a message,
//! by its index in the chain, and the byte offset is where that IFD starts.
//! The section and template are empty. An error in the header is at byte 0
//! of no message, and one in its first-IFD offset (0, or leading to no IFD,
//! as `tiff.ifd.chain` above lists) at that field, byte 4 or in BigTIFF byte
//! 8. Any other error reading an IFD, the read budget's included, is at that
//! IFD. A problem that ended the chain is placed the same way, at a next-IFD
//! offset or at the IFD it leads to, as [`Action::ChainEnded`] lists. When it
//! is at an IFD that could not be read, that IFD is not in [`Tiff::ifds`]: its
//! message index is the one the IFD would have had, one past the last listed,
//! and [`Problem::ifd`] is `None` while [`Problem::unreadable_ifd`] gives the
//! index. Every other problem's [`Problem::ifd`] indexes [`Tiff::ifds`]. A
//! file that is not a TIFF has no location. An error decoding a block is at
//! the IFD the block belongs to. When it is the block's own bytes that are
//! wrong, a stream that is corrupt, ends short or runs past the block
//! ([`FieldglassError::Parse`]), the text also
//! names the block by its index in TIFF order. Every other decode error
//! names no block: one that holds for the whole IFD ([`Ifd::decode_refusal`]),
//! a block index or region the image doesn't have or one too large
//! ([`FieldglassError::Array`]), or what the source returns. This
//! mapping is the crate's own (#1976), recorded here because nothing in TIFF
//! fixes it. The error's text says what is wrong and leaves where to the
//! location, which its `Display` appends.
#![cfg_attr(docsrs, feature(doc_cfg))]

mod arrays;
mod codec;
mod decode;
mod epsg;
mod epsg_table;
mod gdal_metadata;
mod geokeys;
mod georef;
mod ifd;
mod image;
mod mask;
mod parse;
mod problem;
// The tag numbers the reader names. Internal (#2056): [`Ifd`] has a typed
// accessor for most, and [`Ifd::entry`] takes any tag number.
mod tag;

pub use arrays::{BAND_DATA, GeoTiffArrays};
pub use decode::{DecodedBlock, SampleValue, Samples};
// The `fieldglass-core` types this crate's own signatures name (#537), so a
// consumer needs no `fieldglass-core` line of its own. `ByteSource` is what
// `Tiff::read` reads through and `ByteRange` where a block is; the error and
// its location are what every `Result` here returns, `Rule` and `Reference`
// what a `Problem` cites, and `Finding`, `ReaderAction` and `Severity` what
// it becomes as a finding (ADR-0022).
pub use fieldglass_core::projection::{CrsParams, GridGeometry, RasterType};
pub use fieldglass_core::{
    ByteRange, ByteSource, FieldglassError, FieldglassErrorLocation, Finding, ReaderAction,
    Reference, Rule, Severity,
};
// What `GeoTiffArrays` hands back through `ArraySource` (#2056): the trait
// itself, so a caller can call its methods, the group and array descriptions
// it lists, what it leaves out and why, each band's unpacking, and the
// placement of a slice and its scan, with `SOURCE_ONLY`, the label of one
// drawn in its own raster, and the attribute names an array lost
// (`ArraySource::unread_attribute_names`). `ArrayError` is the payload of
// `FieldglassError::Array`, which the decode returns for a block or region
// too large or out of range.
pub use fieldglass_core::Scan;
pub use fieldglass_core::UnreadAttributeNames;
pub use fieldglass_core::array::{
    ArrayDescription, ArrayError, ArraySource, CfUnpacking, Group, LeftOut, LeftOutCause,
};
pub use fieldglass_core::cf::placement::{SOURCE_ONLY, SlicePlacement};
pub use gdal_metadata::BandMetadata;
pub use geokeys::{GeoKey, GeoKeyValue, GeoKeys};
pub use georef::GeoCrs;

/// The version of the EPSG Geodetic Parameter Dataset the crate's table of
/// CRS codes was generated from (see the [crate docs](crate#coordinate-reference-systems)),
/// such as `v12.029`, for display. Its format is the dataset's own and is
/// not guaranteed: compare it for equality, don't parse it.
pub const EPSG_DATASET_VERSION: &str = epsg_table::EPSG_VERSION;
pub use ifd::{
    Block, BlockLayout, Blocks, ByteOrder, Entry, FieldType, GeoTags, Ifd, SampleType, TiffVariant,
    ValueLocation,
};
pub use image::{Image, Overview};
pub use problem::{Action, Problem, RULES};

/// The format leads this crate puts before its words in an error's text.
const LEADS: &[&str] = &["TIFF: ", "GeoTIFF: "];

/// `words`, the text of one of this crate's errors past core's own lead,
/// without the `TIFF: ` or `GeoTIFF: ` that names the format before them: a
/// finding names the format by its rule (#2408). Other text is returned as
/// it is.
// Not advertised API: the `fieldglass` umbrella applies it when it builds a
// refusal's finding, so core need not know this crate's strings.
#[doc(hidden)]
#[must_use]
pub fn finding_words(words: &str) -> &str {
    LEADS
        .iter()
        .find_map(|lead| words.strip_prefix(lead))
        .unwrap_or(words)
}

/// The API this crate keeps internal stays internal (#2056, as #1076 did for
/// the other format crates): each `compile_fail` block below must fail to
/// compile. Stable rustdoc does not check the error code a block names, so a
/// block passes on any failure at all. Each is therefore followed by a twin
/// that takes the public route instead and compiles, which is what makes the
/// failing block evidence about the internal name rather than about a typo
/// beside it. Collected only by `cargo test --doc`; `#[cfg(doctest)]` keeps
/// the type out of every other build.
///
/// The tag numbers are internal.
///
/// ```compile_fail,E0603
/// use fieldglass_geotiff::tag::IMAGE_WIDTH;
/// ```
///
/// The public route compiles: a typed accessor, or any tag by number.
///
/// ```
/// use fieldglass_geotiff::{Entry, Ifd};
/// fn width(ifd: &Ifd) -> (u64, Option<&Entry>) {
///     (ifd.width(), ifd.entry(256))
/// }
/// ```
///
/// So is the limit on one block's size.
///
/// ```compile_fail,E0432
/// use fieldglass_geotiff::MAX_BLOCK_BYTES;
/// ```
///
/// The public route compiles: the refusal a decode would give.
///
/// ```
/// use fieldglass_geotiff::{FieldglassError, Ifd};
/// fn refusal(ifd: &Ifd) -> Option<FieldglassError> {
///     ifd.decode_refusal()
/// }
/// ```
///
/// So is the limit on block addresses in one IFD.
///
/// ```compile_fail,E0432
/// use fieldglass_geotiff::MAX_BLOCKS;
/// ```
///
/// The public route compiles: the error [`Tiff::read`] returns.
///
/// ```
/// use fieldglass_geotiff::{FieldglassError, Tiff};
/// fn read(bytes: &[u8]) -> Result<Tiff, FieldglassError> {
///     Tiff::read(bytes)
/// }
/// ```
///
/// So is the limit on IFDs in a chain.
///
/// ```compile_fail,E0432
/// use fieldglass_geotiff::MAX_IFDS;
/// ```
///
/// The public route compiles: the chain ends with a listed problem.
///
/// ```
/// use fieldglass_geotiff::{Problem, Tiff};
/// fn problems(tiff: &Tiff) -> &[Problem] {
///     tiff.problems()
/// }
/// ```
///
/// So is the limit on an image's overviews.
///
/// ```compile_fail,E0432
/// use fieldglass_geotiff::MAX_OVERVIEWS;
/// ```
///
/// The public route compiles: an overview past it is left unattached.
///
/// ```
/// use fieldglass_geotiff::Tiff;
/// fn unattached(tiff: &Tiff) -> &[usize] {
///     tiff.unattached_ifds()
/// }
/// ```
///
/// A field type is read from an entry, not built from its code.
///
/// ```compile_fail,E0624
/// let _ = fieldglass_geotiff::FieldType::from_code(4);
/// ```
///
/// The public route compiles.
///
/// ```
/// use fieldglass_geotiff::{Entry, FieldType};
/// fn field_type(entry: &Entry) -> (FieldType, u16) {
///     (entry.field_type(), entry.field_type().code())
/// }
/// ```
///
/// The `fieldglass-core` types [`GeoTiffArrays`] hands back are named from
/// this crate, so a consumer needs no `fieldglass-core` line to read one.
///
/// ```
/// use fieldglass_geotiff::{
///     ArrayDescription, ArraySource, FieldglassError, GeoTiffArrays, GridGeometry, LeftOut,
///     SOURCE_ONLY, Scan, SlicePlacement, UnreadAttributeNames,
/// };
/// fn listed(arrays: &GeoTiffArrays) -> (Vec<&ArrayDescription>, Vec<LeftOut>) {
///     (arrays.group().arrays.iter().collect(), arrays.undecodable())
/// }
/// fn unread(arrays: &GeoTiffArrays, name: &str) -> Option<UnreadAttributeNames> {
///     arrays.unread_attribute_names(name)
/// }
/// fn drawn_in_own_raster(placement: &SlicePlacement) -> (bool, Option<Scan>) {
///     let own = matches!(
///         &placement.geometry,
///         GridGeometry::Unsupported { label, .. } if label == SOURCE_ONLY
///     );
///     (own, placement.scan)
/// }
/// # let _: fn(Vec<u8>) -> Result<GeoTiffArrays, FieldglassError> = GeoTiffArrays::open;
/// ```
#[cfg(doctest)]
struct InternalApi;

/// The parsed structure of one TIFF file: its header, every IFD, and how the
/// IFDs group into images.
///
/// Holds no bytes of the file and no reference to the source, so it can be
/// kept and used to plan reads of the blocks later.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct Tiff {
    byte_order: ByteOrder,
    variant: TiffVariant,
    size: u64,
    ifds: Vec<Ifd>,
    images: Vec<Image>,
    unattached: Vec<usize>,
    problems: problem::Kept,
    chain_end: Option<parse::ChainEnd>,
    headers_before_data: bool,
}

impl Tiff {
    /// Read the header and the whole IFD chain from `source`.
    ///
    /// Reads the header, then for each IFD its entry count, its entries, and
    /// the out-of-line values of the tags [`Ifd`] has fields for, each step
    /// one [`ByteSource::prefetch`] batch followed by its reads. Other tags'
    /// values, the color map and the JPEG tables are located but not read.
    ///
    /// # Errors
    ///
    /// [`FieldglassError::InvalidMagic`] for a file that doesn't start with a
    /// TIFF header. For one that is malformed in a way it can't be read past,
    /// an error whose [`kind`](FieldglassError::kind) is
    /// [`FieldglassError::Parse`], and for an IFD with more blocks than this
    /// reader keeps in memory, one whose kind is
    /// [`FieldglassError::UnsupportedSection`], each placed where it is (see
    /// the [crate docs](crate#malformed-files)). And, by its kind, whatever
    /// the source returns when a read fails.
    pub fn read<S: ByteSource + ?Sized>(source: &S) -> Result<Self, FieldglassError> {
        let header = parse::read_header(source)?;
        let (ifds, problems, chain_end) = parse::read_ifds(source, &header)?;
        let (images, unattached) = image::group(&ifds);
        let headers_before_data = headers_before_data(header.variant, &ifds);
        Ok(Self {
            byte_order: header.order,
            variant: header.variant,
            size: source.size(),
            ifds,
            images,
            unattached,
            problems,
            chain_end,
            headers_before_data,
        })
    }

    /// The byte order the file is written in.
    #[must_use]
    pub fn byte_order(&self) -> ByteOrder {
        self.byte_order
    }

    /// Classic TIFF or BigTIFF.
    #[must_use]
    pub fn variant(&self) -> TiffVariant {
        self.variant
    }

    /// The size of the source it was read from, in bytes.
    #[must_use]
    pub fn size(&self) -> u64 {
        self.size
    }

    /// Every IFD, in chain order.
    #[must_use]
    pub fn ifds(&self) -> &[Ifd] {
        &self.ifds
    }

    /// The full-resolution images, in file order, each with its overviews and
    /// masks. A multi-page file has more than one.
    #[must_use]
    pub fn images(&self) -> &[Image] {
        &self.images
    }

    /// IFDs that belong to no image, by GDAL's rules ([`Image`]): an overview
    /// with a different number of samples from its image or past an image's
    /// 30th,
    /// and a mask with no image or earlier overview of its size to cover, or
    /// one GDAL would not read as a mask.
    #[must_use]
    pub fn unattached_ifds(&self) -> &[usize] {
        &self.unattached
    }

    /// What was wrong in the file but read past, in chain order. Empty for a
    /// well-formed file. See the [crate docs](crate#malformed-files).
    ///
    /// At most [`FINDINGS_PER_RULE`](fieldglass_core::FINDINGS_PER_RULE) of
    /// one [`Problem::rule`] are kept, the first found, a rule's refusals
    /// counted apart from its other problems;
    /// [`problems_not_kept`](Self::problems_not_kept) counts the rest. The one
    /// problem that ended the chain ([`Action::ChainEnded`]) is always kept,
    /// in place of the last of its rule when that rule is full. So
    /// the list is bounded by the number of rules in [`RULES`] times that
    /// cap, however many faults a file holds.
    #[must_use]
    pub fn problems(&self) -> &[Problem] {
        &self.problems.problems
    }

    /// How many problems of `rule` the reader found past those
    /// [`problems`](Self::problems) keeps. 0 for a rule with no more.
    ///
    /// `rule` is one of [`RULES`], as [`Problem::rule`] returns it: rules
    /// are matched by address, so a [`Rule`] built elsewhere with the same
    /// id counts 0.
    #[must_use]
    pub fn problems_not_kept(&self, rule: &Rule) -> u64 {
        self.problems.dropped(rule)
    }

    /// Where the chain ended at an IFD this reader did not read, if it did.
    pub(crate) fn chain_end(&self) -> Option<&parse::ChainEnd> {
        self.chain_end.as_ref()
    }

    /// [`problems_not_kept`](Self::problems_not_kept), for each action that
    /// has any.
    pub(crate) fn not_kept_by_action<'a>(
        &'a self,
        rule: &'a Rule,
    ) -> impl Iterator<Item = (Action, u64)> + 'a {
        self.problems.dropped_by_action(rule)
    }

    /// Whether the file's headers all come before its data, the layout a
    /// cloud-optimized GeoTIFF has (#1980): every IFD in the chain, its
    /// entries and every value it stores out of line (the block addresses
    /// among them) end at or before the first byte of the first strip or
    /// tile any IFD has written. A reader that fetches the front of such a
    /// file has its whole structure in one read.
    ///
    /// `true` for a file with no written block. GDAL's COG validator
    /// (`validate_cloud_optimized_geotiff.py`) asks the same of the last IFD
    /// and the smallest overview's first block; this asks it of every IFD,
    /// every out-of-line value and every block. So a file whose overviews
    /// were appended after its full-resolution data is not headers-first,
    /// where the validator reports that data out of order instead. It is
    /// not the whole of COG validity, which also asks for tiles and for the
    /// overviews' data in order, smallest first.
    #[must_use]
    pub fn headers_before_data(&self) -> bool {
        self.headers_before_data
    }
}

/// [`Tiff::headers_before_data`], worked out once when the file is read.
fn headers_before_data(variant: TiffVariant, ifds: &[Ifd]) -> bool {
    // An IFD's entry count, its entries and its next-IFD offset.
    let (count, entry, next) = match variant {
        TiffVariant::Classic => (2u64, 12u64, 4u64),
        TiffVariant::BigTiff => (8, 20, 8),
    };
    let header_end = ifds
        .iter()
        .flat_map(|ifd| {
            let own = (ifd.entries().len() as u64)
                .saturating_mul(entry)
                .saturating_add(count + next)
                .saturating_add(ifd.offset());
            let values = ifd.entries().iter().filter_map(|e| match e.location() {
                ValueLocation::At(range) => Some(range.start.saturating_add(range.len)),
                _ => None,
            });
            std::iter::once(own).chain(values)
        })
        .max()
        .unwrap_or(0);
    let first_block = ifds
        .iter()
        .flat_map(|ifd| ifd.blocks().iter())
        .filter_map(|block| match block {
            Block::At(range) => Some(range.start),
            Block::Sparse => None,
        })
        .min();
    first_block.is_none_or(|start| header_end <= start)
}

#[cfg(test)]
mod tests {
    /// A finding's words lose the format lead, and nothing else (#2408).
    #[test]
    fn finding_words_drop_only_the_format_lead() {
        for (said, words) in [
            ("TIFF: bad", "bad"),
            ("GeoTIFF: bad", "bad"),
            ("TIFF: mask: bad", "mask: bad"),
            ("a TIFF: bad", "a TIFF: bad"),
            ("bad", "bad"),
        ] {
            assert_eq!(super::finding_words(said), words);
        }
    }

    /// The limits are internal (#2056); the docs state them as numbers, and
    /// this holds the constants to those numbers.
    #[test]
    fn the_limits_are_what_the_docs_say() {
        assert_eq!(crate::parse::MAX_IFDS, 65_536);
        assert_eq!(crate::parse::MAX_BLOCKS, 1 << 24);
        assert_eq!(crate::image::MAX_OVERVIEWS, 30);
        assert_eq!(crate::decode::MAX_BLOCK_BYTES, 256 << 20);
    }
}

//! A GeoTIFF's images as named arrays, through core's [`ArraySource`]
//! (#1980): the seam NetCDF and Zarr already present, so a host lists, reads,
//! places and unpacks a GeoTIFF the way it does those.

use std::ops::Range;

use fieldglass_core::array::{
    ArrayDescription, ArrayError, ArraySource, Attribute, CfUnpacking, ChunkGrid, Dimension,
    ElementType, Group, LeftOut, LeftOutCause,
};
use fieldglass_core::cf::{SOURCE_ONLY, SlicePlacement};
use fieldglass_core::projection::{GridFingerprint, GridGeometry};
use fieldglass_core::{ByteSource, FieldglassError};

use crate::{BandMetadata, BlockLayout, Ifd, SampleType, SampleValue, Samples, Tiff};

/// The name of a file's first image as an array: `band_data`, as rioxarray
/// names a GeoTIFF's data variable. Stable.
pub const BAND_DATA: &str = "band_data";

/// A GeoTIFF's images, presented as arrays over the source they are read
/// from.
///
/// # Arrays
///
/// Each full-resolution image ([`Tiff::images`]) is one array; its overviews
/// and masks are not arrays. The names are stable:
///
/// - the first image is [`BAND_DATA`] (`band_data`), as rioxarray names it;
/// - each later image, a page that is a separate image, is `image_<n>`,
///   where `n` is its index in [`Tiff::images`]: `image_1`, `image_2`.
///
/// Each array's axes are `(band, y, x)`: the image's bands, then its rows
/// from the first stored, then its columns. A band is a sample of the
/// pixel, except an alpha sample (see [Masks](#masks)), which is not on the
/// `band` axis. A later image names an axis the
/// same as the first image does when it has as many points along it, and
/// `band_<n>`, `y_<n>` or `x_<n>` when it does not, so axes of one length
/// are shared and axes of two are never confused. The chunks are the
/// strips or tiles, one band of them for a planar image.
///
/// Each array's element type is its samples'. Its attributes are those CF
/// would give it: `_FillValue`, from `GDAL_NODATA` as [`Ifd::nodata`] casts
/// it to the samples' type, and `missing_value` for the second value an
/// integer band's fractional no-data masks; and from `GDAL_METADATA`, `scale_factor`,
/// `add_offset`, `units` and `long_name` (a band's description), each only
/// when every band states the same. A band that states its own scale or
/// offset is unpacked by its own ([`ArraySource::unpacking`]).
///
/// An image whose pixels this crate does not decode (imagery, by owner
/// decision on #1975; a sample type or compression not decoded; an IFD a
/// decode refuses as damaged) is still an array, so its structure shows,
/// and is listed by [`ArraySource::undecodable`] with the refusal a read
/// gives. An IFD the chain ended at, unread, is no array:
/// [`ArraySource::left_out`] names it, as `IFD <n>`.
///
/// # Masks
///
/// [`ArraySource::read_region_physical`] masks a cell that any of three
/// things marks as having no data, as GDAL's mask band does for each:
///
/// - the no-data value (`_FillValue` and `missing_value`, above);
/// - an internal mask ([`Image::mask`](crate::Image::mask)), where its
///   sample is 0. A mask of one sample serves every band, and one of a
///   sample per band gives each band its own;
/// - an alpha sample, one whose `ExtraSamples` (338) entry is 1 or 2
///   (associated or unassociated alpha), where it is 0. A partly
///   transparent cell, alpha above 0, keeps its value, as GDAL keeps it.
///   An image with more than one alpha sample is masked by the first.
///   Every alpha sample is left off the `band` axis, so on such a file
///   band `n` here need not be GDAL's band `n + 1`.
///
/// GDAL's mask band follows only one of them, in the order the internal
/// mask, no-data, alpha. Here a cell any of them hides is masked; a file
/// GDAL wrote states one, or two that agree.
///
/// An image whose internal mask this crate can't read (a compression it
/// does not decode, say) is listed by [`ArraySource::undecodable`] with the
/// mask's refusal, which every physical read of it gives.
///
/// [`read_region`](ArraySource::read_region) applies none of them.
///
/// # Placement
///
/// The slice on axes `(1, 2)`, `(y, x)`, is placed by the image's own tags
/// ([`Ifd::grid_geometry`]), ahead of any CF rule
/// ([`ArraySource::stated_placement`]). A CRS or transform the crate does
/// not place is drawn in its own raster, labeled
/// [`SOURCE_ONLY`](crate::SOURCE_ONLY); tags that are damaged
/// are the placement's error. An image with no model tags, and any other
/// pair of axes, is left to CF, which places nothing here.
pub struct GeoTiffArrays<S = Vec<u8>> {
    source: S,
    tiff: Tiff,
    group: Group,
    images: Vec<ImageArray>,
}

/// The `n` an image's array name spells: 0 for [`BAND_DATA`] and `n` for
/// `image_<n>`, written as `GeoTiffArrays::new` writes it. `None` for any
/// other name, `image_01` and `image_0` among them.
fn image_number(name: &str) -> Option<usize> {
    if name == BAND_DATA {
        return Some(0);
    }
    let digits = name.strip_prefix("image_")?;
    let n: usize = digits.parse().ok()?;
    (digits.bytes().all(|b| b.is_ascii_digit()) && !digits.starts_with('0')).then_some(n)
}

impl<S> std::fmt::Debug for GeoTiffArrays<S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GeoTiffArrays")
            .field("tiff", &self.tiff)
            .field("group", &self.group)
            .finish_non_exhaustive()
    }
}

/// One image, as an array.
///
/// What it keeps is bounded by the bytes of its IFD, not by the samples the
/// IFD states (#2519): `SamplesPerPixel` is one short, so an IFD of 90 bytes
/// can state 65,535 samples, and a file can chain thousands of such IFDs.
/// So the bands are not listed one by one, and the bands share one rule
/// unless `GDAL_METADATA` gives a band a scale or offset of its own.
struct ImageArray {
    name: String,
    /// Its IFD, by index in [`Tiff::ifds`].
    ifd: usize,
    /// The samples of a pixel, alpha included.
    samples: u16,
    /// The alpha samples, ascending ([`alpha_samples`]). The bands are the
    /// other samples, in order.
    alphas: Vec<u16>,
    /// Its internal mask's IFD, by index in [`Tiff::ifds`].
    mask: Option<usize>,
    /// The mask-and-scale of every band not in `own`: the image's fill,
    /// scale 1 and offset 0.
    shared: CfUnpacking,
    /// The bands whose scale or offset differs from `shared`'s, ascending:
    /// each band, its scale and offset as bits, and its rule. The no-data
    /// value is the IFD's, so two bands whose pairs are equal have the same
    /// rule, though a NaN fill keeps the rules themselves from comparing
    /// equal. At most the bands `GDAL_METADATA` names.
    own: Vec<(u64, (u64, u64), CfUnpacking)>,
}

/// The scale and offset, as bits, of a band `GDAL_METADATA` says nothing of.
const SHARED_PAIR: (u64, u64) = (1.0_f64.to_bits(), 0.0_f64.to_bits());

impl ImageArray {
    /// How many bands the `band` axis has.
    fn band_count(&self) -> u64 {
        u64::from(self.samples) - self.alphas.len() as u64
    }

    /// The alpha sample that masks the image, if it has one: the first.
    fn alpha(&self) -> Option<u16> {
        self.alphas.first().copied()
    }

    /// The sample band `band` is, or `None` past the last band: `band` plus
    /// the alpha samples below it. Alpha sample `i` of the ascending
    /// `alphas` has `alphas[i] - i` bands below it, which never falls as
    /// `i` grows, so they are counted by a binary search, not a walk: an
    /// image can have thousands, and a read asks this of every band.
    fn sample(&self, band: u64) -> Option<u16> {
        if band >= self.band_count() {
            return None;
        }
        let (mut low, mut high) = (0, self.alphas.len());
        while low < high {
            let mid = low + (high - low) / 2;
            let below = self
                .alphas
                .get(mid)
                .map_or(u64::MAX, |&alpha| u64::from(alpha) - mid as u64);
            if below <= band {
                low = mid + 1;
            } else {
                high = mid;
            }
        }
        u16::try_from(band + low as u64).ok()
    }

    /// The bands of `own` in `bands`, a range of band numbers.
    fn own_in(&self, bands: &Range<u64>) -> &[(u64, (u64, u64), CfUnpacking)] {
        let start = self.own.partition_point(|(b, ..)| *b < bands.start);
        let end = self.own.partition_point(|(b, ..)| *b < bands.end);
        self.own.get(start..end).unwrap_or_default()
    }

    /// Band `band`'s rule: its own, or the shared one. A band past the last
    /// has the shared one, though a read refuses such a band before it asks.
    fn band_rule(&self, band: u64) -> &CfUnpacking {
        match self.own_in(&(band..band + 1)) {
            [(_, _, rule)] => rule,
            _ => &self.shared,
        }
    }

    /// The one rule for bands `bands`, or `None` when they differ, when the
    /// range is empty, or when it runs past the last band. Costs the bands
    /// of `own` in the range, not the range.
    fn rule(&self, bands: Range<u64>) -> Option<&CfUnpacking> {
        if bands.start >= bands.end || bands.end > self.band_count() {
            return None;
        }
        let own = self.own_in(&bands);
        // `own` holds only pairs other than the shared one, so a range with
        // a band outside it has one rule only when it has no band in it.
        if (own.len() as u64) < bands.end - bands.start {
            return own.is_empty().then_some(&self.shared);
        }
        let (_, first, rule) = own.first()?;
        own.iter().all(|(_, pair, _)| pair == first).then_some(rule)
    }
}

impl<S: ByteSource> GeoTiffArrays<S> {
    /// Read `source`'s structure ([`Tiff::read`]) and present its images.
    ///
    /// # Errors
    ///
    /// Those of [`Tiff::read`].
    pub fn open(source: S) -> Result<Self, FieldglassError> {
        let tiff = Tiff::read(&source)?;
        Ok(Self::new(source, tiff))
    }
}

impl<S> GeoTiffArrays<S> {
    /// Present the images of `tiff`, read from `source`.
    #[must_use]
    pub fn new(source: S, tiff: Tiff) -> Self {
        let mut group = Group {
            name: String::new(),
            attributes: Vec::new(),
            dimensions: Vec::new(),
            arrays: Vec::new(),
            groups: Vec::new(),
        };
        let mut images = Vec::new();
        let mut declared = std::collections::HashSet::new();
        let mut first_shape: Option<[u64; 3]> = None;
        for (n, image) in tiff.images().iter().enumerate() {
            let Some(ifd) = tiff.ifds().get(image.ifd()) else {
                continue;
            };
            let name = if n == 0 {
                BAND_DATA.to_owned()
            } else {
                format!("image_{n}")
            };
            let alphas = alpha_samples(ifd);
            let samples = ifd.samples_per_pixel();
            let band_count = u64::from(samples) - alphas.len() as u64;
            let shape = [band_count, ifd.height(), ifd.width()];
            let first = *first_shape.get_or_insert(shape);
            let dims: Vec<String> = ["band", "y", "x"]
                .iter()
                .zip(shape.iter().zip(first))
                .map(|(axis, (&len, first))| {
                    if len == first {
                        (*axis).to_owned()
                    } else {
                        format!("{axis}_{n}")
                    }
                })
                .collect();
            for (dim, &length) in dims.iter().zip(&shape) {
                // Kept by name rather than searched, since every image of a
                // shape of its own adds three (#2495).
                if declared.insert(dim.clone()) {
                    group.dimensions.push(Dimension {
                        name: dim.clone(),
                        length,
                    });
                }
            }
            // The fill is the image's, so it is read once, not once a band
            // (#2507), and a rule is built only for a band whose scale or
            // offset is its own (#2519).
            let fill = fill_attributes(ifd);
            let mut image_array = ImageArray {
                name,
                ifd: image.ifd(),
                samples,
                alphas,
                mask: image.mask(),
                shared: CfUnpacking::from_attributes(&band_attributes(
                    &fill,
                    &crate::gdal_metadata::EMPTY,
                )),
                own: Vec::new(),
            };
            let described = described_bands(ifd, &image_array);
            image_array.own = described
                .iter()
                .filter_map(|&(band, meta)| {
                    let pair = (
                        meta.scale().unwrap_or(1.0).to_bits(),
                        meta.offset().unwrap_or(0.0).to_bits(),
                    );
                    (pair != SHARED_PAIR).then(|| {
                        let rule = CfUnpacking::from_attributes(&band_attributes(&fill, meta));
                        (band, pair, rule)
                    })
                })
                .collect();
            group.arrays.push(ArrayDescription {
                name: image_array.name.clone(),
                element_type: element_type(ifd),
                dimensions: dims,
                attributes: array_attributes(ifd, &described, band_count),
                chunk_grid: chunk_grid(ifd, shape),
            });
            images.push(image_array);
        }
        Self {
            source,
            tiff,
            group,
            images,
        }
    }

    /// The file's structure.
    #[must_use]
    pub fn tiff(&self) -> &Tiff {
        &self.tiff
    }

    /// The source the values are read from.
    #[must_use]
    pub fn source(&self) -> &S {
        &self.source
    }

    /// The source, given back.
    #[must_use]
    pub fn into_source(self) -> S {
        self.source
    }

    /// The IFD the array `array` is read from, or `None` for a name that is
    /// no array here.
    #[must_use]
    pub fn ifd(&self, array: &str) -> Option<&Ifd> {
        let image = self.image(array)?;
        self.tiff.ifds().get(image.ifd)
    }

    fn image(&self, array: &str) -> Option<&ImageArray> {
        self.images.get(self.image_position(array)?)
    }

    /// Where the image named `array` sits in `images`, and its array in the
    /// group's. Found by the `n` its name spells, which the images hold in
    /// increasing order, rather than by comparing every name: a file holds
    /// up to [`MAX_IFDS`](crate::MAX_IFDS) images, and a listing asks for
    /// each one's many times (#2495).
    fn image_position(&self, array: &str) -> Option<usize> {
        let n = image_number(array)?;
        self.images
            .binary_search_by_key(&n, |i| image_number(&i.name).unwrap_or(usize::MAX))
            .ok()
    }

    /// Mask the cells of `values`, a region read band by band, that the
    /// image's internal mask or alpha sample hides (see
    /// [Masks](GeoTiffArrays#masks)).
    fn mask_cells(
        &self,
        image: &ImageArray,
        values: &mut [Option<f64>],
        bands: &Range<u64>,
        rows: &Range<u64>,
        columns: &Range<u64>,
        per_band: usize,
    ) -> Result<(), FieldglassError>
    where
        S: ByteSource,
    {
        if let Some(alpha) = image.alpha() {
            let ifd = self
                .tiff
                .ifds()
                .get(image.ifd)
                .ok_or_else(|| Self::no_such_array(&image.name))?;
            let region = [
                u64::from(alpha)..u64::from(alpha) + 1,
                rows.clone(),
                columns.clone(),
            ];
            let opaque: Vec<bool> = to_values(ifd.read_region(&self.source, &region)?)
                .into_iter()
                .map(|v| v != Some(0.0))
                .collect();
            for chunk in values.chunks_mut(per_band) {
                for (cell, &opaque) in chunk.iter_mut().zip(&opaque) {
                    if !opaque {
                        *cell = None;
                    }
                }
            }
        }
        let Some(mask) = image.mask.and_then(|i| self.tiff.ifds().get(i)) else {
            return Ok(());
        };
        let per_sample = mask.samples_per_pixel() > 1;
        let mut shared: Option<Vec<bool>> = None;
        for (band, chunk) in (bands.start..bands.end).zip(values.chunks_mut(per_band)) {
            let sample = image.sample(band).map_or(band, u64::from);
            let own;
            let valid = if per_sample {
                own = crate::mask::valid_cells(mask, &self.source, sample, rows, columns)?;
                &own
            } else {
                if shared.is_none() {
                    shared = Some(crate::mask::valid_cells(
                        mask,
                        &self.source,
                        0,
                        rows,
                        columns,
                    )?);
                }
                shared.as_ref().map_or(&[][..], Vec::as_slice)
            };
            for (cell, &valid) in chunk.iter_mut().zip(valid) {
                if !valid {
                    *cell = None;
                }
            }
        }
        Ok(())
    }

    /// An array the caller named and the file does not hold: the caller's
    /// request, not damage (#2697).
    fn no_such_array(array: &str) -> FieldglassError {
        FieldglassError::no_such_array(array)
    }
}

/// A read of `array`, which `arrays` does not list: an image it left out is
/// refused as [`LeftOut::refusal`](fieldglass_core::array::LeftOut::refusal)
/// says, and any other name is the caller's request (#2697).
fn absent(arrays: &dyn ArraySource, array: &str) -> FieldglassError {
    arrays
        .left_out()
        .into_iter()
        .find(|l| l.name == array)
        .map_or_else(
            || GeoTiffArrays::<()>::no_such_array(array),
            |left_out| left_out.refusal(),
        )
}

/// The no-data attributes: `_FillValue`, the value an unwritten block reads
/// as, and `missing_value`, the other value GDAL's mask hides when an integer
/// band's no-data has a fraction (see [`Ifd::nodata`]). `CfUnpacking` masks
/// every value of both.
fn fill_attributes(ifd: &Ifd) -> Vec<Attribute> {
    let Some((fill, truncated)) = ifd.nodata_both() else {
        return Vec::new();
    };
    let mut attributes = vec![Attribute::number("_FillValue", fill.to_f64())];
    if let Some(truncated) = truncated {
        attributes.push(Attribute::numbers(
            "missing_value",
            vec![truncated.to_f64()],
        ));
    }
    attributes
}

/// The bands `GDAL_METADATA` says something of, ascending, each with what it
/// says: the samples its map names that are on the `band` axis, numbered as
/// bands. As many as the map holds, not as many as the image has bands.
fn described_bands<'a>(ifd: &'a Ifd, image: &ImageArray) -> Vec<(u64, &'a BandMetadata)> {
    ifd.band_metadata
        .range(..image.samples)
        .filter(|&(sample, _)| image.alphas.binary_search(sample).is_err())
        .map(|(&sample, meta)| {
            // The alpha samples below this one are off the axis.
            let below = image.alphas.partition_point(|&alpha| alpha < sample);
            (u64::from(sample) - below as u64, meta)
        })
        .collect()
}

/// The CF attributes one band's values are unpacked by: the image's `fill`
/// ([`fill_attributes`]), then the band's scale and offset from `meta`.
fn band_attributes(fill: &[Attribute], meta: &BandMetadata) -> Vec<Attribute> {
    let mut attributes = fill.to_vec();
    attributes.push(Attribute::number(
        "scale_factor",
        meta.scale().unwrap_or(1.0),
    ));
    attributes.push(Attribute::number(
        "add_offset",
        meta.offset().unwrap_or(0.0),
    ));
    attributes
}

/// The samples that are alpha: those whose `ExtraSamples` (338) entry is 1
/// (associated alpha) or 2 (unassociated), the entries naming the last
/// samples of the pixel, in ascending order. None when every sample would
/// be, so an image always has a band.
fn alpha_samples(ifd: &Ifd) -> Vec<u16> {
    let samples = ifd.samples_per_pixel();
    let extra = ifd.extra_samples();
    let first = samples.saturating_sub(u16::try_from(extra.len()).unwrap_or(u16::MAX));
    let alphas: Vec<u16> = extra
        .iter()
        .zip(first..samples)
        .filter(|&(&kind, _)| matches!(kind, 1 | 2))
        .map(|(_, sample)| sample)
        .collect();
    if alphas.len() < usize::from(samples) {
        alphas
    } else {
        Vec::new()
    }
}

/// The array's own attributes: what every band shares. `described` are the
/// bands `GDAL_METADATA` says something of ([`described_bands`]), of the
/// `band_count` the image has; each other band says nothing, so stands in
/// as one empty entry (the outcome of each check below depends on which
/// values the bands hold, not on how many hold each or in what order).
fn array_attributes(
    ifd: &Ifd,
    described: &[(u64, &BandMetadata)],
    band_count: u64,
) -> Vec<Attribute> {
    let mut attributes = Vec::new();
    attributes.extend(fill_attributes(ifd));
    let mut bands: Vec<&BandMetadata> = described.iter().map(|&(_, meta)| meta).collect();
    if (described.len() as u64) < band_count {
        bands.push(&crate::gdal_metadata::EMPTY);
    }
    // A number every band has alike, compared by its bits, when some band
    // states it at all.
    let number = |of: fn(&BandMetadata) -> Option<f64>, absent: f64| {
        bands.iter().any(|b| of(b).is_some()).then_some(())?;
        let first = of(bands.first()?).unwrap_or(absent);
        bands
            .iter()
            .all(|b| of(b).unwrap_or(absent).to_bits() == first.to_bits())
            .then_some(first)
    };
    // Text every band has alike, when it is not empty.
    let text = |of: fn(&BandMetadata) -> Option<&str>| {
        let first = of(bands.first()?).filter(|t| !t.is_empty())?;
        bands
            .iter()
            .all(|b| of(b) == Some(first))
            .then(|| first.to_owned())
    };
    if let Some(scale) = number(BandMetadata::scale, 1.0) {
        attributes.push(Attribute::number("scale_factor", scale));
    }
    if let Some(offset) = number(BandMetadata::offset, 0.0) {
        attributes.push(Attribute::number("add_offset", offset));
    }
    if let Some(units) = text(BandMetadata::units) {
        attributes.push(Attribute::text("units", units));
    }
    if let Some(name) = text(BandMetadata::description) {
        attributes.push(Attribute::text("long_name", name));
    }
    attributes
}

/// What tells apart two images whose placement this crate declines (#962):
/// their size and every GeoTIFF tag, each written out field by field so the
/// fingerprint stays the same from one version to the next.
fn declined_fingerprint(ifd: &Ifd) -> GridFingerprint {
    let geo = ifd.geo();
    let mut bytes = Vec::new();
    bytes.extend_from_slice(&ifd.width().to_le_bytes());
    bytes.extend_from_slice(&ifd.height().to_le_bytes());
    let mut doubles = |tag: u16, values: Option<&[f64]>| {
        bytes.extend_from_slice(&tag.to_le_bytes());
        match values {
            None => bytes.push(0),
            Some(values) => {
                bytes.push(1);
                bytes.extend_from_slice(&(values.len() as u64).to_le_bytes());
                for v in values {
                    bytes.extend_from_slice(&v.to_bits().to_le_bytes());
                }
            }
        }
    };
    doubles(crate::tag::MODEL_PIXEL_SCALE, geo.model_pixel_scale());
    doubles(crate::tag::MODEL_TIEPOINT, geo.model_tiepoint());
    doubles(crate::tag::MODEL_TRANSFORMATION, geo.model_transformation());
    doubles(crate::tag::GEO_DOUBLE_PARAMS, geo.double_params());
    bytes.extend_from_slice(&crate::tag::GEO_KEY_DIRECTORY.to_le_bytes());
    match geo.key_directory() {
        None => bytes.push(0),
        Some(keys) => {
            bytes.push(1);
            bytes.extend_from_slice(&(keys.len() as u64).to_le_bytes());
            for k in keys {
                bytes.extend_from_slice(&k.to_le_bytes());
            }
        }
    }
    bytes.extend_from_slice(&crate::tag::GEO_ASCII_PARAMS.to_le_bytes());
    match geo.ascii_params_bytes.as_deref() {
        None => bytes.push(0),
        Some(text) => {
            bytes.push(1);
            bytes.extend_from_slice(&(text.len() as u64).to_le_bytes());
            bytes.extend_from_slice(text);
        }
    }
    GridFingerprint::of(&bytes)
}

/// The samples' type as the array model names it.
fn element_type(ifd: &Ifd) -> ElementType {
    match ifd.sample_type() {
        Some(SampleType::U8) => ElementType::Uint(8),
        Some(SampleType::U16) => ElementType::Uint(16),
        Some(SampleType::U32) => ElementType::Uint(32),
        Some(SampleType::U64) => ElementType::Uint(64),
        Some(SampleType::I8) => ElementType::Int(8),
        Some(SampleType::I16) => ElementType::Int(16),
        Some(SampleType::I32) => ElementType::Int(32),
        Some(SampleType::I64) => ElementType::Int(64),
        Some(SampleType::F32) => ElementType::Float(32),
        Some(SampleType::F64) => ElementType::Float(64),
        Some(SampleType::F16) => ElementType::Float(16),
        None => ElementType::Other(ifd.sample_words()),
    }
}

/// The strips or tiles as the array's chunks: one band of them for a planar
/// image, every band for a chunky one.
fn chunk_grid(ifd: &Ifd, shape: [u64; 3]) -> Option<ChunkGrid> {
    let per_pixel = if ifd.planar_configuration() == 2 {
        1
    } else {
        shape[0]
    };
    let (rows, columns) = match ifd.blocks().layout() {
        BlockLayout::Strips { rows_per_strip } => (rows_per_strip, ifd.width()),
        BlockLayout::Tiles { width, length } => (length, width),
    };
    ChunkGrid::new(shape.to_vec(), vec![per_pixel, rows, columns]).ok()
}

impl<S: ByteSource> GeoTiffArrays<S> {
    /// [`read_region`](ArraySource::read_region), with each sample that is
    /// `exact`, a 64-bit integer band's no-data, masked as it is stored,
    /// before it is widened to `f64` (#2772), when it is given.
    fn read_samples(
        &self,
        array: &str,
        region: &[Range<u64>],
        exact: Option<SampleValue>,
    ) -> Result<Vec<Option<f64>>, FieldglassError> {
        let to_values = |samples: Samples| masked_values(samples, exact);
        let image = self.image(array).ok_or_else(|| absent(self, array))?;
        // Before the band axis is read off it below (#2748).
        fieldglass_core::array::check_region_runs_forward(region)?;
        let ifd = self
            .tiff
            .ifds()
            .get(image.ifd)
            .ok_or_else(|| Self::no_such_array(array))?;
        if image.alpha().is_none() {
            return Ok(to_values(ifd.read_region(&self.source, region)?));
        }
        // Alpha samples are off the `band` axis: read the samples the
        // bands asked for span, then keep only those bands.
        let [bands, rows, columns] = region else {
            // `Ifd::read_region` gives the error for a region of another rank.
            return Ok(to_values(ifd.read_region(&self.source, region)?));
        };
        let count = image.band_count();
        if bands.end > count {
            return Err(ArrayError::PointOutOfRange {
                axis: 0,
                index: bands.end,
                extent: count,
            }
            .into());
        }
        // An empty range holds no band, as it does on an image without
        // alpha. One that runs backward was refused above.
        if bands.start >= bands.end {
            return Ok(Vec::new());
        }
        let (Some(first), Some(last)) = (image.sample(bands.start), image.sample(bands.end - 1))
        else {
            return Ok(Vec::new());
        };
        let span = u64::from(first)..u64::from(last) + 1;
        let values = to_values(
            ifd.read_region(&self.source, &[span.clone(), rows.clone(), columns.clone()])?,
        );
        let per_band = values.len() / (span.end - span.start) as usize;
        // The bands are the samples of the span that are not alpha, and
        // `alphas` ascends, so each sample is looked up in it, not searched
        // for (#2507).
        Ok(values
            .chunks(per_band.max(1))
            .zip(span)
            .filter(|&(_, sample)| {
                u16::try_from(sample).is_ok_and(|s| image.alphas.binary_search(&s).is_err())
            })
            .flat_map(|(chunk, _)| chunk.iter().copied())
            .collect())
    }
}

/// [`to_values`], with each sample equal to `exact` missing: a 64-bit
/// integer band's no-data, compared as the integer stored, where two past
/// 2^53 may widen to one `f64` (#2772). GDAL's mask band compares an
/// `Int64` or `UInt64` band's no-data as that integer too
/// (`GDALNoDataMaskBand`). Any other type, or no `exact`, is read as
/// `to_values` reads it.
fn masked_values(samples: Samples, exact: Option<SampleValue>) -> Vec<Option<f64>> {
    #[expect(
        clippy::cast_precision_loss,
        reason = "64-bit integers read as doubles"
    )]
    match (samples, exact) {
        (Samples::I64(v), Some(SampleValue::I64(nodata))) => v
            .into_iter()
            .map(|x| (x != nodata).then_some(x as f64))
            .collect(),
        (Samples::U64(v), Some(SampleValue::U64(nodata))) => v
            .into_iter()
            .map(|x| (x != nodata).then_some(x as f64))
            .collect(),
        (samples, _) => to_values(samples),
    }
}

/// Samples as the seam's values: each `Some`, as a double.
fn to_values(samples: Samples) -> Vec<Option<f64>> {
    #[expect(
        clippy::cast_precision_loss,
        reason = "64-bit integers read as doubles"
    )]
    match samples {
        Samples::U8(v) => v.into_iter().map(|x| Some(f64::from(x))).collect(),
        Samples::U16(v) => v.into_iter().map(|x| Some(f64::from(x))).collect(),
        Samples::U32(v) => v.into_iter().map(|x| Some(f64::from(x))).collect(),
        Samples::U64(v) => v.into_iter().map(|x| Some(x as f64)).collect(),
        Samples::I8(v) => v.into_iter().map(|x| Some(f64::from(x))).collect(),
        Samples::I16(v) => v.into_iter().map(|x| Some(f64::from(x))).collect(),
        Samples::I32(v) => v.into_iter().map(|x| Some(f64::from(x))).collect(),
        Samples::I64(v) => v.into_iter().map(|x| Some(x as f64)).collect(),
        Samples::F32(v) | Samples::F16(v) => v.into_iter().map(|x| Some(f64::from(x))).collect(),
        Samples::F64(v) => v.into_iter().map(Some).collect(),
    }
}

impl<S: ByteSource> ArraySource for GeoTiffArrays<S> {
    fn group(&self) -> &Group {
        &self.group
    }

    /// The image's array, found as its image is: each image's array sits at
    /// its image's position in the group.
    fn array(&self, name: &str) -> Option<&fieldglass_core::ArrayDescription> {
        self.group
            .arrays
            .get(self.image_position(name)?)
            .filter(|a| a.name == name)
    }

    /// The image's samples over `region`, `(band, y, x)`, as stored: no
    /// no-data, mask, scale or offset applied. Every value is `Some`.
    fn read_region(
        &self,
        array: &str,
        region: &[Range<u64>],
    ) -> Result<Vec<Option<f64>>, FieldglassError> {
        self.read_samples(array, region, None)
    }

    /// Each band's values with that band's own rule. On an `Int64` or
    /// `UInt64` image the no-data value is compared with each sample as the
    /// integer stored, before it is widened to `f64`, and the rule is then
    /// applied without it (#2772): in `f64`, `i64::MAX` and the value below
    /// it are one number, so the rule alone would mask both. The rule
    /// [`unpacking`](ArraySource::unpacking) gives still holds the no-data
    /// value, compared in `f64`.
    fn read_region_physical(
        &self,
        array: &str,
        region: &[Range<u64>],
    ) -> Result<Vec<Option<f64>>, FieldglassError> {
        let image = self.image(array).ok_or_else(|| absent(self, array))?;
        let exact = self
            .tiff
            .ifds()
            .get(image.ifd)
            .and_then(Ifd::nodata)
            .filter(|v| matches!(v, SampleValue::I64(_) | SampleValue::U64(_)));
        let mut values = self.read_samples(array, region, exact)?;
        // `read_region` checked the region: three ranges, inside the image.
        let (Some(bands), Some(rows), Some(columns)) =
            (region.first(), region.get(1), region.get(2))
        else {
            return Ok(values);
        };
        let per_band = usize::try_from((rows.end - rows.start) * (columns.end - columns.start))
            .unwrap_or(usize::MAX)
            .max(1);
        for (band, chunk) in (bands.start..bands.end).zip(values.chunks_mut(per_band)) {
            let rule = image.band_rule(band);
            // The no-data value is masked above, and is the rule's only
            // sentinel (`fill_attributes`).
            let exact_rule = exact.map(|_| rule.clone().without_sentinels());
            let rule = exact_rule.as_ref().unwrap_or(rule);
            for cell in chunk {
                *cell = cell.and_then(|v| rule.value(v));
            }
        }
        self.mask_cells(image, &mut values, bands, rows, columns, per_band)?;
        Ok(values)
    }

    /// [`Tiff::problems`](crate::Tiff::problems) as findings, each with the
    /// rule its check enforces, at most
    /// [`FINDINGS_PER_RULE`](fieldglass_core::FINDINGS_PER_RULE) of a rule's
    /// refusals and as many of its other problems (ADR-0022). The problems the
    /// reader did not keep
    /// ([`Tiff::problems_not_kept`](crate::Tiff::problems_not_kept)) are
    /// counted on the last finding of their rule whose problem had the same
    /// [`Action`](crate::Action), or on the last of the rule when none did.
    /// Built from the problems when asked; nothing is kept for them.
    fn findings(&self) -> Vec<fieldglass_core::Finding> {
        // One finding per problem, in order: the reader keeps no more of a
        // rule than `listed` lists.
        let problems = self.tiff.problems();
        let mut out = fieldglass_core::listed(
            problems,
            |p| (p.rule(), p.action().reader_action()),
            crate::Problem::finding,
        );
        // The placement below indexes `out` by a position in `problems`,
        // which holds only because `Kept` caps by the key `listed` caps by.
        debug_assert_eq!(out.len(), problems.len());
        for rule in crate::RULES {
            for (action, more) in self.tiff.not_kept_by_action(rule) {
                let of_rule = |f: &fieldglass_core::Finding| std::ptr::eq(f.rule(), *rule);
                // By the problem's action, not the finding's: an ignored tag
                // and a chain's end are both `ignored`.
                let at = problems
                    .iter()
                    .rposition(|p| std::ptr::eq(p.rule(), *rule) && p.action() == action)
                    .or_else(|| out.iter().rposition(of_rule));
                if let Some(at) = at {
                    out[at] = out[at].clone().with_unlisted(out[at].unlisted() + more);
                }
            }
        }
        out
    }

    /// What the end of the IFD chain cost, when it ended at an IFD this
    /// reader did not read (#2416): that IFD, named `IFD <n>` by the index it
    /// would have had in [`Tiff::ifds`], since whether it held an image, an
    /// overview or a mask is not known. Its reason is the problem that ended
    /// the chain, and says that it and any IFDs after it are not read, so
    /// how many there are is not known; the file does not say,
    /// so no entry is made up for them. The cause is
    /// [`LeftOutCause::UnreadableMetadata`] for a fault of the file's, and
    /// [`LeftOutCause::Unsupported`] at a limit of this reader's (more IFDs
    /// or entries than it reads).
    ///
    /// Empty when the chain ends where the file says it does, and when it
    /// ends at a loop, whose IFD is one already read and listed.
    fn left_out(&self) -> Vec<LeftOut> {
        self.tiff
            .chain_end()
            .map(|end| LeftOut {
                name: format!("IFD {}", end.ifd),
                reason: end.reason.clone(),
                cause: if end.limit {
                    LeftOutCause::Unsupported
                } else {
                    LeftOutCause::UnreadableMetadata
                },
            })
            .into_iter()
            .collect()
    }

    /// The arrays whose pixels a read refuses, each with that refusal: see
    /// [`Ifd::decode_refusal`]. A compression this build doesn't decode is
    /// [`LeftOutCause::UnsupportedCodec`], naming it (#1136), and an image
    /// rather than a data field is [`LeftOutCause::Imagery`], naming its kind
    /// (#2389). An image whose
    /// internal mask this crate can't read (a compression it does not decode,
    /// or a predictor or sample size it does not read) is listed with the
    /// mask's refusal, which every physical read of it gives, and a mask's
    /// compression is named the same way.
    fn undecodable(&self) -> Vec<LeftOut> {
        self.images
            .iter()
            .filter_map(|image| {
                let ifd = self.tiff.ifds().get(image.ifd)?;
                // The IFD that refused, the image's or its mask's, so a codec
                // is named from the one stored in it.
                let mask = || {
                    let mask = self.tiff.ifds().get(image.mask?)?;
                    crate::mask::refusal(mask).map(|refusal| (mask, refusal))
                };
                let (refused, refusal) = ifd
                    .decode_refusal()
                    .map(|refusal| (ifd, refusal))
                    .or_else(mask)?;
                // Imagery first: an image is refused as one whatever its
                // samples are, before they are read. Then the samples' type,
                // unless the refusal is of damage (a sample format no TIFF
                // defines, an empty BitsPerSample), which is no type.
                let cause = if let Some(kind) = crate::decode::refused_as_imagery(refused, &refusal)
                {
                    LeftOutCause::imagery(kind)
                } else if ifd.sample_type().is_none()
                    && !matches!(refusal.kind(), FieldglassError::Parse(_))
                {
                    LeftOutCause::unsupported_dtype(ifd.sample_words())
                } else if let Some(codec) = crate::decode::refused_compression(refused, &refusal) {
                    LeftOutCause::unsupported_codec(codec)
                } else if matches!(refusal.kind(), FieldglassError::Parse(_)) {
                    LeftOutCause::UnreadableMetadata
                } else {
                    LeftOutCause::Unsupported
                };
                Some(LeftOut {
                    name: image.name.clone(),
                    reason: refusal.to_string(),
                    cause,
                })
            })
            .collect()
    }

    /// The image's own placement, on its `(y, x)` axes (see
    /// [the type](GeoTiffArrays#placement)).
    fn stated_placement(
        &self,
        array: &str,
        y_dim: usize,
        x_dim: usize,
    ) -> Option<Result<SlicePlacement, FieldglassError>> {
        if (y_dim, x_dim) != (1, 2) {
            return None;
        }
        let ifd = self.ifd(array)?;
        let geometry = match ifd.grid_geometry() {
            Ok(Some(geometry)) => geometry,
            Ok(None) => return None,
            Err(e) if matches!(e.kind(), FieldglassError::UnsupportedSection(_)) => {
                // Two images this declines are still told apart (#962).
                GridGeometry::Unsupported {
                    label: SOURCE_ONLY.to_owned(),
                    declared: Some(declined_fingerprint(ifd)),
                }
            }
            Err(e) => return Some(Err(e)),
        };
        Some(Ok(SlicePlacement {
            geometry,
            scan: None,
        }))
    }

    /// The rule the bands of `region` share: a band's own for a region of
    /// one band, and `None` when the bands it covers scale or offset
    /// differently, or when it is no region of the array (an empty or
    /// out-of-range band axis).
    fn unpacking(&self, array: &str, region: &[Range<u64>]) -> Option<CfUnpacking> {
        let image = self.image(array)?;
        image.rule(region.first()?.clone()).cloned()
    }
}

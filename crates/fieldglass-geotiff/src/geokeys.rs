//! The GeoKey directory: GeoTIFF's keys, each a short, doubles or text
//! (OGC 19-008r4 section 7.1).
//!
//! `GeoKeyDirectoryTag` (34735) is a header of four shorts (the directory's
//! version, the key revision, its minor revision and the number of keys) and
//! then four shorts per key: its id, where its value is, how many values, and
//! the value itself or an index. A key whose location is 0 holds one short in
//! the entry. Location 34736 points into `GeoDoubleParamsTag`, 34737 into
//! `GeoAsciiParamsTag`, and 34735 back into the directory itself.

use fieldglass_core::FieldglassError;
use fieldglass_core::error::counted;

use crate::ifd::GeoTags;
use crate::tag;

/// A GeoKey's value.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum GeoKeyValue {
    /// One short, stored in the key's own entry (location 0).
    Short(u16),
    /// Shorts stored in the directory itself (location 34735).
    Shorts(Vec<u16>),
    /// Doubles from `GeoDoubleParamsTag` (location 34736).
    Doubles(Vec<f64>),
    /// Text from `GeoAsciiParamsTag` (location 34737), without the `|` that
    /// ends it.
    Ascii(String),
}

/// One GeoKey: its id and its value.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct GeoKey {
    id: u16,
    value: GeoKeyValue,
}

impl GeoKey {
    /// The key's id, such as 1024 (`GTModelTypeGeoKey`) or 3072
    /// (`ProjectedCRSGeoKey`).
    #[must_use]
    pub fn id(&self) -> u16 {
        self.id
    }

    /// The key's value.
    #[must_use]
    pub fn value(&self) -> &GeoKeyValue {
        &self.value
    }
}

/// An IFD's GeoKey directory, read: see [`Ifd::geo_keys`](crate::Ifd::geo_keys).
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct GeoKeys {
    version: [u16; 3],
    keys: Vec<GeoKey>,
}

impl GeoKeys {
    /// The directory's version, key revision and minor revision: `[1, 1, 0]`
    /// for GeoTIFF 1.0 and `[1, 1, 1]` for GeoTIFF 1.1.
    #[must_use]
    pub fn version(&self) -> [u16; 3] {
        self.version
    }

    /// Every key, in the order the directory lists them.
    #[must_use]
    pub fn keys(&self) -> &[GeoKey] {
        &self.keys
    }

    /// The value of the key with this id, if the directory has it.
    #[must_use]
    pub fn get(&self, id: u16) -> Option<&GeoKeyValue> {
        self.keys.iter().find(|k| k.id == id).map(|k| &k.value)
    }

    /// A key that has to be one short, or `None` when absent.
    pub(crate) fn short(&self, id: u16) -> Result<Option<u16>, FieldglassError> {
        match self.get(id) {
            None => Ok(None),
            Some(GeoKeyValue::Short(v)) => Ok(Some(*v)),
            Some(GeoKeyValue::Shorts(v)) if v.len() == 1 => Ok(Some(v[0])),
            Some(_) => Err(malformed(format!("{} is not one short", key_name(id)))),
        }
    }

    /// A key that has to be one double, or `None` when absent.
    pub(crate) fn double(&self, id: u16) -> Result<Option<f64>, FieldglassError> {
        match self.get(id) {
            None => Ok(None),
            Some(GeoKeyValue::Doubles(v)) if v.len() == 1 => Ok(Some(v[0])),
            Some(_) => Err(malformed(format!("{} is not one double", key_name(id)))),
        }
    }
}

/// The location of a key's value, by the tag that holds it.
const IN_ENTRY: u16 = 0;

/// Read the directory, or `None` when the IFD has none.
///
/// # Errors
///
/// [`FieldglassError::UnsupportedSection`] for a directory version above
/// 1, which is the only one GeoTIFF defines and would change only if the
/// directory's structure did. [`FieldglassError::Parse`] for one that is
/// damaged: of version 0, shorter than its header or than the keys it counts, a key
/// stored twice (keys out of ascending order are read, as libgeotiff reads
/// them, and listed in [`Tiff::problems`](crate::Tiff::problems)), a value stored as more than one short in its entry, a
/// value that runs past the tag it is in or is in a tag the IFD lacks or
/// that holds no GeoKey values.
pub(crate) fn read(geo: &GeoTags) -> Result<Option<GeoKeys>, FieldglassError> {
    let Some(dir) = geo.key_directory() else {
        return Ok(None);
    };
    let Some(&[version, revision, minor, count]) = dir.first_chunk::<4>() else {
        return Err(malformed(format!(
            "the GeoKey directory holds {}, fewer than its four-value header",
            counted(dir.len(), "value")
        )));
    };
    // GeoTIFF 1.1 (OGC 19-008r4): KeyDirectoryVersion is 1, and would
    // change only if the directory's structure did. Version 0 is no version,
    // so the directory is damaged; one above 1 may be a newer one (#2260).
    if version == 0 {
        return Err(malformed(
            "the GeoKey directory is version 0, which is no version of it; GeoTIFF \
             defines version 1"
                .to_string(),
        ));
    }
    if version != 1 {
        return Err(FieldglassError::UnsupportedSection(format!(
            "GeoTIFF: the GeoKey directory is version {version}, and only version 1 is read"
        )));
    }
    let entries = &dir[4..];
    let count = usize::from(count);
    if entries.len() / 4 < count {
        return Err(malformed(format!(
            "the GeoKey directory counts {} and holds {}",
            counted(count, "key"),
            entries.len() / 4
        )));
    }
    let entries = &entries.as_chunks::<4>().0[..count];
    // GeoTIFF asks for the keys in ascending order; libgeotiff reads them in
    // any order, and so does this (the parser lists the IFD's problem). A key stored twice is found by sorting a
    // copy of the ids, so 65 535 keys cost a sort, not a quadratic scan.
    let mut ids: Vec<u16> = entries.iter().map(|e| e[0]).collect();
    ids.sort_unstable();
    if let Some(pair) = ids.windows(2).find(|pair| pair[0] == pair[1]) {
        return Err(malformed(format!("{} is stored twice", key_name(pair[0]))));
    }
    let mut keys: Vec<GeoKey> = Vec::with_capacity(count);
    for &[id, location, n, offset] in entries {
        let (n, at) = (usize::from(n), usize::from(offset));
        let past = |what: &str, len: usize| {
            malformed(format!(
                "{} runs past the end of {what}: values {at} to {} of {len}",
                key_name(id),
                at + n
            ))
        };
        let missing = |what: &str| {
            malformed(format!(
                "{} is in {what}, which the IFD does not have",
                key_name(id)
            ))
        };
        let value = match location {
            IN_ENTRY if n == 1 => GeoKeyValue::Short(offset),
            IN_ENTRY => {
                return Err(malformed(format!(
                    "{} states {n} values in its own entry, which holds one",
                    key_name(id)
                )));
            }
            tag::GEO_KEY_DIRECTORY => GeoKeyValue::Shorts(
                dir.get(at..at + n)
                    .ok_or_else(|| past("the GeoKey directory", dir.len()))?
                    .to_vec(),
            ),
            tag::GEO_DOUBLE_PARAMS => {
                let doubles = geo
                    .double_params()
                    .ok_or_else(|| missing("GeoDoubleParamsTag"))?;
                GeoKeyValue::Doubles(
                    doubles
                        .get(at..at + n)
                        .ok_or_else(|| past("GeoDoubleParamsTag", doubles.len()))?
                        .to_vec(),
                )
            }
            tag::GEO_ASCII_PARAMS => {
                // Sliced by byte, as the offsets count, then decoded: a byte
                // that is not UTF-8 (a Latin-1 citation) becomes U+FFFD in
                // its own value and moves no other key's.
                let bytes = geo
                    .ascii_params_bytes
                    .as_deref()
                    .ok_or_else(|| missing("GeoAsciiParamsTag"))?;
                let value = bytes
                    .get(at..at + n)
                    .ok_or_else(|| past("GeoAsciiParamsTag", bytes.len()))?;
                // Each value ends with a `|`, counted in `n`, which stands in
                // for the NUL a TIFF ASCII value would end with (section
                // 7.1.4). One that lacks it is read as it is.
                let value = value.strip_suffix(b"|").unwrap_or(value);
                GeoKeyValue::Ascii(String::from_utf8_lossy(value).into_owned())
            }
            other => {
                return Err(malformed(format!(
                    "{} is stored in tag {other}, which holds no GeoKey values",
                    key_name(id)
                )));
            }
        };
        keys.push(GeoKey { id, value });
    }
    Ok(Some(GeoKeys {
        version: [version, revision, minor],
        keys,
    }))
}

/// A damaged GeoKey directory or key.
pub(crate) fn malformed(message: String) -> FieldglassError {
    FieldglassError::Parse(format!("GeoTIFF: {message}"))
}

/// A valid GeoTIFF that this crate does not place.
pub(crate) fn unsupported(message: String) -> FieldglassError {
    FieldglassError::UnsupportedSection(format!("GeoTIFF: {message}"))
}

/// The GeoKeys this crate reads, by id (OGC 19-008r4 section 7.4).
pub(crate) mod id {
    pub(crate) const MODEL_TYPE: u16 = 1024;
    pub(crate) const RASTER_TYPE: u16 = 1025;
    pub(crate) const GEODETIC_CRS: u16 = 2048;
    pub(crate) const GEODETIC_DATUM: u16 = 2050;
    pub(crate) const PRIME_MERIDIAN: u16 = 2051;
    pub(crate) const GEOG_LINEAR_UNITS: u16 = 2052;
    pub(crate) const GEOG_LINEAR_UNIT_SIZE: u16 = 2053;
    pub(crate) const GEOG_ANGULAR_UNITS: u16 = 2054;
    pub(crate) const GEOG_ANGULAR_UNIT_SIZE: u16 = 2055;
    pub(crate) const ELLIPSOID: u16 = 2056;
    pub(crate) const SEMI_MAJOR_AXIS: u16 = 2057;
    pub(crate) const SEMI_MINOR_AXIS: u16 = 2058;
    pub(crate) const INV_FLATTENING: u16 = 2059;
    pub(crate) const PRIME_MERIDIAN_LONGITUDE: u16 = 2061;
    pub(crate) const PROJECTED_CRS: u16 = 3072;
    pub(crate) const PROJECTION: u16 = 3074;
    pub(crate) const PROJ_METHOD: u16 = 3075;
    pub(crate) const PROJ_LINEAR_UNITS: u16 = 3076;
    pub(crate) const PROJ_LINEAR_UNIT_SIZE: u16 = 3077;
    pub(crate) const STD_PARALLEL_1: u16 = 3078;
    pub(crate) const STD_PARALLEL_2: u16 = 3079;
    pub(crate) const NAT_ORIGIN_LONG: u16 = 3080;
    pub(crate) const NAT_ORIGIN_LAT: u16 = 3081;
    pub(crate) const FALSE_EASTING: u16 = 3082;
    pub(crate) const FALSE_NORTHING: u16 = 3083;
    pub(crate) const FALSE_ORIGIN_LONG: u16 = 3084;
    pub(crate) const FALSE_ORIGIN_LAT: u16 = 3085;
    pub(crate) const FALSE_ORIGIN_EASTING: u16 = 3086;
    pub(crate) const FALSE_ORIGIN_NORTHING: u16 = 3087;
    pub(crate) const CENTER_LONG: u16 = 3088;
    pub(crate) const CENTER_LAT: u16 = 3089;
    pub(crate) const CENTER_EASTING: u16 = 3090;
    pub(crate) const CENTER_NORTHING: u16 = 3091;
    pub(crate) const SCALE_AT_NAT_ORIGIN: u16 = 3092;
    pub(crate) const SCALE_AT_CENTER: u16 = 3093;
    pub(crate) const STRAIGHT_VERT_POLE_LONG: u16 = 3095;
}

/// A key's name in the GeoTIFF 1.1 standard, for a message, or its number.
pub(crate) fn key_name(id: u16) -> String {
    use id::*;
    let name = match id {
        MODEL_TYPE => "GTModelTypeGeoKey",
        RASTER_TYPE => "GTRasterTypeGeoKey",
        GEODETIC_CRS => "GeodeticCRSGeoKey",
        GEODETIC_DATUM => "GeodeticDatumGeoKey",
        PRIME_MERIDIAN => "PrimeMeridianGeoKey",
        GEOG_LINEAR_UNITS => "GeogLinearUnitsGeoKey",
        GEOG_LINEAR_UNIT_SIZE => "GeogLinearUnitSizeGeoKey",
        GEOG_ANGULAR_UNITS => "GeogAngularUnitsGeoKey",
        GEOG_ANGULAR_UNIT_SIZE => "GeogAngularUnitSizeGeoKey",
        ELLIPSOID => "EllipsoidGeoKey",
        SEMI_MAJOR_AXIS => "EllipsoidSemiMajorAxisGeoKey",
        SEMI_MINOR_AXIS => "EllipsoidSemiMinorAxisGeoKey",
        INV_FLATTENING => "EllipsoidInvFlatteningGeoKey",
        PRIME_MERIDIAN_LONGITUDE => "PrimeMeridianLongitudeGeoKey",
        PROJECTED_CRS => "ProjectedCRSGeoKey",
        PROJECTION => "ProjectionGeoKey",
        PROJ_METHOD => "ProjMethodGeoKey",
        PROJ_LINEAR_UNITS => "ProjLinearUnitsGeoKey",
        PROJ_LINEAR_UNIT_SIZE => "ProjLinearUnitSizeGeoKey",
        STD_PARALLEL_1 => "ProjStdParallel1GeoKey",
        STD_PARALLEL_2 => "ProjStdParallel2GeoKey",
        NAT_ORIGIN_LONG => "ProjNatOriginLongGeoKey",
        NAT_ORIGIN_LAT => "ProjNatOriginLatGeoKey",
        FALSE_EASTING => "ProjFalseEastingGeoKey",
        FALSE_NORTHING => "ProjFalseNorthingGeoKey",
        FALSE_ORIGIN_LONG => "ProjFalseOriginLongGeoKey",
        FALSE_ORIGIN_LAT => "ProjFalseOriginLatGeoKey",
        FALSE_ORIGIN_EASTING => "ProjFalseOriginEastingGeoKey",
        FALSE_ORIGIN_NORTHING => "ProjFalseOriginNorthingGeoKey",
        CENTER_LONG => "ProjCenterLongGeoKey",
        CENTER_LAT => "ProjCenterLatGeoKey",
        CENTER_EASTING => "ProjCenterEastingGeoKey",
        CENTER_NORTHING => "ProjCenterNorthingGeoKey",
        SCALE_AT_NAT_ORIGIN => "ProjScaleAtNatOriginGeoKey",
        SCALE_AT_CENTER => "ProjScaleAtCenterGeoKey",
        STRAIGHT_VERT_POLE_LONG => "ProjStraightVertPoleLongGeoKey",
        other => return format!("GeoKey {other}"),
    };
    name.to_owned()
}

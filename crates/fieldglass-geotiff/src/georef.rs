//! Where an image is on the Earth: the GeoKeys read as a coordinate
//! reference system, the model tags as a raster transform, and the two
//! placed by `fieldglass_core::projection::raster_geometry` (#1979).
//!
//! A CRS is read from an EPSG code in the table generated from the EPSG
//! dataset ([`crate::epsg`]), or from a user-defined CRS's own keys (code
//! 32767). A CRS the table or the keys cannot state, or that the placement
//! does not carry, is refused, naming its EPSG code or its method: never
//! placed approximately. The refusal says whether the file is damaged
//! ([`FieldglassError::Parse`]) or valid and not placed
//! ([`FieldglassError::UnsupportedSection`]).

use fieldglass_core::FieldglassError;
use fieldglass_core::error::counted;
use fieldglass_core::projection::{
    CrsParams, CrsRefusalKind, Earth, GridGeometry, RasterTransform, RasterType, raster_geometry,
};

use crate::epsg::{self, GREENWICH, UnitKind};
use crate::geokeys::{self, GeoKeys, id, key_name, malformed, unsupported};
use crate::ifd::{GeoTags, Ifd};

/// The code GeoTIFF gives a key whose value is user-defined: the rest is
/// stated in other keys.
const USER_DEFINED: u16 = 32767;

/// Degrees in a radian, for `GeogAngularUnitSizeGeoKey`, which is in radians.
const DEGREES_PER_RADIAN: f64 = 180.0 / std::f64::consts::PI;

/// A coordinate reference system read from the GeoKeys: what it is called,
/// and its parameters as core places them.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct GeoCrs {
    label: String,
    params: CrsParams,
}

impl GeoCrs {
    /// What the CRS is, for a person: its EPSG code and name, such as
    /// `EPSG:32633 (WGS 84 / UTM zone 33N)`, or the method of a
    /// user-defined one, such as `a user-defined transverse Mercator CRS`.
    #[must_use]
    pub fn label(&self) -> &str {
        &self.label
    }

    /// The CRS as projection parameters, in the file's model unit. A
    /// method the placement does not carry is [`CrsParams::other`], named.
    #[must_use]
    pub fn params(&self) -> &CrsParams {
        &self.params
    }
}

impl GeoKeys {
    /// Where the raster's integer coordinates fall on a pixel
    /// (`GTRasterTypeGeoKey`). PixelIsArea when the key is absent, undefined
    /// (0) or user-defined (32767), the default of OGC 19-008r4 Annex
    /// B.2.2; GDAL reads both values as PixelIsArea too.
    ///
    /// # Errors
    ///
    /// [`FieldglassError::Parse`] for a value GeoTIFF does not define
    /// (requirement 7.3 defines 0, 1, 2 and 32767), or one not stored as a
    /// short.
    pub fn raster_type(&self) -> Result<RasterType, FieldglassError> {
        match self.short(id::RASTER_TYPE)? {
            None | Some(0 | 1 | USER_DEFINED) => Ok(RasterType::PixelIsArea),
            Some(2) => Ok(RasterType::PixelIsPoint),
            Some(other) => Err(malformed(format!(
                "GTRasterTypeGeoKey is {other}, which GeoTIFF does not define"
            ))),
        }
    }

    /// The coordinate reference system the keys state.
    ///
    /// An EPSG code is looked up in the table generated from the EPSG
    /// dataset (see the [crate docs](crate#coordinate-reference-systems));
    /// its keys for units, when present, are applied over it, as libgeotiff
    /// applies them. A user-defined CRS (32767) is read from its keys, a
    /// missing false easting or northing as 0 and any other missing
    /// parameter refused.
    ///
    /// # Errors
    ///
    /// [`FieldglassError::UnsupportedSection`], naming the code, method or
    /// key, for a valid CRS this crate does not state: an EPSG code the
    /// table does not hold, an undefined, geocentric or user-defined model
    /// type, a
    /// prime meridian other than Greenwich (longitudes are not shifted), a
    /// unit that is not a plain scale, a polar stereographic projection
    /// whose keys do not say which pole, or a user-defined projection
    /// method this crate has no parameters for. [`FieldglassError::Parse`]
    /// for keys that are damaged: a model type GeoTIFF does not define, no
    /// CRS at all, a required key missing or of the wrong form, a
    /// user-defined datum, ellipsoid or prime meridian without the keys
    /// that define it.
    pub fn crs(&self) -> Result<GeoCrs, FieldglassError> {
        let model = match self.short(id::MODEL_TYPE)? {
            Some(1) => Model::Projected,
            Some(2) => Model::Geographic,
            // Requirement 8.1: 0 is undefined, a valid file that does not
            // say what its model space is.
            Some(0) => {
                return Err(unsupported(
                    "the model CRS is undefined (GTModelTypeGeoKey 0)".into(),
                ));
            }
            Some(3) => return Err(unsupported("a geocentric model space is not placed".into())),
            Some(USER_DEFINED) => {
                return Err(unsupported(
                    "a user-defined model type (GTModelTypeGeoKey 32767) is not placed".into(),
                ));
            }
            Some(other) => {
                return Err(malformed(format!(
                    "GTModelTypeGeoKey is {other}, which GeoTIFF does not define"
                )));
            }
            // No model type: what the other keys state, as libgeotiff reads it.
            None if self.get(id::PROJECTED_CRS).is_some() => Model::Projected,
            None if self.get(id::GEODETIC_CRS).is_some() => Model::Geographic,
            None => {
                return Err(malformed(
                    "the GeoKeys state no model type and no CRS".into(),
                ));
            }
        };
        match model {
            Model::Geographic => {
                let base = self.geographic()?;
                Ok(GeoCrs {
                    label: base.label,
                    params: CrsParams::geographic(base.earth).with_model_unit(base.angular_unit),
                })
            }
            Model::Projected => self.projected(),
        }
    }

    /// The geographic CRS: the model's own for a geographic raster, a
    /// projected CRS's base for a projected one.
    fn geographic(&self) -> Result<Geographic, FieldglassError> {
        let angular_override = self.angular_unit()?;
        let base = match self.short(id::GEODETIC_CRS)? {
            Some(code) if code != USER_DEFINED => {
                let crs = epsg::geographic_crs(code).ok_or_else(|| {
                    unsupported(format!(
                        "EPSG:{code}, the geographic CRS, is not in Fieldglass's EPSG table, \
                         so the image is not placed"
                    ))
                })?;
                let datum = epsg::datum(crs.datum).expect("the table's own datum");
                check_prime_meridian_code(datum.prime_meridian)?;
                let ellipsoid =
                    epsg::ellipsoid(datum.ellipsoid).expect("the table's own ellipsoid");
                Geographic {
                    label: epsg_label(code, crs.name, crs.deprecated),
                    earth: ellipsoid.earth(),
                    angular_unit: epsg::unit(crs.angular_unit)
                        .expect("the table's own unit")
                        .size,
                }
            }
            _ => self.user_geographic()?,
        };
        self.check_prime_meridian_keys()?;
        Ok(Geographic {
            angular_unit: angular_override.unwrap_or(base.angular_unit),
            ..base
        })
    }

    /// A user-defined geographic CRS: a datum by code, or an ellipsoid by
    /// code or by its axes.
    fn user_geographic(&self) -> Result<Geographic, FieldglassError> {
        let mut figure: Option<(Earth, String)> = None;
        match self.short(id::GEODETIC_DATUM)? {
            Some(code) if code != USER_DEFINED => {
                let datum = epsg::datum(code).ok_or_else(|| {
                    unsupported(format!(
                        "the geodetic datum EPSG:{code} is not in Fieldglass's EPSG table, so \
                         the image is not placed"
                    ))
                })?;
                check_prime_meridian_code(datum.prime_meridian)?;
                let e = epsg::ellipsoid(datum.ellipsoid).expect("the table's own ellipsoid");
                figure = Some((e.earth(), datum.name.to_owned()));
            }
            _ => {}
        }
        if let Some(code) = self.short(id::ELLIPSOID)?.filter(|&c| c != USER_DEFINED) {
            let e = epsg::ellipsoid(code).ok_or_else(|| {
                unsupported(format!(
                    "the ellipsoid EPSG:{code} is not in Fieldglass's EPSG table, so the \
                     image is not placed"
                ))
            })?;
            figure = Some((e.earth(), e.name.to_owned()));
        }
        // The axes, in the geographic linear unit, state the figure over any
        // code, as libgeotiff reads them. A semi-major axis alone keeps the
        // shape a code gave, and with no code it is no figure.
        let unit = self.linear_unit(id::GEOG_LINEAR_UNITS, id::GEOG_LINEAR_UNIT_SIZE)?;
        if let Some(a) = self.double(id::SEMI_MAJOR_AXIS)? {
            let a = a * unit;
            let stated = if let Some(b) = self.double(id::SEMI_MINOR_AXIS)? {
                Some(Earth::ellipsoid(a, b * unit))
            } else {
                self.double(id::INV_FLATTENING)?
                    .map(|rf| Earth::from_inverse_flattening(a, rf))
            };
            figure = match (stated, figure) {
                // The axes a code already gave: keep the code's name.
                (Some(earth), Some((coded, name))) if earth == coded => Some((coded, name)),
                (Some(earth), _) => Some((earth, describe(earth))),
                (None, Some((earth, name))) if earth.semi_major_m() == a => Some((earth, name)),
                (None, _) => {
                    return Err(malformed(
                        "EllipsoidSemiMajorAxisGeoKey is stated with neither a semi-minor axis \
                         nor an inverse flattening"
                            .into(),
                    ));
                }
            };
        }
        let Some((earth, name)) = figure else {
            return Err(malformed(
                "the user-defined geographic CRS states no datum, ellipsoid or axes".into(),
            ));
        };
        Ok(Geographic {
            label: format!("a user-defined geographic CRS on {name}"),
            earth,
            angular_unit: 1.0,
        })
    }

    /// `GeogAngularUnitsGeoKey`, as degrees per unit, or `None` when absent.
    fn angular_unit(&self) -> Result<Option<f64>, FieldglassError> {
        match self.short(id::GEOG_ANGULAR_UNITS)? {
            None => Ok(None),
            Some(USER_DEFINED) => {
                let radians = self.double(id::GEOG_ANGULAR_UNIT_SIZE)?.ok_or_else(|| {
                    malformed("a user-defined angular unit has no GeogAngularUnitSizeGeoKey".into())
                })?;
                Ok(Some(radians * DEGREES_PER_RADIAN))
            }
            Some(code) => match epsg::unit(code) {
                Some(u) if u.kind == UnitKind::Angle => Ok(Some(u.size)),
                Some(u) => Err(malformed(format!(
                    "GeogAngularUnitsGeoKey names {} (EPSG:{code}), which is not an angle",
                    u.name
                ))),
                None => Err(unsupported(format!(
                    "the angular unit EPSG:{code} is not one Fieldglass converts to degrees, so \
                     the image is not placed"
                ))),
            },
        }
    }

    /// A linear unit key (`GeogLinearUnitsGeoKey` or `ProjLinearUnitsGeoKey`)
    /// as metres per unit: the metre when absent.
    fn linear_unit(&self, key: u16, size_key: u16) -> Result<f64, FieldglassError> {
        match self.short(key)? {
            None => Ok(1.0),
            Some(USER_DEFINED) => self.double(size_key)?.ok_or_else(|| {
                malformed(format!(
                    "a user-defined linear unit has no {}",
                    key_name(size_key)
                ))
            }),
            Some(code) => match epsg::unit(code) {
                Some(u) if u.kind == UnitKind::Length => Ok(u.size),
                Some(u) => Err(malformed(format!(
                    "{} names {} (EPSG:{code}), which is not a length",
                    key_name(key),
                    u.name
                ))),
                None => Err(unsupported(format!(
                    "the linear unit EPSG:{code} is not one Fieldglass converts to metres, so \
                     the image is not placed"
                ))),
            },
        }
    }

    /// `PrimeMeridianGeoKey` and `PrimeMeridianLongitudeGeoKey`. Longitudes
    /// counted from another meridian than Greenwich would have to be
    /// shifted, and `CrsParams` has no prime meridian, so the CRS is
    /// refused rather than drawn that many degrees off (as CF's
    /// `longitude_of_prime_meridian` is, #1978).
    fn check_prime_meridian_keys(&self) -> Result<(), FieldglassError> {
        match self.short(id::PRIME_MERIDIAN)? {
            Some(USER_DEFINED) if self.get(id::PRIME_MERIDIAN_LONGITUDE).is_none() => {
                return Err(malformed(
                    "a user-defined prime meridian has no PrimeMeridianLongitudeGeoKey".into(),
                ));
            }
            Some(USER_DEFINED) | None => {}
            Some(code) => check_prime_meridian_code(code)?,
        }
        if let Some(longitude) = self.double(id::PRIME_MERIDIAN_LONGITUDE)?
            && longitude != 0.0
        {
            return Err(unsupported(format!(
                "the CRS counts longitudes from a prime meridian {longitude} (in its angular \
                 unit) from Greenwich; Fieldglass does not shift them, so the image is not \
                 placed"
            )));
        }
        Ok(())
    }

    /// A projected CRS: by EPSG code, or user-defined from its keys.
    fn projected(&self) -> Result<GeoCrs, FieldglassError> {
        let unit_override = match self.get(id::PROJ_LINEAR_UNITS) {
            Some(_) => Some(self.linear_unit(id::PROJ_LINEAR_UNITS, id::PROJ_LINEAR_UNIT_SIZE)?),
            None => None,
        };
        match self.short(id::PROJECTED_CRS)? {
            Some(code) if code != USER_DEFINED => {
                let crs = epsg::projected_crs(code).ok_or_else(|| {
                    unsupported(format!(
                        "EPSG:{code}, the projected CRS, is not in Fieldglass's EPSG table, so \
                         the image is not placed"
                    ))
                })?;
                let base = epsg::geographic_crs(crs.base).expect("the table's own base");
                let datum = epsg::datum(base.datum).expect("the table's own datum");
                check_prime_meridian_code(datum.prime_meridian)?;
                self.check_prime_meridian_keys()?;
                let earth = epsg::ellipsoid(datum.ellipsoid)
                    .expect("the table's own ellipsoid")
                    .earth();
                let unit = unit_override.unwrap_or_else(|| {
                    epsg::unit(crs.linear_unit)
                        .expect("the table's own unit")
                        .size
                });
                let deprecated = epsg::projected_crs_row(code).is_some_and(|row| row.deprecated);
                Ok(GeoCrs {
                    label: epsg_label(code, &crs.name, deprecated),
                    params: crs.conversion.params(earth, unit).with_model_unit(unit),
                })
            }
            _ => {
                let base = self.geographic()?;
                let unit = unit_override.unwrap_or(1.0);
                let (label, params) = match self.short(id::PROJECTION)? {
                    Some(code) if code != USER_DEFINED => {
                        let conversion = epsg::conversion(code).ok_or_else(|| {
                            unsupported(format!(
                                "the projection EPSG:{code} is not in Fieldglass's EPSG table, \
                                 so the image is not placed"
                            ))
                        })?;
                        (
                            format!(
                                "a user-defined CRS with the projection EPSG:{code} ({})",
                                conversion.name()
                            ),
                            conversion.params(base.earth, unit),
                        )
                    }
                    _ => self.user_projection(base.earth, base.angular_unit)?,
                };
                Ok(GeoCrs {
                    label,
                    params: params.with_model_unit(unit),
                })
            }
        }
    }

    /// A user-defined projection, from `ProjMethodGeoKey` and the parameter
    /// keys, with the false easting and northing in the model unit.
    /// Angles are in the geographic angular unit (OGC 19-008r4 section
    /// 7.5.3), `degrees` degrees each.
    fn user_projection(
        &self,
        earth: Earth,
        degrees: f64,
    ) -> Result<(String, CrsParams), FieldglassError> {
        let method = self
            .short(id::PROJ_METHOD)?
            .ok_or_else(|| malformed("a user-defined projection has no ProjMethodGeoKey".into()))?;
        let name = method_name(method);
        let label = format!("a user-defined {name} CRS");
        // The first of `keys` the file has, or a refusal naming the first.
        // libgeotiff reads the parameters with these same fallbacks.
        let required = |keys: &[u16]| -> Result<f64, FieldglassError> {
            for &key in keys {
                if let Some(v) = self.double(key)? {
                    return Ok(v);
                }
            }
            Err(malformed(format!(
                "the {name} projection has no {}",
                key_name(keys[0])
            )))
        };
        let angle = |keys: &[u16]| required(keys).map(|v| v * degrees);
        let optional = |keys: &[u16]| -> Result<f64, FieldglassError> {
            for &key in keys {
                if let Some(v) = self.double(key)? {
                    return Ok(v);
                }
            }
            Ok(0.0)
        };
        use id::*;
        let false_origin = (
            optional(&[FALSE_EASTING, CENTER_EASTING, FALSE_ORIGIN_EASTING])?,
            optional(&[FALSE_NORTHING, CENTER_NORTHING, FALSE_ORIGIN_NORTHING])?,
        );
        let params = match method {
            // CT_TransverseMercator.
            1 => CrsParams::transverse_mercator(
                earth,
                angle(&[NAT_ORIGIN_LAT, FALSE_ORIGIN_LAT, CENTER_LAT])?,
                angle(&[NAT_ORIGIN_LONG, FALSE_ORIGIN_LONG, CENTER_LONG])?,
                required(&[SCALE_AT_NAT_ORIGIN, SCALE_AT_CENTER])?,
            ),
            // CT_Mercator: variant B by its standard parallel, variant A by
            // its scale on the equator. A latitude of origin off the equator
            // is a form EPSG's Mercator does not have.
            7 => {
                let origin = self.double(NAT_ORIGIN_LAT)?.unwrap_or(0.0);
                if origin != 0.0 {
                    return Err(unsupported(format!(
                        "{label} has its latitude of origin at {origin}, off the equator, \
                         which is not placed"
                    )));
                }
                let lon = angle(&[NAT_ORIGIN_LONG, CENTER_LONG, FALSE_ORIGIN_LONG])?;
                match self.double(STD_PARALLEL_1)? {
                    Some(parallel) => CrsParams::mercator(earth, lon, parallel * degrees),
                    None => CrsParams::mercator_with_scale(
                        earth,
                        lon,
                        required(&[SCALE_AT_NAT_ORIGIN, SCALE_AT_CENTER])?,
                    ),
                }
            }
            // CT_LambertConfConic_2SP, whose false origin GDAL writes as
            // ProjFalseOrigin*.
            8 => {
                let crs = CrsParams::lambert_conformal_conic(
                    earth,
                    (angle(&[STD_PARALLEL_1])?, angle(&[STD_PARALLEL_2])?),
                    angle(&[FALSE_ORIGIN_LAT, NAT_ORIGIN_LAT])?,
                    angle(&[FALSE_ORIGIN_LONG, NAT_ORIGIN_LONG])?,
                );
                let fe = optional(&[FALSE_ORIGIN_EASTING, FALSE_EASTING])?;
                let fn_ = optional(&[FALSE_ORIGIN_NORTHING, FALSE_NORTHING])?;
                return Ok((label, crs.with_false_origin(fe, fn_)));
            }
            // CT_LambertConfConic_1SP.
            9 => CrsParams::lambert_conformal_conic_with_scale(
                earth,
                angle(&[NAT_ORIGIN_LAT, FALSE_ORIGIN_LAT])?,
                angle(&[NAT_ORIGIN_LONG, FALSE_ORIGIN_LONG])?,
                required(&[SCALE_AT_NAT_ORIGIN, SCALE_AT_CENTER])?,
            ),
            // CT_LambertAzimEqualArea.
            10 => CrsParams::lambert_azimuthal_equal_area(
                earth,
                angle(&[CENTER_LAT, NAT_ORIGIN_LAT])?,
                angle(&[CENTER_LONG, NAT_ORIGIN_LONG])?,
            ),
            // CT_PolarStereographic. GDAL writes EPSG's variant A as the
            // pole and the scale there, and variant B as the latitude of
            // true scale in ProjNatOriginLatGeoKey with a scale of 1, so
            // the pole is that latitude's hemisphere. One on the equator
            // names neither pole: GDAL writes PROJ's `+lat_0=-90 +lat_ts=0`
            // that way, and reads it back on the north pole.
            15 => {
                // A pole converted from radians or grads misses ±90 by
                // rounding; it is the pole, as core's constructors snap it.
                let lat = snap_pole(angle(&[NAT_ORIGIN_LAT, CENTER_LAT])?);
                let lon = angle(&[STRAIGHT_VERT_POLE_LONG, NAT_ORIGIN_LONG])?;
                let k = required(&[SCALE_AT_NAT_ORIGIN, SCALE_AT_CENTER])?;
                if lat.abs() == 90.0 {
                    CrsParams::polar_stereographic_with_scale(earth, lat, lon, k)
                } else if lat == 0.0 {
                    return Err(unsupported(format!(
                        "{label} is true to scale on the equator, which does not say which \
                         pole it is centered on, so the image is not placed"
                    )));
                } else if k != 1.0 {
                    return Err(unsupported(format!(
                        "{label} is true to scale at latitude {lat} and also scaled by {k}, \
                         which is not placed"
                    )));
                } else {
                    CrsParams::polar_stereographic(earth, 90.0_f64.copysign(lat), lon, lat)
                }
            }
            _ => CrsParams::other(name),
        };
        Ok((
            label,
            params.with_false_origin(false_origin.0, false_origin.1),
        ))
    }
}

/// How far from ±90 a latitude may be and still be the pole, in degrees:
/// core's `POLE_TOLERANCE_DEG`, which its constructors snap by.
const POLE_TOLERANCE_DEG: f64 = 1e-9;

/// A latitude within [`POLE_TOLERANCE_DEG`] of a pole, as the pole.
fn snap_pole(lat: f64) -> f64 {
    if (lat.abs() - 90.0).abs() <= POLE_TOLERANCE_DEG {
        90.0_f64.copysign(lat)
    } else {
        lat
    }
}

/// Which model space the keys state.
enum Model {
    Projected,
    Geographic,
}

/// A geographic CRS as a projected one is built on it.
struct Geographic {
    label: String,
    earth: Earth,
    /// Degrees in one of its angular unit.
    angular_unit: f64,
}

/// `EPSG:<code> (<name>)`, marked when the dataset deprecates it.
fn epsg_label(code: u16, name: &str, deprecated: bool) -> String {
    if deprecated {
        format!("EPSG:{code} ({name}, deprecated)")
    } else {
        format!("EPSG:{code} ({name})")
    }
}

/// A figure stated by its axes, for a label.
fn describe(earth: Earth) -> String {
    if earth.is_sphere() {
        format!("a sphere of radius {} m", earth.semi_major_m())
    } else {
        format!(
            "an ellipsoid of semi-axes {} m and {} m",
            earth.semi_major_m(),
            earth.semi_minor_m()
        )
    }
}

/// A prime meridian by EPSG code: Greenwich, or a refusal naming it.
fn check_prime_meridian_code(code: u16) -> Result<(), FieldglassError> {
    if code == GREENWICH {
        return Ok(());
    }
    Err(unsupported(match epsg::prime_meridian(code) {
        Some(pm) => format!(
            "the CRS counts longitudes from the {} meridian (EPSG:{code}, {} degrees east of \
             Greenwich); Fieldglass does not shift them, so the image is not placed",
            pm.name, pm.longitude
        ),
        None => format!(
            "the CRS counts longitudes from the prime meridian EPSG:{code}, not Greenwich; \
             Fieldglass does not shift them, so the image is not placed"
        ),
    }))
}

/// A GeoTIFF coordinate transformation code's name (OGC 19-008r4 Annex
/// D.2, and GDAL's 28 for cylindrical equal-area), as a label and a refusal
/// give it.
fn method_name(code: u16) -> String {
    let name = match code {
        1 => "transverse Mercator",
        2 => "transverse Mercator (modified Alaska)",
        3 => "oblique Mercator",
        4 => "oblique Mercator (Laborde)",
        5 => "oblique Mercator (Rosenmund)",
        6 => "oblique Mercator (spherical)",
        7 => "Mercator",
        8 => "Lambert conformal conic (two parallels)",
        9 => "Lambert conformal conic (one parallel)",
        10 => "Lambert azimuthal equal-area",
        11 => "Albers equal-area",
        12 => "azimuthal equidistant",
        13 => "equidistant conic",
        14 => "stereographic",
        15 => "polar stereographic",
        16 => "oblique stereographic",
        17 => "equirectangular",
        18 => "Cassini-Soldner",
        19 => "gnomonic",
        20 => "Miller cylindrical",
        21 => "orthographic",
        22 => "polyconic",
        23 => "Robinson",
        24 => "sinusoidal",
        25 => "Van der Grinten",
        26 => "New Zealand map grid",
        27 => "transverse Mercator (south oriented)",
        28 => "cylindrical equal-area",
        other => return format!("coordinate transformation {other}"),
    };
    name.to_owned()
}

/// Where the pixels sit in model space, from the model tags: the tie point
/// and pixel scale when both are there, else the `ModelTransformation`, as
/// GDAL reads them. `None` when neither is.
fn raster_transform(
    geo: &GeoTags,
    raster_type: RasterType,
) -> Result<Option<RasterTransform>, FieldglassError> {
    let scale = geo.model_pixel_scale();
    let tie = geo.model_tiepoint();
    if let (Some(scale), Some(tie)) = (scale, tie) {
        let (Some(&[sx, sy]), Some(&[i, j, _, x, y, _])) =
            (scale.first_chunk::<2>(), tie.first_chunk::<6>())
        else {
            return Err(malformed(format!(
                "ModelPixelScaleTag holds {} and ModelTiepointTag {}; a placement \
                 needs at least 2 and 6",
                counted(scale.len(), "value"),
                tie.len()
            )));
        };
        // A negative ScaleY is a raster whose rows run north (GeoTIFF 1.1
        // Annex B.6), as core's `from_tie_point` reads it. GDAL, by its own
        // account "contrary to the GeoTIFF specification", reads it as
        // north-up unless `GTIFF_HONOUR_NEGATIVE_SCALEY` is set. A known
        // divergence, recorded in the fixtures' NOTICE.md.
        return Ok(Some(RasterTransform::from_tie_point(
            (i, j),
            (x, y),
            (sx, sy),
            raster_type,
        )));
    }
    if let Some(m) = geo.model_transformation() {
        let m: &[f64; 16] = m.try_into().map_err(|_| {
            malformed(format!(
                "ModelTransformationTag holds {}, not 16",
                counted(m.len(), "value")
            ))
        })?;
        return Ok(Some(RasterTransform::from_model_transformation(
            m,
            raster_type,
        )));
    }
    if tie.is_some() {
        return Err(unsupported(
            "the image is placed by tie points alone (ground control points), which \
             Fieldglass does not place"
                .into(),
        ));
    }
    if scale.is_some() {
        return Err(malformed(
            "ModelPixelScaleTag is stated without a ModelTiepointTag to anchor it".into(),
        ));
    }
    Ok(None)
}

impl Ifd {
    /// The GeoKey directory, read, or `None` when the IFD has none.
    ///
    /// # Errors
    ///
    /// [`FieldglassError::Parse`] for a damaged directory: of version 0,
    /// shorter than it says, a key stored twice (keys out of ascending order
    /// are read, as libgeotiff reads them), or a value that runs past the tag
    /// it is in or is in a tag the IFD does not have.
    /// [`FieldglassError::UnsupportedSection`] for a directory version
    /// above 1. Each is located at this IFD.
    pub fn geo_keys(&self) -> Result<Option<GeoKeys>, FieldglassError> {
        geokeys::read(self.geo()).map_err(|e| self.locate(e))
    }

    /// Where this image is on the Earth: its GeoKeys and model tags placed
    /// as a [`GridGeometry`] whose point `(i, j)` is the center of the pixel
    /// in column `i` and row `j`. `None` when the IFD has no model tags
    /// (no tie point, pixel scale or `ModelTransformation`), so nothing says
    /// where its pixels are, and its GeoKey directory, if it has one, is
    /// readable: a damaged directory or `GTRasterTypeGeoKey` is an error
    /// even then.
    ///
    /// # Errors
    ///
    /// Every refusal names the CRS, by its EPSG code or its method, and
    /// says whether the file is damaged or valid and not placed, located at
    /// this IFD:
    ///
    /// - [`FieldglassError::UnsupportedSection`] for a valid file this
    ///   crate does not place: a CRS [`GeoKeys::crs`] refuses as
    ///   unsupported, a method or form of one the placement does not carry
    ///   (an Albers or other unknown method, an ellipsoidal polar
    ///   stereographic or Lambert cone until #1982), a rotated or sheared
    ///   transform, an image placed by ground control points, or one wider
    ///   or taller than `u32::MAX` pixels.
    /// - [`FieldglassError::Parse`] for a damaged one: a damaged GeoKey
    ///   directory or CRS, model tags without a GeoKey directory, a pixel
    ///   scale without a tie point, model tags that are too short, or
    ///   numbers that describe no grid (a zero pixel size, a latitude past
    ///   a pole, a corner the projection cannot reach).
    pub fn grid_geometry(&self) -> Result<Option<GridGeometry>, FieldglassError> {
        self.place().map_err(|e| self.locate(e))
    }

    fn place(&self) -> Result<Option<GridGeometry>, FieldglassError> {
        let geo = self.geo();
        let keys = geokeys::read(geo)?;
        let raster_type = match &keys {
            Some(k) => k.raster_type()?,
            None => RasterType::PixelIsArea,
        };
        let Some(transform) = raster_transform(geo, raster_type)? else {
            return Ok(None);
        };
        let Some(keys) = keys else {
            return Err(malformed(
                "the model tags place the pixels, and there is no GeoKey directory to say in \
                 what CRS"
                    .into(),
            ));
        };
        let crs = keys.crs()?;
        let (Ok(width), Ok(height)) = (u32::try_from(self.width()), u32::try_from(self.height()))
        else {
            return Err(unsupported(format!(
                "an image of {} x {} pixels is too large to place",
                self.width(),
                self.height()
            )));
        };
        raster_geometry(&crs.params, &transform, width, height)
            .map(Some)
            .map_err(|refusal| {
                let message = format!("{}: {refusal}", crs.label);
                if refusal.kind() == CrsRefusalKind::Invalid {
                    malformed(message)
                } else {
                    unsupported(message)
                }
            })
    }
}

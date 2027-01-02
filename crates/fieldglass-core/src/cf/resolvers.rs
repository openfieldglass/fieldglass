//! Functions that turn a file's projection attributes into projection
//! parameters, and apply CF's scale and offset to stored values.
//!
//! Some grids are regular in a map projection rather than in latitude and
//! longitude, such as a WRF model domain or a GOES satellite image. Their
//! projection is described in attributes, and each function here reads one
//! kind of description into a parameter type that converts into a
//! [`GridGeometry`]. The functions take attributes and coordinate values and
//! return parameters, without touching a file, so each can be tested on its
//! own. A missing or unrecognized parameter returns `None`, and the caller
//! moves on to the next way of placing the grid.
//!
//! # CF geostationary
//!
//! [`resolve_cf_geostationary`] reads a CF `grid_mapping` of type
//! `geostationary`, with 1-D `x` and `y` scan-angle coordinates in radians as
//! GOES imagery has them, into a [`GeostationaryGrid`].
//!
//! # CF projected mappings
//!
//! `cf_projected_crs` reads a CF `lambert_conformal_conic`,
//! `polar_stereographic`, `transverse_mercator`,
//! `lambert_azimuthal_equal_area` or `mercator` mapping as the projection
//! parameters [`raster_geometry`](crate::projection::raster_geometry) places,
//! the one function GeoTIFF's GeoKeys go through as well (#1978).
//!
//! # WRF
//!
//! WRF output doesn't follow CF. Its projection sits in global attributes:
//! `MAP_PROJ` for which projection, and `TRUELAT1`, `TRUELAT2`, `STAND_LON`,
//! `MOAD_CEN_LAT`, `DX` and `DY` for its settings, with the grid's corners
//! taken from the `XLAT` and `XLONG` arrays. [`wrf_map_proj`] reads `MAP_PROJ`
//! as a [`WrfMapProj`], and one function per projection reads the rest:
//! [`resolve_wrf_lambert`], [`resolve_wrf_polar_stereo`],
//! [`resolve_wrf_mercator`] and [`resolve_wrf_latlon`].
//!
//! WRF works on a sphere of radius 6,370,000 m, [`WRF_EARTH_RADIUS_M`], which
//! is neither of the WMO's standard radii. A WRF grid has to be projected on
//! that sphere, or the domain lands a few hundred meters from where it is.
//!
//! # Scale and offset
//!
//! [`cf_scale_offset`] reads an array's `scale_factor` and `add_offset`, and
//! [`apply_scale_offset`] applies them, for coordinate arrays.
//! [`unpack_cf_data`] turns a data plane into physical units by the full CF
//! rule in [`CfUnpacking`], which masks fill values as well.

use crate::array::{Attribute, AttributeValue, CfUnpacking, attribute};
use crate::projection::{CrsParams, Earth, is_oblate_spheroid};

/// A text attribute by name. A number stored under the name is not text.
fn attr<'a>(attrs: &'a [Attribute], name: &str) -> Option<&'a str> {
    attribute(attrs, name).and_then(AttributeValue::text)
}

/// A scalar numeric attribute by name: its first number, which is the scalar
/// these projection parameters always are. Text under the name is not a
/// number, however it reads — CF and WRF both store these as numbers.
fn attr_f64(attrs: &[Attribute], name: &str) -> Option<f64> {
    attribute(attrs, name).and_then(AttributeValue::number)
}

/// First value and the uniform step of a coordinate axis, as `(first, step)`.
/// The step is `(last - first) / (n - 1)`, so the scan direction is baked into
/// its sign exactly like the planar grids' metre spacings. `None` for an axis
/// with fewer than two points (no spacing to interpolate).
fn axis_first_step(coord: &[f64]) -> Option<(f64, f64)> {
    if coord.len() < 2 {
        return None;
    }
    let first = *coord.first()?;
    let last = *coord.last()?;
    Some((first, (last - first) / (coord.len() as f64 - 1.0)))
}

/// A geostationary (space-view) grid resolved from a CF `geostationary`
/// `grid_mapping` plus its 1-D `x`/`y` scan-angle coordinate variables. Mirrors
/// `crate::GeostationaryParams` (which the napi warp reconstructs),
/// minus the dependence on that crate so this stays a leaf module.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GeostationaryGrid {
    /// Columns — the length of the `x` scan-angle axis.
    pub ni: u32,
    /// Rows — the length of the `y` scan-angle axis.
    pub nj: u32,
    /// Earth-center → satellite distance, metres (`perspective_point_height`
    /// is height above the surface, so `+ semi_major_axis`).
    pub h_metres: f64,
    /// Equatorial radius, metres (CF `semi_major_axis`).
    pub r_eq: f64,
    /// Polar radius, metres (CF `semi_minor_axis`).
    pub r_pol: f64,
    /// Sub-satellite longitude, degrees east
    /// (`longitude_of_projection_origin`).
    pub sub_lon_deg: f64,
    /// `true` when the instrument sweeps the x axis (`sweep_angle_axis = "x"`),
    /// as GOES-R does; `false` for the y sweep of the Meteosat convention. The
    /// two orders are not interchangeable — swapping them shears the image.
    pub sweep_x: bool,
    /// Scan angle of the first column's cell center, radians.
    pub x0: f64,
    /// Signed scan-angle step between columns, radians.
    pub dx_rad: f64,
    /// Scan angle of the first row's cell center, radians.
    pub y0: f64,
    /// Signed scan-angle step between rows, radians.
    pub dy_rad: f64,
}

/// Resolve a CF `geostationary` grid mapping. `gm_attrs` are the attributes of
/// the `grid_mapping` variable a data variable points at; `x` / `y` are its
/// decoded coordinate arrays (the caller applies any CF `scale_factor` /
/// `add_offset` first — real GOES stores them as scaled `int16`), and
/// `x_units` / `y_units` their `units` attributes.
///
/// CF (Appendix F) allows the coordinates in either of two units. GOES-R
/// writes scan angles in radians; satpy, pyresample and files converted
/// through PROJ or GDAL write PROJ's `+proj=geos` easting and northing in
/// metres, which are the scan angle times `perspective_point_height`. Metres
/// and kilometres are divided back to radians. Missing units are read as
/// radians only while every value could be one (`|v| <= π`). Any other unit
/// describes no scan angle, and the mapping is declined (#966).
///
/// Returns `None` when the mapping is not geostationary, a required
/// parameter is missing, an axis's units are not an angle or a length, or the
/// parameters describe no camera to place a pixel from: axes that are no body
/// ([`is_oblate_spheroid`]), or a camera that is not above the surface. PROJ
/// refuses both, and a GRIB2 §3.90 stating either is declined the same way
/// (#844).
pub fn resolve_cf_geostationary(
    gm_attrs: &[Attribute],
    x: &[f64],
    x_units: Option<&str>,
    y: &[f64],
    y_units: Option<&str>,
) -> Option<GeostationaryGrid> {
    if attr(gm_attrs, "grid_mapping_name")?.trim() != "geostationary" {
        return None;
    }
    let pph = attr_f64(gm_attrs, "perspective_point_height")?;
    let r_eq = attr_f64(gm_attrs, "semi_major_axis")?;
    let r_pol = attr_f64(gm_attrs, "semi_minor_axis")?;
    if !is_oblate_spheroid(r_eq, r_pol) || !(pph.is_finite() && pph > 0.0) {
        return None;
    }
    let sub_lon_deg = attr_f64(gm_attrs, "longitude_of_projection_origin")?;
    // CF's sweep_angle_axis is "x" for GOES-R, "y" for Meteosat; default to the
    // GOES-R convention when absent (the only geostationary corpus model).
    let sweep_x = attr(gm_attrs, "sweep_angle_axis")
        .map(|s| s.trim() != "y")
        .unwrap_or(true);
    let (x0, dx_rad) = scan_angle_first_step(x, x_units, pph)?;
    let (y0, dy_rad) = scan_angle_first_step(y, y_units, pph)?;
    // A coordinate axis longer than `u32::MAX` is not a grid the projectors can
    // describe; `None` sends it down the non-geostationary path rather than
    // wrapping the count.
    let (ni, nj) = (u32::try_from(x.len()).ok()?, u32::try_from(y.len()).ok()?);
    Some(GeostationaryGrid {
        ni,
        nj,
        h_metres: pph + r_eq,
        r_eq,
        r_pol,
        sub_lon_deg,
        sweep_x,
        x0,
        dx_rad,
        y0,
        dy_rad,
    })
}

/// First scan angle and the signed step of a geostationary coordinate axis,
/// radians, from values in `units` (see [`resolve_cf_geostationary`]). `pph`
/// is `perspective_point_height`, the `h` PROJ's `+proj=geos` scales its
/// angles by.
///
/// CF takes its units from UDUNITS, which matches a symbol exactly (`M` is
/// mega, not metre) and a name in any case, so `Meters` is metres.
fn scan_angle_first_step(values: &[f64], units: Option<&str>, pph: f64) -> Option<(f64, f64)> {
    let per_radian = match units.map(str::trim) {
        Some("rad") => 1.0,
        Some(name)
            if name.eq_ignore_ascii_case("radian") || name.eq_ignore_ascii_case("radians") =>
        {
            1.0
        }
        Some(name) => pph / length_unit_m(name)?,
        None if values.iter().all(|v| v.abs() <= std::f64::consts::PI) => 1.0,
        None => return None,
    };
    let (first, step) = axis_first_step(values)?;
    Some((first / per_radian, step / per_radian))
}

/// One unit of length a CF coordinate states, in metres: the metre and the
/// kilometre, the two a projection coordinate is written in, or `None` for
/// anything else.
///
/// CF takes its units from UDUNITS, which matches a symbol exactly (`M` is
/// mega, not metre) and a name in any case, so `Meters` is metres.
pub(crate) fn length_unit_m(units: &str) -> Option<f64> {
    match units.trim() {
        "m" => Some(1.0),
        "km" => Some(1000.0),
        name => match name.to_ascii_lowercase().as_str() {
            "metre" | "metres" | "meter" | "meters" => Some(1.0),
            "kilometre" | "kilometres" | "kilometer" | "kilometers" => Some(1000.0),
            _ => None,
        },
    }
}

/// The figure of the Earth a CF grid mapping states (CF 1.11 Appendix F), or
/// `None` when it states none.
///
/// `earth_radius` is a sphere. `semi_major_axis` with `semi_minor_axis` or
/// `inverse_flattening` is an ellipsoid, or a sphere when the two axes are
/// equal or the inverse flattening is zero, as CF writes one. Alone, it is
/// the sphere's radius, the form CF prefers for a sphere and the one PROJ
/// reads the same way. A mapping that states none of these is not read as
/// WGS 84 or any other figure: CF leaves the figure unknown then, and a
/// projection placed on a guessed one can be kilometres off.
fn cf_earth(gm: &[Attribute]) -> Option<Earth> {
    if let Some(r) = attr_f64(gm, "earth_radius") {
        return Some(Earth::sphere(r));
    }
    let a = attr_f64(gm, "semi_major_axis")?;
    Some(if let Some(b) = attr_f64(gm, "semi_minor_axis") {
        Earth::ellipsoid(a, b)
    } else if let Some(rf) = attr_f64(gm, "inverse_flattening") {
        Earth::from_inverse_flattening(a, rf)
    } else {
        Earth::sphere(a)
    })
}

/// The CRS of a CF projected `grid_mapping` (CF 1.11 Appendix F), for
/// [`raster_geometry`](crate::projection::raster_geometry) to place, or
/// `None` when the mapping is not one it reads, leaves out a parameter its
/// method requires, states no figure of the Earth (see [`cf_earth`]), or
/// states a `longitude_of_prime_meridian` other than 0.
///
/// Read: `lambert_conformal_conic` (one or two `standard_parallel`s),
/// `polar_stereographic` (`standard_parallel` or
/// `scale_factor_at_projection_origin`, and `longitude_of_projection_origin`
/// or its deprecated name `straight_vertical_longitude_from_pole`),
/// `transverse_mercator`, `lambert_azimuthal_equal_area` and `mercator`
/// (`standard_parallel` or `scale_factor_at_projection_origin`), each with
/// the optional `false_easting` and `false_northing`, which default to 0.
/// CF states the false origin in the unit of the projection coordinates; the
/// caller sets that unit.
pub(crate) fn cf_projected_crs(gm: &[Attribute]) -> Option<CrsParams> {
    let name = attr(gm, "grid_mapping_name")?.trim();
    let num = |key: &str| attr_f64(gm, key);
    // Every longitude in the mapping is counted from this meridian rather
    // than Greenwich. Nothing here shifts them, so a mapping that moves it is
    // left unplaced instead of drawn that many degrees off.
    if attribute(gm, "longitude_of_prime_meridian").is_some()
        && num("longitude_of_prime_meridian") != Some(0.0)
    {
        return None;
    }
    let earth = cf_earth(gm)?;
    let crs = match name {
        "lambert_conformal_conic" => {
            let parallels = match *attribute(gm, "standard_parallel")?.numbers() {
                [one] => (one, one),
                [one, two] => (one, two),
                _ => return None,
            };
            CrsParams::lambert_conformal_conic(
                earth,
                parallels,
                num("latitude_of_projection_origin")?,
                num("longitude_of_central_meridian")?,
            )
        }
        "polar_stereographic" => {
            let origin = num("latitude_of_projection_origin")?;
            let meridian = num("longitude_of_projection_origin")
                .or_else(|| num("straight_vertical_longitude_from_pole"))?;
            match (
                num("standard_parallel"),
                num("scale_factor_at_projection_origin"),
            ) {
                (Some(parallel), _) => {
                    CrsParams::polar_stereographic(earth, origin, meridian, parallel)
                }
                (None, Some(k0)) => {
                    CrsParams::polar_stereographic_with_scale(earth, origin, meridian, k0)
                }
                (None, None) => return None,
            }
        }
        "transverse_mercator" => CrsParams::transverse_mercator(
            earth,
            num("latitude_of_projection_origin")?,
            num("longitude_of_central_meridian")?,
            num("scale_factor_at_central_meridian")?,
        ),
        "lambert_azimuthal_equal_area" => CrsParams::lambert_azimuthal_equal_area(
            earth,
            num("latitude_of_projection_origin")?,
            num("longitude_of_projection_origin")?,
        ),
        "mercator" => {
            let meridian = num("longitude_of_projection_origin")?;
            match (
                num("standard_parallel"),
                num("scale_factor_at_projection_origin"),
            ) {
                (Some(parallel), _) => CrsParams::mercator(earth, meridian, parallel),
                (None, Some(k0)) => CrsParams::mercator_with_scale(earth, meridian, k0),
                (None, None) => return None,
            }
        }
        _ => return None,
    };
    Some(crs.with_false_origin(
        num("false_easting").unwrap_or(0.0),
        num("false_northing").unwrap_or(0.0),
    ))
}

/// The sphere WRF projects on (`module_map_utils`). WRF fixes it at 6 370 000 m,
/// which is neither of the WMO spherical radii — so a `wrfout` grid must be
/// projected on WRF's own sphere, not on a GRIB default, or the domain lands a
/// few hundred metres off its true position.
pub const WRF_EARTH_RADIUS_M: f64 = 6_370_000.0;

/// A Lambert Conformal grid resolved from WRF global attributes. Converts into
/// a `GridGeometry::Lambert`, which reuses the existing Lambert projector.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WrfLambertGrid {
    /// Columns — the `west_east` dimension.
    pub ni: u32,
    /// Rows — the `south_north` dimension.
    pub nj: u32,
    /// Geographic coordinates of the first scanned point (`XLAT`/`XLONG` at
    /// `south_north = west_east = 0`) — the Lambert grid origin.
    pub lat_first: f64,
    /// Longitude of the first scanned point, degrees.
    pub lon_first: f64,
    /// Latitude of true scale — WRF specifies `DX`/`DY` at `TRUELAT1`.
    pub lad: f64,
    /// Orientation longitude (meridian parallel to the y-axis) — `STAND_LON`.
    pub lov: f64,
    /// Grid spacing along x in metres — `DX`.
    pub dx_metres: f64,
    /// Grid spacing along y in metres — `DY`.
    pub dy_metres: f64,
    /// First standard parallel — `TRUELAT1`.
    pub latin1: f64,
    /// Second standard parallel — `TRUELAT2`.
    pub latin2: f64,
}

/// The WRF `MAP_PROJ` projections Fieldglass resolves. One value of this enum
/// is the single source of the code → projection mapping: [`wrf_map_proj`]
/// derives it and each resolver gates on it, so a caller can ask which
/// projection a file states before it picks a resolver.
///
/// `#[non_exhaustive]`, so a later release can resolve another `MAP_PROJ`
/// code without a breaking change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum WrfMapProj {
    /// `MAP_PROJ == 1`.
    Lambert,
    /// `MAP_PROJ == 2`.
    PolarStereo,
    /// `MAP_PROJ == 3`.
    Mercator,
    /// `MAP_PROJ == 6` (cylindrical-equidistant "lat-lon"). Only *unrotated*
    /// domains (`POLE_LAT == 90`, `POLE_LON == 0`) resolve to a grid; a rotated
    /// pole leaves the resolver at `None` (see [`resolve_wrf_latlon`]).
    LatLon,
}

/// The file's WRF `MAP_PROJ` code, mapped to a projection we resolve. `None`
/// when the attribute is absent, non-numeric, or an unresolved code. Code `6`
/// (lat-lon) maps to [`WrfMapProj::LatLon`], but only its *unrotated* aspect
/// resolves to a grid — [`resolve_wrf_latlon`] applies that gate, and a rotated
/// domain falls back to source projection (decision 0004 guardrail).
pub fn wrf_map_proj(global: &[Attribute]) -> Option<WrfMapProj> {
    let code = attr_f64(global, "MAP_PROJ")?;
    if code == 1.0 {
        Some(WrfMapProj::Lambert)
    } else if code == 2.0 {
        Some(WrfMapProj::PolarStereo)
    } else if code == 3.0 {
        Some(WrfMapProj::Mercator)
    } else if code == 6.0 {
        Some(WrfMapProj::LatLon)
    } else {
        None
    }
}

/// Grid spacings parsed from `DX`/`DY`, required present, finite, and non-zero
/// — the same gate [`crate::GridGeometry::reprojectable`] applies to
/// the GRIB planar grids, so a degenerate spacing falls back to source
/// projection instead of advertising a reprojection that every warp would
/// reject.
fn wrf_grid_spacing(global: &[Attribute]) -> Option<(f64, f64)> {
    let dx = attr_f64(global, "DX")?;
    let dy = attr_f64(global, "DY")?;
    if !dx.is_finite() || !dy.is_finite() || dx == 0.0 || dy == 0.0 {
        return None;
    }
    Some((dx, dy))
}

/// Resolve a WRF Lambert grid from the file's global attributes plus the grid
/// origin read from the `XLAT`/`XLONG` corner. Returns `None` unless
/// `MAP_PROJ == 1` (Lambert) and the standard parallels / orientation / spacing
/// attributes are all present. The polar stereographic and Mercator variants
/// have their own resolvers below.
pub fn resolve_wrf_lambert(
    global: &[Attribute],
    lat_first: f64,
    lon_first: f64,
    ni: u32,
    nj: u32,
) -> Option<WrfLambertGrid> {
    if wrf_map_proj(global)? != WrfMapProj::Lambert {
        return None;
    }
    let latin1 = attr_f64(global, "TRUELAT1")?;
    // A one-parallel (tangent-cone) Lambert omits TRUELAT2; fall back to TRUELAT1.
    let latin2 = attr_f64(global, "TRUELAT2").unwrap_or(latin1);
    let lov = attr_f64(global, "STAND_LON")?;
    // The latitude of true scale only enters `rho0`, which cancels in the
    // origin-relative inverse the projector uses; MOAD_CEN_LAT is the natural
    // choice, with TRUELAT1 as a fallback.
    let lad = attr_f64(global, "MOAD_CEN_LAT").unwrap_or(latin1);
    let (dx_metres, dy_metres) = wrf_grid_spacing(global)?;
    Some(WrfLambertGrid {
        ni,
        nj,
        lat_first,
        lon_first,
        lad,
        lov,
        dx_metres,
        dy_metres,
        latin1,
        latin2,
    })
}

/// A polar stereographic grid resolved from WRF global attributes. Converts
/// into a `GridGeometry::PolarStereo`, which reuses the existing polar
/// stereographic projector.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WrfPolarStereoGrid {
    /// Columns — the `west_east` dimension.
    pub ni: u32,
    /// Rows — the `south_north` dimension.
    pub nj: u32,
    /// Geographic coordinates of the first scanned point (`XLAT`/`XLONG` at
    /// `south_north = west_east = 0`) — the grid origin.
    pub lat_first: f64,
    /// Longitude of the first scanned point, degrees.
    pub lon_first: f64,
    /// Latitude of true scale — WRF specifies `DX`/`DY` at `TRUELAT1`.
    pub lad: f64,
    /// Orientation longitude (meridian parallel to the y-axis) — `STAND_LON`.
    pub lov: f64,
    /// Grid spacing along x in metres — `DX`.
    pub dx_metres: f64,
    /// Grid spacing along y in metres — `DY`.
    pub dy_metres: f64,
    /// `true` ⇒ south-pole projection. WRF has no projection-center flag; the
    /// hemisphere follows the sign of `TRUELAT1` (the WPS convention).
    pub south_pole: bool,
}

/// Resolve a WRF polar stereographic grid from the file's global attributes
/// plus the grid origin read from the `XLAT`/`XLONG` corner. Returns `None`
/// unless `MAP_PROJ == 2` and the true-scale / orientation / spacing attributes
/// are all present. WRF's spherical polar stereographic is algebraically the
/// Snyder form the core projector implements, with the pole scale factor
/// `k₀ = (1 + sin|TRUELAT1|)/2`, so `lad = TRUELAT1` is exact.
pub fn resolve_wrf_polar_stereo(
    global: &[Attribute],
    lat_first: f64,
    lon_first: f64,
    ni: u32,
    nj: u32,
) -> Option<WrfPolarStereoGrid> {
    if wrf_map_proj(global)? != WrfMapProj::PolarStereo {
        return None;
    }
    let lad = attr_f64(global, "TRUELAT1")?;
    let lov = attr_f64(global, "STAND_LON")?;
    let (dx_metres, dy_metres) = wrf_grid_spacing(global)?;
    Some(WrfPolarStereoGrid {
        ni,
        nj,
        lat_first,
        lon_first,
        lad,
        lov,
        dx_metres,
        dy_metres,
        south_pole: lad < 0.0,
    })
}

/// A Mercator grid resolved from WRF global attributes. Like the GRIB Mercator
/// grids, it is fully pinned by its corner coordinates: a WRF Mercator domain
/// walks uniform projected metres, which is uniform in longitude along i and in
/// the Mercator ordinate along j — exactly the core `MercatorParams` contract.
/// `DX`/`DY`/`TRUELAT1` therefore never enter the geolocation.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WrfMercatorGrid {
    /// Columns — the `west_east` dimension.
    pub ni: u32,
    /// Rows — the `south_north` dimension.
    pub nj: u32,
    /// Geographic coordinates of the first scanned point (`XLAT`/`XLONG` at
    /// `south_north = west_east = 0`).
    pub lat_first: f64,
    /// Longitude of the first scanned point, degrees.
    pub lon_first: f64,
    /// Geographic coordinates of the last scanned point (`XLAT`/`XLONG` at the
    /// far corner of the first time step).
    pub lat_last: f64,
    /// Longitude of the last scanned point, degrees.
    pub lon_last: f64,
}

/// Resolve a WRF Mercator grid from the file's global attributes plus **both**
/// grid corners read from `XLAT`/`XLONG` (the caller matches [`wrf_map_proj`]
/// first, so only a Mercator file pays for — or can fail on — the far corner).
/// Returns `None` unless `MAP_PROJ == 3`.
pub fn resolve_wrf_mercator(
    global: &[Attribute],
    lat_first: f64,
    lon_first: f64,
    lat_last: f64,
    lon_last: f64,
    ni: u32,
    nj: u32,
) -> Option<WrfMercatorGrid> {
    if wrf_map_proj(global)? != WrfMapProj::Mercator {
        return None;
    }
    Some(WrfMercatorGrid {
        ni,
        nj,
        lat_first,
        lon_first,
        lat_last,
        lon_last,
    })
}

/// An unrotated WRF lat-lon grid (`MAP_PROJ == 6`, `POLE_LAT == 90`). Like the
/// WRF Mercator grid it is pinned entirely by its corner coordinates: an
/// unrotated lat-lon domain is a plain regular geographic grid, so both corners
/// fix a `"latlon"` geometry the existing lat/lon projector reads. `DX`/`DY`
/// (which are *degrees* here, not metres) and `STAND_LON` never enter the
/// geolocation.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WrfLatLonGrid {
    /// Columns — the `west_east` dimension.
    pub ni: u32,
    /// Rows — the `south_north` dimension.
    pub nj: u32,
    /// Geographic coordinates of the first scanned point (`XLAT`/`XLONG` at
    /// `south_north = west_east = 0`).
    pub lat_first: f64,
    /// Longitude of the first scanned point, degrees.
    pub lon_first: f64,
    /// Geographic coordinates of the last scanned point (`XLAT`/`XLONG` at the
    /// far corner of the first time step).
    pub lat_last: f64,
    /// Longitude of the last scanned point, degrees.
    pub lon_last: f64,
}

/// Whether a WRF lat-lon domain (`MAP_PROJ == 6`) is *unrotated* — its
/// computational pole coincides with the geographic pole, so the grid is a
/// plain rectilinear geographic mesh. WRF's Cassini transform reduces to
/// `olat = rlat`, `olon = rlon − const` exactly when `POLE_LAT == 90` and
/// `POLE_LON == 0` (any `STAND_LON` is then a pure longitude offset already
/// baked into the true `XLAT`/`XLONG`, so it is not consulted). Both attributes
/// default to their unrotated value when absent — `POLE_LON` is required for a
/// rotated domain, so its absence implies no rotation. A rotated domain
/// (`POLE_LAT != 90`) is *not* rectilinear in geographic coordinates; there is
/// no cleanly documented mapping from WRF's `(POLE_LAT, POLE_LON, STAND_LON)`
/// onto the GRIB2 §3.1 rotated-pole convention, so it stays source-only.
fn wrf_latlon_is_unrotated(global: &[Attribute]) -> bool {
    let pole_lat = attr_f64(global, "POLE_LAT").unwrap_or(90.0);
    let pole_lon = attr_f64(global, "POLE_LON").unwrap_or(0.0);
    // Fold POLE_LON onto [-180, 180] so 0 and 360 both read as unrotated.
    let pole_lon = (pole_lon + 180.0).rem_euclid(360.0) - 180.0;
    (pole_lat - 90.0).abs() < 1e-3 && pole_lon.abs() < 1e-3
}

/// Resolve an unrotated WRF lat-lon grid from the file's global attributes plus
/// **both** grid corners read from `XLAT`/`XLONG` (the caller matches
/// [`wrf_map_proj`] first, so only a lat-lon file pays for — or can fail on —
/// the far corner). Returns `None` unless `MAP_PROJ == 6` *and* the domain is
/// unrotated (see `wrf_latlon_is_unrotated`); a rotated-pole domain resolves
/// to nothing and stays source-only.
pub fn resolve_wrf_latlon(
    global: &[Attribute],
    lat_first: f64,
    lon_first: f64,
    lat_last: f64,
    lon_last: f64,
    ni: u32,
    nj: u32,
) -> Option<WrfLatLonGrid> {
    if wrf_map_proj(global)? != WrfMapProj::LatLon || !wrf_latlon_is_unrotated(global) {
        return None;
    }
    Some(WrfLatLonGrid {
        ni,
        nj,
        lat_first,
        lon_first,
        lat_last,
        lon_last,
    })
}

/// CF `scale_factor` / `add_offset` of a coordinate (or data) variable, as
/// `(scale, offset)`, defaulting to the identity `(1, 0)` when absent, and
/// the identity too when either is stated as no number, text included,
/// whatever the other is (#2783): a pair in which one is unusable is not
/// used. Packed
/// integer coordinates (real GOES stores `x`/`y` as scaled `int16`) decode to
/// physical units via `physical = packed · scale + offset`; see
/// [`apply_scale_offset`]. Read by core's [`CfUnpacking`], so the defaults are
/// the ones the data path applies.
pub fn cf_scale_offset(attrs: &[Attribute]) -> (f64, f64) {
    let cf = CfUnpacking::from_attributes(attrs);
    (cf.scale(), cf.offset())
}

/// Apply CF `scale_factor` / `add_offset` to raw decoded values. A no-op when
/// the attributes are absent (`scale = 1`, `offset = 0`), or when either is
/// stated as no number ([`cf_scale_offset`], #2783). Used for coordinate
/// arrays, which placement masks only by the fill values they state, before
/// this runs; data planes go through [`unpack_cf_data`].
pub fn apply_scale_offset(raw: &[f64], attrs: &[Attribute]) -> Vec<f64> {
    let (scale, offset) = cf_scale_offset(attrs);
    if scale == 1.0 && offset == 0.0 {
        return raw.to_vec();
    }
    raw.iter().map(|v| v * scale + offset).collect()
}

/// Unpack a decoded **data** plane to physical units per the CF conventions, by
/// core's [`CfUnpacking`] — the rule stated once for every reader (#678): mask
/// the declared sentinels, drop values outside `valid_range` / `valid_min` /
/// `valid_max` (compared in packed units, inclusive), then map the survivors
/// through `scale_factor` / `add_offset`, neither of which is used when
/// either is stated as no number ([`cf_scale_offset`], #2783).
///
/// A NetCDF reader's decode has already masked the cells at its
/// `_FillValue` and at every `missing_value` entry (#2782), and at the
/// type's default fill when there is no `_FillValue` (#2496), an
/// `_Unsigned` variable's included (#2612). Points already masked stay
/// masked. A two-element `valid_range` wins over `valid_min` / `valid_max` and
/// may be stated either way round; one that is not two numbers is ignored in
/// favor of them rather than failing the render. A plane with nothing to scale,
/// bound or mask comes back untouched. A `NaN` packed value survives the range
/// test (both comparisons are false for `NaN`) and stays `NaN`, matching
/// libnetcdf, which masks only `_FillValue` / `missing_value`.
///
/// The attributes alone do not give the stored width, so this reads no
/// `_Unsigned` and takes the values as signed. A caller that knows the
/// element type applies [`CfUnpacking::from_typed_attributes`] instead, as
/// [`ArraySource::unpacking`](crate::array::ArraySource::unpacking) does
/// (#2550).
pub fn unpack_cf_data(plane: &[Option<f64>], attrs: &[Attribute]) -> Vec<Option<f64>> {
    CfUnpacking::from_attributes(attrs).apply(plane)
}

// ── Into `core`'s one geometry type ──────────────────────────────────────────
//
// Each resolver above returns the grid *as this crate reads it from the file*;
// these hand it to the type every host and the umbrella already consume
// (#549). Field-for-field, deliberately: a conversion that computed anything
// would be a second place for the georeferencing to be wrong, and the
// arithmetic that matters already happened in the resolver.
//
// The earth radius is the one field the file does not state. WRF's own
// projection code runs on a 6,370 km sphere and its `DX`/`DY` are metres on
// that sphere, so reading them against any other radius scales the whole
// domain — which is why it is a named constant rather than the core default.

use crate::projection::{
    GeostationaryParams, GridGeometry, LambertParams, MercatorParams, PolarStereoParams,
};

impl From<&WrfLambertGrid> for GridGeometry {
    fn from(g: &WrfLambertGrid) -> Self {
        Self::Lambert(LambertParams {
            earth_radius_m: WRF_EARTH_RADIUS_M,
            ni: g.ni,
            nj: g.nj,
            lat_first: g.lat_first,
            lon_first: g.lon_first,
            lad: g.lad,
            lov: g.lov,
            dx_metres: g.dx_metres,
            dy_metres: g.dy_metres,
            latin1: g.latin1,
            latin2: g.latin2,
        })
    }
}

impl From<&WrfPolarStereoGrid> for GridGeometry {
    fn from(g: &WrfPolarStereoGrid) -> Self {
        Self::PolarStereo(PolarStereoParams {
            earth_radius_m: WRF_EARTH_RADIUS_M,
            ni: g.ni,
            nj: g.nj,
            lat_first: g.lat_first,
            lon_first: g.lon_first,
            lov: g.lov,
            lad: g.lad,
            dx_metres: g.dx_metres,
            dy_metres: g.dy_metres,
            south_pole: g.south_pole,
        })
    }
}

impl From<&WrfMercatorGrid> for GridGeometry {
    fn from(g: &WrfMercatorGrid) -> Self {
        // No earth radius: a Mercator grid is stated by its two geographic
        // corners, so the sphere never enters the placement.
        Self::Mercator(MercatorParams {
            ni: g.ni,
            nj: g.nj,
            lat_first: g.lat_first,
            lon_first: g.lon_first,
            lat_last: g.lat_last,
            lon_last: g.lon_last,
        })
    }
}

impl From<&GeostationaryGrid> for GridGeometry {
    fn from(g: &GeostationaryGrid) -> Self {
        // Field-identical: CF states the same nine numbers the projector takes,
        // and both radii come from the file rather than a constant, because a
        // geostationary CRS names its own ellipsoid.
        Self::Geostationary(GeostationaryParams {
            ni: g.ni,
            nj: g.nj,
            h_metres: g.h_metres,
            r_eq: g.r_eq,
            r_pol: g.r_pol,
            sub_lon_deg: g.sub_lon_deg,
            sweep_x: g.sweep_x,
            x0: g.x0,
            dx_rad: g.dx_rad,
            y0: g.y0,
            dy_rad: g.dy_rad,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Attributes the way a reader types them: a value that reads as a list of
    /// numbers is numbers, and anything else is text.
    fn attrs(pairs: &[(&str, &str)]) -> Vec<Attribute> {
        pairs
            .iter()
            .map(|&(name, value)| {
                let numbers: Result<Vec<f64>, _> =
                    value.split(',').map(|t| t.trim().parse::<f64>()).collect();
                match numbers {
                    Ok(numbers) => Attribute::numbers(name, numbers),
                    Err(_) => Attribute::text(name, value),
                }
            })
            .collect()
    }

    #[test]
    fn geostationary_resolves_goes_grid_mapping() {
        let gm = attrs(&[
            ("grid_mapping_name", "geostationary"),
            ("perspective_point_height", "35786023.0"),
            ("semi_major_axis", "6378137.0"),
            ("semi_minor_axis", "6356752.31414"),
            ("longitude_of_projection_origin", "-75.0"),
            ("sweep_angle_axis", "x"),
        ]);
        let x = [-0.02, -0.01, 0.0, 0.01];
        let y = [0.02, 0.01, 0.0, -0.01]; // descends north→south
        let g = resolve_cf_geostationary(&gm, &x, Some("rad"), &y, Some("rad"))
            .expect("geostationary resolves");
        assert_eq!((g.ni, g.nj), (4, 4));
        assert_eq!(g.sub_lon_deg, -75.0);
        assert!(g.sweep_x);
        // h is center→satellite: height above surface + equatorial radius.
        assert!((g.h_metres - (35_786_023.0 + 6_378_137.0)).abs() < 1e-6);
        assert!((g.x0 - -0.02).abs() < 1e-12);
        assert!((g.dx_rad - 0.01).abs() < 1e-12);
        assert!(g.dy_rad < 0.0, "y descends, so the step is negative");
    }

    #[test]
    fn geostationary_rejects_non_geostationary_and_missing_params() {
        let x = [0.0, 0.01];
        let y = [0.0, -0.01];
        // Wrong grid_mapping_name.
        let lcc = attrs(&[("grid_mapping_name", "lambert_conformal_conic")]);
        assert!(resolve_cf_geostationary(&lcc, &x, None, &y, None).is_none());
        // Right name, missing the ellipsoid.
        let partial = attrs(&[
            ("grid_mapping_name", "geostationary"),
            ("perspective_point_height", "35786023.0"),
            ("longitude_of_projection_origin", "-75.0"),
        ]);
        assert!(resolve_cf_geostationary(&partial, &x, None, &y, None).is_none());
    }

    #[test]
    fn geostationary_meteosat_sweep_y() {
        let gm = attrs(&[
            ("grid_mapping_name", "geostationary"),
            ("perspective_point_height", "35785831.0"),
            ("semi_major_axis", "6378169.0"),
            ("semi_minor_axis", "6356583.8"),
            ("longitude_of_projection_origin", "0.0"),
            ("sweep_angle_axis", "y"),
        ]);
        let g = resolve_cf_geostationary(&gm, &[0.0, 0.01], None, &[0.0, -0.01], None).unwrap();
        assert!(!g.sweep_x, "Meteosat sweeps about y");
    }

    /// The GOES-East mapping of the tests above.
    fn goes_east() -> Vec<Attribute> {
        attrs(&[
            ("grid_mapping_name", "geostationary"),
            ("perspective_point_height", "35786023.0"),
            ("semi_major_axis", "6378137.0"),
            ("semi_minor_axis", "6356752.31414"),
            ("longitude_of_projection_origin", "-75.0"),
            ("sweep_angle_axis", "x"),
        ])
    }

    /// PROJ's `+proj=geos` easting and northing are the scan angle times
    /// `perspective_point_height`, so an axis in metres or kilometres resolves
    /// to the scan angles of its radian twin (#966).
    #[test]
    fn geostationary_axes_in_metres_resolve_to_scan_angles() {
        const PPH: f64 = 35_786_023.0;
        let gm = goes_east();
        let x = [-0.02, -0.01, 0.0, 0.01];
        let y = [0.02, 0.01, 0.0, -0.01];
        let want = resolve_cf_geostationary(&gm, &x, Some("rad"), &y, Some("radians")).unwrap();
        let scaled = |v: &[f64], by: f64| v.iter().map(|a| a * by).collect::<Vec<_>>();
        for (units, by) in [
            ("m", PPH),
            ("metres", PPH),
            ("meter", PPH),
            ("Meters", PPH),
            (" km ", PPH / 1000.0),
            ("Kilometers", PPH / 1000.0),
        ] {
            let g = resolve_cf_geostationary(
                &gm,
                &scaled(&x, by),
                Some(units),
                &scaled(&y, by),
                Some(units),
            )
            .unwrap_or_else(|| panic!("{units:?} resolves"));
            for (got, want) in [
                (g.x0, want.x0),
                (g.dx_rad, want.dx_rad),
                (g.y0, want.y0),
                (g.dy_rad, want.dy_rad),
            ] {
                assert!((got - want).abs() < 1e-15, "{units:?}: {got} vs {want}");
            }
            assert_eq!((g.ni, g.nj, g.h_metres), (want.ni, want.nj, want.h_metres));
        }
    }

    /// An axis whose units are neither an angle nor a length, or that has no
    /// units and values no radian can be, declines the mapping rather than
    /// placing each unit as a radian (#966). Missing units on values that fit
    /// are radians, as GOES files before the attribute was checked read.
    #[test]
    fn geostationary_axes_in_other_units_decline() {
        let gm = goes_east();
        let rad = [-0.02, 0.0, 0.02];
        let metres = [-715_720.46, 0.0, 715_720.46];
        for units in [
            "deg",
            "degrees",
            "1",
            "",
            "furlong",
            "M",
            "KM",
            "RAD",
            "microradian",
        ] {
            assert!(
                resolve_cf_geostationary(&gm, &rad, Some(units), &rad, Some("rad")).is_none(),
                "x in {units:?}"
            );
            assert!(
                resolve_cf_geostationary(&gm, &rad, Some("rad"), &rad, Some(units)).is_none(),
                "y in {units:?}"
            );
        }
        assert!(resolve_cf_geostationary(&gm, &metres, None, &rad, None).is_none());
        assert!(resolve_cf_geostationary(&gm, &rad, None, &metres, None).is_none());
        assert!(resolve_cf_geostationary(&gm, &rad, None, &rad, None).is_some());
    }

    #[test]
    fn wrf_resolves_lambert_global_attrs() {
        let global = attrs(&[
            ("MAP_PROJ", "1"),
            ("TRUELAT1", "30.0"),
            ("TRUELAT2", "60.0"),
            ("STAND_LON", "-97.5"),
            ("MOAD_CEN_LAT", "38.5"),
            ("DX", "3000.0"),
            ("DY", "3000.0"),
        ]);
        let g = resolve_wrf_lambert(&global, 32.0, -100.0, 6, 5).expect("wrf lambert resolves");
        assert_eq!((g.ni, g.nj), (6, 5));
        assert_eq!((g.lat_first, g.lon_first), (32.0, -100.0));
        assert_eq!((g.latin1, g.latin2), (30.0, 60.0));
        assert_eq!(g.lov, -97.5);
        assert_eq!(g.lad, 38.5);
        assert_eq!((g.dx_metres, g.dy_metres), (3000.0, 3000.0));
    }

    /// A WRF domain on a cone that opens south (negative `TRUELAT`s) is
    /// placed where PROJ 9.5.1 (pyproj 3.7.2) puts it:
    /// `+proj=lcc +lat_1=-10 +lat_2=-40 +lat_0=-25 +lon_0=135 +R=6370000`,
    /// the origin projected and stepped 100 km per cell.
    #[test]
    fn a_southern_wrf_lambert_domain_is_placed_where_proj_puts_it() {
        let global = attrs(&[
            ("MAP_PROJ", "1"),
            ("TRUELAT1", "-10.0"),
            ("TRUELAT2", "-40.0"),
            ("STAND_LON", "135.0"),
            ("MOAD_CEN_LAT", "-25.0"),
            ("DX", "100000.0"),
            ("DY", "100000.0"),
        ]);
        let g = GridGeometry::from(
            &resolve_wrf_lambert(&global, -35.0, 120.0, 6, 5).expect("wrf lambert resolves"),
        );
        for (i, j, lat, lon) in [
            (5, 0, -35.417_160_285, 125.588_717_660),
            (0, 4, -31.333_765_670, 120.484_445_647),
            (5, 4, -31.741_274_081, 125.894_140_866),
        ] {
            let (got_lat, got_lon) = g.forward(i, j).expect("on the grid");
            assert!(
                (got_lat - lat).abs() < 1e-8 && (got_lon - lon).abs() < 1e-8,
                "({i}, {j}) placed at ({got_lat}, {got_lon}), PROJ says ({lat}, {lon})"
            );
        }
    }

    #[test]
    fn wrf_resolvers_gate_on_their_own_map_proj() {
        // Each resolver only fires for its own MAP_PROJ code, so exactly one
        // resolves for a given attribute set. Every set below carries the full
        // TRUELAT1/STAND_LON/DX/DY complement, so the MAP_PROJ gate — not a
        // missing attribute — is what each rejection proves.
        let projection_attrs = |map_proj: &str| {
            attrs(&[
                ("MAP_PROJ", map_proj),
                ("TRUELAT1", "60.0"),
                ("TRUELAT2", "60.0"),
                ("STAND_LON", "-100.0"),
                ("DX", "10000.0"),
                ("DY", "10000.0"),
            ])
        };
        let polar = projection_attrs("2");
        assert!(resolve_wrf_lambert(&polar, 0.0, 0.0, 4, 4).is_none());
        assert!(resolve_wrf_mercator(&polar, 0.0, 0.0, 1.0, 1.0, 4, 4).is_none());
        let mercator = projection_attrs("3");
        assert!(resolve_wrf_lambert(&mercator, 0.0, 0.0, 4, 4).is_none());
        assert!(resolve_wrf_polar_stereo(&mercator, 0.0, 0.0, 4, 4).is_none());
        // MAP_PROJ 6 (lat-lon): the conformal resolvers still reject it, but
        // wrf_map_proj now recognizes it and (being unrotated by default — no
        // POLE_LAT/POLE_LON here) resolve_wrf_latlon resolves.
        let latlon = projection_attrs("6");
        assert!(resolve_wrf_lambert(&latlon, 0.0, 0.0, 4, 4).is_none());
        assert!(resolve_wrf_polar_stereo(&latlon, 0.0, 0.0, 4, 4).is_none());
        assert!(resolve_wrf_mercator(&latlon, 0.0, 0.0, 1.0, 1.0, 4, 4).is_none());
        assert_eq!(wrf_map_proj(&latlon), Some(WrfMapProj::LatLon));
        assert!(resolve_wrf_latlon(&latlon, 0.0, 0.0, 1.0, 1.0, 4, 4).is_some());
        assert_eq!(wrf_map_proj(&polar), Some(WrfMapProj::PolarStereo));
        assert_eq!(wrf_map_proj(&mercator), Some(WrfMapProj::Mercator));
        assert_eq!(wrf_map_proj(&attrs(&[("TITLE", "not wrf")])), None);
    }

    #[test]
    fn wrf_degenerate_spacing_falls_back_to_source() {
        // A zero DX advertises a grid no warp could invert; the resolver
        // rejects it so the render stays source-only — the same gate
        // `GridGeometry::reprojectable` applies to the GRIB planar grids.
        let zero_dx = attrs(&[
            ("MAP_PROJ", "2"),
            ("TRUELAT1", "60.0"),
            ("STAND_LON", "-100.0"),
            ("DX", "0.0"),
            ("DY", "10000.0"),
        ]);
        assert!(resolve_wrf_polar_stereo(&zero_dx, 0.0, 0.0, 4, 4).is_none());
        let nan_dy = attrs(&[
            ("MAP_PROJ", "1"),
            ("TRUELAT1", "30.0"),
            ("STAND_LON", "-97.5"),
            ("DX", "3000.0"),
            ("DY", "NaN"),
        ]);
        assert!(resolve_wrf_lambert(&nan_dy, 0.0, 0.0, 4, 4).is_none());
    }

    #[test]
    fn wrf_resolves_polar_stereo_global_attrs() {
        let global = attrs(&[
            ("MAP_PROJ", "2"),
            ("TRUELAT1", "60.0"),
            ("STAND_LON", "-100.0"),
            ("DX", "10000.0"),
            ("DY", "10000.0"),
        ]);
        let g = resolve_wrf_polar_stereo(&global, 55.0, -120.0, 6, 5).expect("polar resolves");
        assert_eq!((g.ni, g.nj), (6, 5));
        assert_eq!((g.lat_first, g.lon_first), (55.0, -120.0));
        assert_eq!(g.lad, 60.0, "DX/DY are true at TRUELAT1");
        assert_eq!(g.lov, -100.0);
        assert_eq!((g.dx_metres, g.dy_metres), (10000.0, 10000.0));
        assert!(!g.south_pole, "positive TRUELAT1 = north-pole projection");
    }

    #[test]
    fn wrf_polar_stereo_southern_hemisphere_from_truelat1_sign() {
        let global = attrs(&[
            ("MAP_PROJ", "2"),
            ("TRUELAT1", "-60.0"),
            ("STAND_LON", "170.0"),
            ("DX", "20000.0"),
            ("DY", "20000.0"),
        ]);
        let g = resolve_wrf_polar_stereo(&global, -65.0, 160.0, 4, 4).unwrap();
        assert!(g.south_pole, "negative TRUELAT1 = south-pole projection");
        assert_eq!(g.lad, -60.0);
    }

    #[test]
    fn wrf_polar_stereo_rejects_missing_params() {
        // No STAND_LON: the orientation is unknowable, so nothing resolves.
        let global = attrs(&[
            ("MAP_PROJ", "2"),
            ("TRUELAT1", "60.0"),
            ("DX", "10000.0"),
            ("DY", "10000.0"),
        ]);
        assert!(resolve_wrf_polar_stereo(&global, 0.0, 0.0, 4, 4).is_none());
    }

    #[test]
    fn wrf_resolves_mercator_from_corners_only() {
        // Mercator geolocation is corner-pinned; TRUELAT1/DX/DY are not needed
        // (and their absence must not block the resolve).
        let global = attrs(&[("MAP_PROJ", "3")]);
        let g = resolve_wrf_mercator(&global, 10.0, -60.0, 14.0, -55.0, 6, 5)
            .expect("mercator resolves");
        assert_eq!((g.ni, g.nj), (6, 5));
        assert_eq!((g.lat_first, g.lon_first), (10.0, -60.0));
        assert_eq!((g.lat_last, g.lon_last), (14.0, -55.0));
    }

    #[test]
    fn wrf_resolves_unrotated_latlon_from_corners_only() {
        // An unrotated lat-lon domain (POLE_LAT = 90, POLE_LON = 0) is corner-
        // pinned like Mercator; DX/DY (degrees here) and STAND_LON don't enter.
        let global = attrs(&[
            ("MAP_PROJ", "6"),
            ("POLE_LAT", "90.0"),
            ("POLE_LON", "0.0"),
            ("STAND_LON", "0.0"),
            ("DX", "0.5"),
            ("DY", "0.5"),
        ]);
        let g = resolve_wrf_latlon(&global, 30.0, -110.0, 32.0, -107.5, 6, 5)
            .expect("unrotated lat-lon resolves");
        assert_eq!((g.ni, g.nj), (6, 5));
        assert_eq!((g.lat_first, g.lon_first), (30.0, -110.0));
        assert_eq!((g.lat_last, g.lon_last), (32.0, -107.5));
    }

    #[test]
    fn wrf_latlon_pole_attrs_default_to_unrotated_when_absent() {
        // POLE_LAT defaults to 90 and POLE_LON to 0 (POLE_LON is required for a
        // rotated domain, so its absence implies no rotation). STAND_LON is not
        // consulted — a non-zero value is a pure longitude offset already baked
        // into the true XLAT/XLONG corners.
        let global = attrs(&[("MAP_PROJ", "6"), ("STAND_LON", "-100.0")]);
        assert!(resolve_wrf_latlon(&global, 30.0, -110.0, 32.0, -107.5, 6, 5).is_some());
        // POLE_LON = 360 normalizes to unrotated as well.
        let wrapped = attrs(&[("MAP_PROJ", "6"), ("POLE_LON", "360.0")]);
        assert!(resolve_wrf_latlon(&wrapped, 30.0, -110.0, 32.0, -107.5, 6, 5).is_some());
    }

    #[test]
    fn wrf_rotated_latlon_falls_back_to_source() {
        // A rotated pole (POLE_LAT != 90 or POLE_LON != 0) is not rectilinear in
        // geographic coordinates, and the WRF → GRIB2 §3.1 pole mapping is not
        // cleanly documented, so the resolver declines it (source-only).
        let shifted_pole = attrs(&[
            ("MAP_PROJ", "6"),
            ("POLE_LAT", "45.0"),
            ("POLE_LON", "0.0"),
            ("STAND_LON", "0.0"),
        ]);
        assert!(resolve_wrf_latlon(&shifted_pole, 30.0, -110.0, 32.0, -107.5, 6, 5).is_none());
        let rotated = attrs(&[
            ("MAP_PROJ", "6"),
            ("POLE_LAT", "90.0"),
            ("POLE_LON", "36.0"),
            ("STAND_LON", "0.0"),
        ]);
        assert!(resolve_wrf_latlon(&rotated, 30.0, -110.0, 32.0, -107.5, 6, 5).is_none());
    }

    #[test]
    fn wrf_latlon_resolver_gates_on_map_proj() {
        // resolve_wrf_latlon only fires for MAP_PROJ == 6, even when the domain
        // would otherwise look unrotated.
        let lambert = attrs(&[("MAP_PROJ", "1"), ("POLE_LAT", "90.0"), ("POLE_LON", "0.0")]);
        assert!(resolve_wrf_latlon(&lambert, 30.0, -110.0, 32.0, -107.5, 6, 5).is_none());
    }

    #[test]
    fn wrf_one_parallel_falls_back_to_truelat1() {
        let global = attrs(&[
            ("MAP_PROJ", "1"),
            ("TRUELAT1", "25.0"),
            ("STAND_LON", "-100.0"),
            ("DX", "12000.0"),
            ("DY", "12000.0"),
        ]);
        let g = resolve_wrf_lambert(&global, 20.0, -110.0, 3, 3).unwrap();
        assert_eq!(g.latin2, 25.0, "missing TRUELAT2 mirrors TRUELAT1");
        assert_eq!(g.lad, 25.0, "missing MOAD_CEN_LAT mirrors TRUELAT1");
    }

    #[test]
    fn scale_offset_decodes_packed_then_identity_when_absent() {
        let packed = [0.0, 100.0, -50.0];
        let with = attrs(&[("scale_factor", "0.5"), ("add_offset", "10.0")]);
        assert_eq!(apply_scale_offset(&packed, &with), vec![10.0, 60.0, -15.0]);
        let none = attrs(&[("units", "rad")]);
        assert_eq!(apply_scale_offset(&packed, &none), packed.to_vec());
    }

    #[test]
    fn unpack_masks_valid_range_then_scales() {
        // Inclusive packed bounds [0, 10000]; -50 and 15000 fall out, the bounds
        // themselves stay. scale = 1/16 (exact in binary), offset = 250.
        let plane = [
            Some(-50.0),
            Some(0.0),
            Some(10000.0),
            Some(15000.0),
            None, // already masked at decode (_FillValue)
            Some(5000.0),
        ];
        let a = attrs(&[
            ("scale_factor", "0.0625"),
            ("add_offset", "250.0"),
            ("valid_range", "0, 10000"),
        ]);
        assert_eq!(
            unpack_cf_data(&plane, &a),
            vec![None, Some(250.0), Some(875.0), None, None, Some(562.5),]
        );
    }

    #[test]
    fn unpack_valid_min_max_are_one_sided_and_inclusive() {
        let plane = [Some(5.0), Some(10.0), Some(100.0), Some(200.0)];
        // Only valid_min: drops below 10, keeps the bound.
        let lo_only = attrs(&[("valid_min", "10")]);
        assert_eq!(
            unpack_cf_data(&plane, &lo_only),
            vec![None, Some(10.0), Some(100.0), Some(200.0)]
        );
        // Only valid_max: drops above 100, keeps the bound.
        let hi_only = attrs(&[("valid_max", "100")]);
        assert_eq!(
            unpack_cf_data(&plane, &hi_only),
            vec![Some(5.0), Some(10.0), Some(100.0), None]
        );
    }

    #[test]
    fn unpack_valid_range_takes_precedence_over_min_max() {
        let plane = [Some(0.0), Some(50.0), Some(100.0)];
        let a = attrs(&[
            ("valid_range", "40, 60"),
            ("valid_min", "0"),
            ("valid_max", "100"),
        ]);
        assert_eq!(
            unpack_cf_data(&plane, &a),
            vec![None, Some(50.0), None],
            "valid_range [40,60] wins over the wider valid_min/valid_max"
        );
    }

    #[test]
    fn unpack_normalizes_reversed_valid_range() {
        let plane = [Some(5.0), Some(50.0), Some(95.0)];
        let a = attrs(&[("valid_range", "90, 10")]); // stored high-then-low
        assert_eq!(
            unpack_cf_data(&plane, &a),
            vec![None, Some(50.0), None],
            "a reversed valid_range still bounds [10, 90]"
        );
    }

    #[test]
    fn unpack_malformed_valid_range_falls_back_to_min_max() {
        let plane = [Some(5.0), Some(50.0), Some(150.0)];
        // A single-element `valid_range` is malformed (libnetcdf rejects it); we
        // ignore it and honor the scalar valid_min/valid_max instead.
        let a = attrs(&[
            ("valid_range", "10"),
            ("valid_min", "10"),
            ("valid_max", "100"),
        ]);
        assert_eq!(
            unpack_cf_data(&plane, &a),
            vec![None, Some(50.0), None],
            "malformed valid_range ignored; valid_min/valid_max [10,100] apply"
        );
        // A non-numeric `valid_range` with no min/max leaves everything present.
        let b = attrs(&[("valid_range", "n/a")]);
        assert_eq!(unpack_cf_data(&plane, &b), plane.to_vec());
    }

    #[test]
    fn unpack_identity_when_no_scale_or_bounds() {
        let plane = [Some(1.0), None, Some(3.0)];
        let none = attrs(&[("units", "K")]);
        assert_eq!(unpack_cf_data(&plane, &none), plane.to_vec());
    }

    /// The unpack masks every value of a sentinel, whatever the decode before
    /// it masked, so a `missing_value` declaring two codes leaves neither in
    /// the field.
    #[test]
    fn unpack_masks_every_value_of_a_multi_valued_sentinel() {
        let plane = [Some(-1.0), Some(-2.0), Some(3.0), None];
        let a = attrs(&[("missing_value", "-1, -2")]);
        assert_eq!(
            unpack_cf_data(&plane, &a),
            vec![None, None, Some(3.0), None]
        );
    }

    /// A number stored as text is not a number: the lookups take the file at
    /// its word about what an attribute holds.
    #[test]
    fn a_numeric_parameter_stored_as_text_is_not_read() {
        let global = vec![Attribute::text("MAP_PROJ", "1")];
        assert_eq!(wrf_map_proj(&global), None);
        let scaled = vec![Attribute::text("scale_factor", "0.5")];
        assert_eq!(cf_scale_offset(&scaled), (1.0, 0.0));
    }

    #[test]
    fn unpack_scale_only_leaves_all_present() {
        let plane = [Some(0.0), Some(2.0), None];
        let a = attrs(&[("scale_factor", "0.5"), ("add_offset", "1.0")]);
        assert_eq!(unpack_cf_data(&plane, &a), vec![Some(1.0), Some(2.0), None]);
    }
}

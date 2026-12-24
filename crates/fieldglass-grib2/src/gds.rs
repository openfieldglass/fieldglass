//! GRIB2 Grid Definition Section (§3).
//!
//! Implements the templates that cover the bulk of operational GRIB2 traffic:
//! 3.0 (regular latitude/longitude), 3.1 (rotated latitude/longitude), 3.10
//! (Mercator), 3.20 (polar stereographic), 3.30 (Lambert Conformal), 3.40
//! (Gaussian latitude/longitude — both regular and the reduced variant), and
//! 3.90 (space view perspective / geostationary).
//!
//! Spec reference: WMO Manual on Codes Vol I.2 (FM 92 GRIB Edition 2),
//! Section 3 layout + Templates 3.0 / 3.1 / 3.10 / 3.20 / 3.30 / 3.40 / 3.90.

use crate::code_table::Tables;
use crate::pds::scaled_value_f64;
use crate::section::SectionHeader;
use fieldglass_core::error::counted;
use fieldglass_core::{
    CornerPair, FieldglassError, GeostationaryParams, GridFingerprint, GridGeometry,
    LambertAzimuthalParams, LambertParams, PolarStereoParams, StoredRuns, TransverseMercatorParams,
    bits::sign_magnitude_to_i64, is_oblate_spheroid, normalize_lon, signed_grid_increments,
};

/// Code Table 3.11 code 3: §3's list holds the latitude of each row.
const LIST_IS_LATITUDES: u8 = 3;

/// Section number for the Grid Definition Section.
pub(crate) const GDS_SECTION_NUMBER: u8 = 3;

/// Sentinel value used by GRIB2 to mark a 4-byte unsigned field as "missing".
pub(crate) const U32_MISSING: u32 = 0xFFFF_FFFF;

/// Convert a 4-byte signed-magnitude latitude (μdegrees) → degrees.
fn read_lat_degrees(bytes: &[u8]) -> f64 {
    let raw = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    sign_magnitude_to_i64(raw, 32) as f64 / 1.0e6
}

/// Convert a 4-byte unsigned longitude (μdegrees, 0..=360e6) → degrees.
fn read_lon_degrees(bytes: &[u8]) -> f64 {
    let raw = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    raw as f64 / 1.0e6
}

/// Convert a 4-byte unsigned angular increment (μdegrees) → degrees, with
/// the GRIB2 "all-ones" sentinel mapped to `None`.
fn read_increment_degrees(bytes: &[u8]) -> Option<f64> {
    let raw = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    if raw == U32_MISSING {
        None
    } else {
        Some(raw as f64 / 1.0e6)
    }
}

/// Convert a 4-byte unsigned linear increment (10⁻³ m, used by projection
/// grids like Lambert) → metres.
fn read_metre_increment(bytes: &[u8]) -> f64 {
    let raw = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    raw as f64 / 1.0e3
}

/// Convert a 4-byte sign-magnitude projection coordinate in units of 10^-2 m
/// (§3.12's `XR`, `YR`, `X1`, `Y1`, `X2`, `Y2`) to metres.
///
/// Two things differ from [`read_metre_increment`], and both bite: the divisor
/// is a hundred rather than a thousand, and the field is signed. A real UKV
/// message carries `X1 = 0x816b28c0`, which read as unsigned is +2.17e7 m
/// rather than -238 000 m — a grid placed a third of the way round the planet.
fn read_signed_centimetres(bytes: &[u8]) -> f64 {
    let raw = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    sign_magnitude_to_i64(raw, 32) as f64 / 1.0e2
}

/// Convert a 4-byte unsigned grid increment in units of 10^-2 m to metres.
fn read_centimetre_increment(bytes: &[u8]) -> f64 {
    let raw = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    raw as f64 / 1.0e2
}

fn read_u32_or_missing(bytes: &[u8]) -> Option<u32> {
    let raw = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    if raw == U32_MISSING { None } else { Some(raw) }
}

/// Read a 4-byte big-endian IEEE-754 single-precision float — used by the
/// rotation sub-template's angle-of-rotation field.
fn read_ieee_f32(bytes: &[u8]) -> f32 {
    f32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
}

/// Read a GRIB2 scale-factor / scaled-value pair into a physical quantity:
/// `value · 10^(shift - scale)`, rounded once by [`scaled_value_f64`]. The
/// 1-byte scale factor is sign-magnitude (high bit is the sign); the all-ones
/// sentinel in either field means "not given" and yields `None`. `shift` is 3
/// for axes stated in km and 0 for metres, so the unit change is part of the
/// one rounding: 6356257 at scale 3 in km is exactly 6356257 m, where reading
/// 6356.257 km and multiplying by 1000 gave `6356257.000000001` (#1849).
fn read_scaled(scale_byte: u8, value_bytes: &[u8], shift: i32) -> Option<f64> {
    let raw = u32::from_be_bytes([
        value_bytes[0],
        value_bytes[1],
        value_bytes[2],
        value_bytes[3],
    ]);
    if scale_byte == 0xFF || raw == U32_MISSING {
        return None;
    }
    // The scale factor is a 1-byte sign-magnitude integer — reuse the shared
    // GRIB decode of that convention.
    let scale = sign_magnitude_to_i64(scale_byte as u32, 8) as i32;
    Some(scaled_value_f64(i64::from(raw), scale - shift))
}

/// Resolve the GRIB2 §3 shape-of-earth group (the first 16 payload octets,
/// section octets 15-30) into `(r_eq, r_pol)` in **metres**. Handles WMO Code
/// Table 3.2: the fixed spheres/ellipsoids and the producer-specified radius /
/// axes codes (1, 3, 7) read from the scaled-value octets. An unknown code, or
/// a producer-specified value that is missing, falls back to the WMO mean sphere
/// (or that code's default axis).
///
/// A value the message *does* state is returned as stated, however absurd: a
/// radius of zero, axes of zero, or a minor axis longer than the major one. No
/// fallback is invented for those. Every grid that projects on the Earth asks
/// [`fieldglass_core::is_oblate_spheroid`] of these axes before it is built and
/// declines when they describe no body, so a zero radius never reaches a
/// grid's geometry or a PROJ string (#603, #844).
fn resolve_earth_shape(p: &[u8]) -> (f64, f64) {
    const MEAN_SPHERE_M: f64 = 6_371_229.0;
    // Spherical-radius pair (octet 16 scale, 17-20 value) and the major/minor
    // axis pairs (octets 21 / 22-25 and 26 / 27-30).
    let spherical = || read_scaled(p[1], &p[2..6], 0).unwrap_or(MEAN_SPHERE_M);
    let major_m = || read_scaled(p[6], &p[7..11], 0);
    let minor_m = || read_scaled(p[11], &p[12..16], 0);
    let major_km = || read_scaled(p[6], &p[7..11], 3);
    let minor_km = || read_scaled(p[11], &p[12..16], 3);
    match p[0] {
        0 => (6_367_470.0, 6_367_470.0),
        1 => {
            let r = spherical();
            (r, r)
        }
        2 => (6_378_160.0, 6_356_775.0), // IAU 1965
        3 => (
            major_km().unwrap_or(6_378_137.0),
            minor_km().unwrap_or(6_356_752.314),
        ),
        4 => (6_378_137.0, 6_356_752.314),     // IAG-GRS80
        5 => (6_378_137.0, 6_356_752.314_245), // WGS84
        6 => (MEAN_SPHERE_M, MEAN_SPHERE_M),
        7 => (
            major_m().unwrap_or(6_378_137.0),
            minor_m().unwrap_or(6_356_752.314),
        ),
        8 => (6_371_200.0, 6_371_200.0),
        9 => (6_377_563.396, 6_356_256.909), // OSGB 1936 / Airy 1830
        _ => (MEAN_SPHERE_M, MEAN_SPHERE_M),
    }
}

/// What [`resolve_earth_shape`] put in place of a shape-of-earth group it
/// could not read as stated, for a finding (#2004): where in §3 the octets
/// are, how many, what they say and what was used. `None` when the group was
/// read as stated, and for a template that does not read it.
///
/// Only the templates whose geometry takes the Earth from this group, 3.12,
/// 3.20, 3.30, 3.90 and 3.140, are asked: the others place their points by
/// latitude and longitude and never use the axes.
pub(crate) fn earth_shape_repair(template_number: u16, p: &[u8]) -> Option<EarthShapeRepair> {
    if !matches!(template_number, 12 | 20 | 30 | 90 | 140) || p.len() < 16 {
        return None;
    }
    // Section offsets: octet 15 is index 14, the first payload octet.
    let shape = p[0];
    let (major, minor) = resolve_earth_shape(p);
    let both = |what: &str| {
        if major == minor {
            format!("{what} of {major} m")
        } else {
            format!("{what} with axes {major} m and {minor} m")
        }
    };
    let missing = |scale: usize| read_scaled(p[scale], &p[scale + 1..scale + 5], 0).is_none();
    match shape {
        0 | 2 | 4..=6 | 8 | 9 => None,
        1 if missing(1) => Some(EarthShapeRepair {
            offset: 15,
            octets: 5,
            message: format!(
                "shape of the Earth 1 takes its radius from octets 16-20, which code it \
                 missing; the reader uses the {}",
                both("WMO mean sphere")
            ),
            found: "missing".to_string(),
            used: format!("{major} m"),
        }),
        3 | 7 if missing(6) || missing(11) => {
            let which = match (missing(6), missing(11)) {
                (true, true) => "both axes",
                (true, false) => "the major axis",
                _ => "the minor axis",
            };
            Some(EarthShapeRepair {
                offset: 20,
                octets: 10,
                message: format!(
                    "shape of the Earth {shape} takes its axes from octets 21-30, which code \
                     {which} missing; the reader uses WGS 84's in its place, axes of \
                     {major} m and {minor} m"
                ),
                found: format!("{which} missing"),
                used: format!("{major} m, {minor} m"),
            })
        }
        1 | 3 | 7 => None,
        v => {
            let what = match v {
                10 | 11 => "a shape this reader does not model",
                192..=254 => "reserved for local use",
                255 => "missing",
                _ => "reserved",
            };
            Some(EarthShapeRepair {
                offset: 14,
                octets: 1,
                message: format!(
                    "shape of the Earth {v} is {what} in Code Table 3.2; the reader uses \
                     the {}",
                    both("WMO mean sphere")
                ),
                found: v.to_string(),
                used: format!("{major} m"),
            })
        }
    }
}

/// A shape-of-earth group [`earth_shape_repair`] read in place of what it
/// states.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct EarthShapeRepair {
    /// Offset of the first octet concerned from the start of §3.
    pub(crate) offset: u64,
    /// How many octets.
    pub(crate) octets: u64,
    /// The finding's text.
    pub(crate) message: String,
    /// What the octets state.
    pub(crate) found: String,
    /// What the reader used.
    pub(crate) used: String,
}

/// Template 3.0 — regular latitude/longitude (equidistant cylindrical).
#[non_exhaustive]
#[derive(Debug, Clone, Copy)]
pub struct LatLonTemplate {
    /// Shape of the Earth (Code Table 3.2), which fixes the radius or the
    /// ellipsoid the template's coordinates are on.
    pub shape_of_earth: u8,
    /// Points along a parallel (`Ni`), as the octets state it. A reduced
    /// lat/lon grid codes it missing (all bits set) and gives each row's
    /// count in §3's list instead; read the grid's shape from
    /// [`GridDefinitionSection::dimensions`] and
    /// [`GridDefinitionSection::points_per_row`] rather than from here.
    pub ni: u32,
    /// Points along a meridian (`Nj`).
    pub nj: u32,
    /// Latitude of the first scanned point (`La1`), degrees.
    pub la1: f64,
    /// Longitude of the first scanned point (`Lo1`), degrees.
    pub lo1: f64,
    /// Latitude of the last scanned point (`La2`), degrees.
    pub la2: f64,
    /// Longitude of the last scanned point (`Lo2`), degrees.
    pub lo2: f64,
    /// i-direction increment in degrees, or `None` when the resolution flags
    /// say it is not given.
    pub di: Option<f64>,
    /// j-direction increment in degrees, or `None` when the resolution flags
    /// say it is not given.
    pub dj: Option<f64>,
    /// Resolution and component flags (Flag Table 3.3).
    pub resolution_flags: u8,
    /// Scanning-mode flags (Flag Table 3.4), which fix the order of the points.
    pub scanning_mode: u8,
}

/// Template 3.1 — rotated latitude/longitude. Shares the 3.0 latitude/
/// longitude layout, then appends the projection's southern-pole position
/// and an IEEE angle of rotation (COSMO, DWD/ECMWF limited-area runs).
#[non_exhaustive]
#[derive(Debug, Clone, Copy)]
pub struct RotatedLatLonTemplate {
    /// Shape of the Earth (Code Table 3.2), which fixes the radius or the
    /// ellipsoid the template's coordinates are on.
    pub shape_of_earth: u8,
    /// Points along a parallel (`Ni`).
    pub ni: u32,
    /// Points along a meridian (`Nj`).
    pub nj: u32,
    /// Latitude of the first scanned point (`La1`), degrees.
    pub la1: f64,
    /// Longitude of the first scanned point (`Lo1`), degrees.
    pub lo1: f64,
    /// Latitude of the last scanned point (`La2`), degrees.
    pub la2: f64,
    /// Longitude of the last scanned point (`Lo2`), degrees.
    pub lo2: f64,
    /// i-direction increment in degrees, or `None` when the resolution flags
    /// say it is not given.
    pub di: Option<f64>,
    /// j-direction increment in degrees, or `None` when the resolution flags
    /// say it is not given.
    pub dj: Option<f64>,
    /// Resolution and component flags (Flag Table 3.3).
    pub resolution_flags: u8,
    /// Scanning-mode flags (Flag Table 3.4), which fix the order of the points.
    pub scanning_mode: u8,
    /// Latitude of the southern pole of projection (degrees).
    pub south_pole_lat: f64,
    /// Longitude of the southern pole of projection (degrees).
    pub south_pole_lon: f64,
    /// Angle of rotation of the projection about the new polar axis (degrees).
    pub angle_of_rotation: f64,
}

/// Template 3.10 — Mercator projection. Grid lengths Di/Dj are in metres at
/// the intersection latitude `lad` (occasionally seen in oceanographic
/// products).
#[non_exhaustive]
#[derive(Debug, Clone, Copy)]
pub struct MercatorTemplate {
    /// Shape of the Earth (Code Table 3.2), which fixes the radius or the
    /// ellipsoid the template's coordinates are on.
    pub shape_of_earth: u8,
    /// Points along a parallel (`Ni`).
    pub ni: u32,
    /// Points along a meridian (`Nj`).
    pub nj: u32,
    /// Latitude of the first scanned point (`La1`), degrees.
    pub la1: f64,
    /// Longitude of the first scanned point (`Lo1`), degrees.
    pub lo1: f64,
    /// Latitude at which the projection intersects the Earth — where Di and
    /// Dj are specified.
    pub lad: f64,
    /// Latitude of the last scanned point (`La2`), degrees.
    pub la2: f64,
    /// Longitude of the last scanned point (`Lo2`), degrees.
    pub lo2: f64,
    /// Orientation of the grid: angle between i-direction and the equator.
    pub orientation: f64,
    /// i-direction grid spacing in metres.
    pub di_metres: f64,
    /// j-direction grid spacing in metres.
    pub dj_metres: f64,
    /// Resolution and component flags (Flag Table 3.3).
    pub resolution_flags: u8,
    /// Scanning-mode flags (Flag Table 3.4), which fix the order of the points.
    pub scanning_mode: u8,
}

/// Template 3.20 — polar stereographic projection (NCEP NDGD analyses,
/// sea-ice products).
#[non_exhaustive]
#[derive(Debug, Clone, Copy)]
pub struct PolarStereographicTemplate {
    /// Shape of the Earth (Code Table 3.2), which fixes the radius or the
    /// ellipsoid the template's coordinates are on.
    pub shape_of_earth: u8,
    /// Radius of the sphere to project on, resolved from the earth-shape fields.
    pub earth_radius_m: f64,
    /// Points along the projection plane's x axis (`Nx`).
    pub nx: u32,
    /// Points along the projection plane's y axis (`Ny`).
    pub ny: u32,
    /// Latitude of the first scanned point (`La1`), degrees.
    pub la1: f64,
    /// Longitude of the first scanned point (`Lo1`), degrees.
    pub lo1: f64,
    /// Latitude where Dx and Dy are specified.
    pub lad: f64,
    /// Orientation of the grid — longitude of the meridian parallel to the
    /// y-axis (LoV).
    pub lov: f64,
    /// i-direction grid spacing in metres, at the latitude of true scale.
    pub dx_metres: f64,
    /// j-direction grid spacing in metres, at the latitude of true scale.
    pub dy_metres: f64,
    /// Resolution and component flags (Flag Table 3.3).
    pub resolution_flags: u8,
    /// Projection-center flags (Flag Table 3.5): which pole the plane touches,
    /// and whether the projection is bi-polar.
    pub projection_centre: u8,
    /// `true` when the south pole is on the projection plane (projection-center
    /// flag bit 1 set); `false` → north pole.
    pub south_pole: bool,
    /// Scanning-mode flags (Flag Table 3.4), which fix the order of the points.
    pub scanning_mode: u8,
}

/// Template 3.90 — space view perspective / orthographic (geostationary
/// satellite imagery). Carries the sub-satellite point and camera geometry
/// rather than corner lat/lon, so it has no `bounds()`.
#[non_exhaustive]
#[derive(Debug, Clone, Copy)]
pub struct SpaceViewTemplate {
    /// Shape of the Earth (Code Table 3.2), which fixes the radius or the
    /// ellipsoid the template's coordinates are on.
    pub shape_of_earth: u8,
    /// Ellipsoid semi-major / semi-minor axes in metres, resolved from the
    /// shape-of-earth group. Geostationary geolocation is ellipsoidal (GOES
    /// uses GRS80, Meteosat WGS84), unlike the spherical projectors.
    pub r_eq: f64,
    /// Polar radius in metres.
    pub r_pol: f64,
    /// Points along the projection plane's x axis (`Nx`).
    pub nx: u32,
    /// Points along the projection plane's y axis (`Ny`).
    pub ny: u32,
    /// Latitude of the sub-satellite point (degrees).
    pub lap: f64,
    /// Longitude of the sub-satellite point (degrees).
    pub lop: f64,
    /// Apparent diameter of the Earth in grid lengths, X- and Y-direction.
    pub dx: u32,
    /// Apparent diameter of the Earth in grid lengths, Y-direction.
    pub dy: u32,
    /// X/Y coordinate of the sub-satellite point, in grid lengths (the raw
    /// 10⁻³-grid-length integers divided down to whole grid lengths).
    pub xp: f64,
    /// Y coordinate of the sub-satellite point, in grid lengths.
    pub yp: f64,
    /// Orientation of the grid (degrees).
    pub orientation: f64,
    /// Altitude of the camera from the Earth's center, in units of the
    /// Earth's radius × 10⁶; `None` for the all-ones missing sentinel.
    pub nr: Option<u32>,
    /// X/Y coordinate of the origin of the sector image, in grid lengths.
    pub xo: u32,
    /// Y coordinate of the origin of the sector image, in grid lengths.
    pub yo: u32,
    /// Resolution and component flags (Flag Table 3.3).
    pub resolution_flags: u8,
    /// Scanning-mode flags (Flag Table 3.4), which fix the order of the points.
    pub scanning_mode: u8,
}

/// Template 3.30 — Lambert Conformal projection.
#[non_exhaustive]
#[derive(Debug, Clone, Copy)]
pub struct LambertTemplate {
    /// Shape of the Earth (Code Table 3.2), which fixes the radius or the
    /// ellipsoid the template's coordinates are on.
    pub shape_of_earth: u8,
    /// Radius of the sphere to project on, resolved from the earth-shape fields.
    pub earth_radius_m: f64,
    /// Points along the projection plane's x axis (`Nx`).
    pub nx: u32,
    /// Points along the projection plane's y axis (`Ny`).
    pub ny: u32,
    /// Latitude of the first scanned point (`La1`), degrees.
    pub la1: f64,
    /// Longitude of the first scanned point (`Lo1`), degrees.
    pub lo1: f64,
    /// Latitude where Dx and Dy are specified.
    pub lad: f64,
    /// Longitude of meridian parallel to y-axis.
    pub lov: f64,
    /// i-direction grid spacing in metres, at the latitude of true scale.
    pub dx_metres: f64,
    /// j-direction grid spacing in metres, at the latitude of true scale.
    pub dy_metres: f64,
    /// First standard parallel (`Latin1`), degrees.
    pub latin1: f64,
    /// Second standard parallel (`Latin2`), degrees.
    pub latin2: f64,
    /// Resolution and component flags (Flag Table 3.3).
    pub resolution_flags: u8,
    /// Projection-center flags (Flag Table 3.5): which pole the plane touches,
    /// and whether the projection is bi-polar.
    pub projection_centre: u8,
    /// Scanning-mode flags (Flag Table 3.4), which fix the order of the points.
    pub scanning_mode: u8,
}

/// Template 3.40 — Gaussian latitude/longitude (regular or reduced).
#[non_exhaustive]
#[derive(Debug, Clone, Copy)]
pub struct GaussianTemplate {
    /// Shape of the Earth (Code Table 3.2), which fixes the radius or the
    /// ellipsoid the template's coordinates are on.
    pub shape_of_earth: u8,
    /// `None` for reduced grids — the row width varies and lives in the
    /// optional list of numbers at the end of the section.
    pub ni: Option<u32>,
    /// Points along a meridian (`Nj`).
    pub nj: u32,
    /// Latitude of the first scanned point (`La1`), degrees.
    pub la1: f64,
    /// Longitude of the first scanned point (`Lo1`), degrees.
    pub lo1: f64,
    /// Latitude of the last scanned point (`La2`), degrees.
    pub la2: f64,
    /// Longitude of the last scanned point (`Lo2`), degrees.
    pub lo2: f64,
    /// `None` for reduced grids (no constant Di).
    pub di: Option<f64>,
    /// Number of parallels between a pole and the equator.
    pub n_parallels: u32,
    /// Resolution and component flags (Flag Table 3.3).
    pub resolution_flags: u8,
    /// Scanning-mode flags (Flag Table 3.4), which fix the order of the points.
    pub scanning_mode: u8,
    /// True if the section carries a non-empty optional list of numbers,
    /// indicating a reduced (per-row) grid.
    pub is_reduced: bool,
    /// True when the `PL` list marks this an **octahedral** reduced grid
    /// (ECMWF's `O1280`) rather than a classic one (`N320`). Always false for
    /// a regular Gaussian grid, which carries no list.
    ///
    /// Classified at parse time from the row widths, which
    /// [`GridDefinitionSection::row_widths`] now keeps as well — the decode
    /// path (#503) is the consumer that took that trade, and the section is no
    /// longer `Copy` for it. The flag stays because the classification rule is
    /// eccodes' and belongs next to the parse, not at every call site.
    pub is_octahedral: bool,
}

/// Template 3.50 — spherical harmonic coefficients.
///
/// Not a grid: the message carries spectral coefficients truncated at the
/// pentagonal resolution `(J, K, M)`, so there are no `Ni`/`Nj` and no corner
/// coordinates. WMO defines rhomboidal and trapezoidal truncations as well, and
/// only a triangular one (`J = K = M`) is decoded. Rendering runs the coefficients
/// through the inverse spherical-harmonic transform
/// ([`Grib2Reader::synthesize_spectral_global`](crate::Grib2Reader::synthesize_spectral_global));
/// this template exists so spectral messages parse their truncation metadata
/// and decode to coefficients rather than surfacing as an unsupported grid.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SphericalHarmonicTemplate {
    /// `J` — pentagonal resolution parameter (octets 15–18).
    pub j: u32,
    /// `K` — pentagonal resolution parameter (octets 19–22).
    pub k: u32,
    /// `M` — pentagonal resolution parameter (octets 23–26).
    pub m: u32,
    /// Spectral data representation type (octet 27) — Code Table 3.6
    /// (`1` = the associated Legendre functions of the first kind).
    pub spectral_type: u8,
    /// Spectral data representation mode (octet 28) — Code Table 3.7
    /// (`1` = the complex coefficients stored for `m ≥ 0`).
    pub spectral_mode: u8,
}

/// Templates 3.61 / 3.62 / 3.63 — bi-Fourier spectral coefficients for
/// limited-area (ACCORD / ALADIN / AROME) spectral models, on a Mercator
/// (3.61), polar-stereographic (3.62), or Lambert (3.63) modeling subdomain.
///
/// Not a grid: like spherical harmonics (3.50) the message carries spectral
/// coefficients — here 4-tuples per bi-Fourier `(i, j)` wavenumber pair —
/// truncated at the resolution `(N, M)`, so there is no `Ni`/`Nj` and no corner
/// coordinates. Only the four leading fields shared by all three templates (the
/// `template.3.bf.def` head) are parsed; the projection tail that follows is not
/// needed to decode the coefficients (§5.53), which is the only thing this
/// template exists to support today (there is no inverse bi-Fourier transform to
/// render the field). The three template numbers differ only in that discarded
/// projection tail, so they share one parsed representation.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BiFourierTemplate {
    /// Spectral data representation type (octet 15) — Code Table 3.6.
    pub spectral_type: u8,
    /// `N` — bi-Fourier resolution parameter in the `i` (zonal) direction
    /// (octets 16–19), the `bif_i` of eccodes' `DataG2BifourierPacking`.
    pub bif_i: u32,
    /// `M` — bi-Fourier resolution parameter in the `j` (meridional) direction
    /// (octets 20–23), the `bif_j` of eccodes' `DataG2BifourierPacking`.
    pub bif_j: u32,
    /// Type of bi-Fourier truncation (octet 24) — Code Table 3.25
    /// (`77` = rectangle, `88` = ellipse, `99` = diamond). Drives the
    /// coefficient traversal shape.
    pub truncation_type: u8,
}

/// Template 3.12 — transverse Mercator. The UTM / British National Grid
/// construction: the projection cylinder wraps along a meridian rather than
/// the equator, with a scale factor at that meridian and false easting and
/// northing offsets.
///
/// Three things make it unlike the other projected templates in this module:
///
/// * The grid corners are **projection coordinates in metres** (`X1`..`Y2`),
///   not latitudes and longitudes, so [`GridDefinitionSection::bounds`]
///   reports the reference point and its offsets instead.
/// * Every linear field is in units of 10^-2 m, where 3.10/3.20/3.30 use
///   10^-3 m, and all but `Di`/`Dj` are signed.
/// * The scale factor is an IEEE 32-bit float rather than a scaled integer,
///   so it is the message, not this parser, that rounds `0.9996012717` to
///   `0.99960124`.
#[non_exhaustive]
#[derive(Debug, Clone, Copy)]
pub struct TransverseMercatorTemplate {
    /// Shape of the Earth (Code Table 3.2), which fixes the radius or the
    /// ellipsoid the template's coordinates are on.
    pub shape_of_earth: u8,
    /// Semi-major and semi-minor axes in metres, from `resolve_earth_shape`.
    /// Both are carried rather than a single mean radius: the Krüger series
    /// this feeds is exact on the spheroid and degenerates to the spherical
    /// formulae when they are equal, so there is nothing to gain by averaging
    /// them first — and a UKV grid on Airy 1830 lands about 2.8 km out if you
    /// do.
    pub earth_major_m: f64,
    /// Semi-minor axis in metres, when `shape_of_earth` names an ellipsoid.
    pub earth_minor_m: f64,
    /// Points along a parallel (`Ni`).
    pub ni: u32,
    /// Points along a meridian (`Nj`).
    pub nj: u32,
    /// `LaR` / `LoR` — the reference point the cylinder is tangent at, in
    /// degrees. Both are sign-magnitude, longitude included.
    pub lat_ref: f64,
    /// `LoR` — the reference longitude (the central meridian), degrees.
    pub lon_ref: f64,
    /// Resolution and component flags (Flag Table 3.3).
    pub resolution_flags: u8,
    /// `m` — scale factor at the reference meridian.
    pub scale_factor: f64,
    /// `XR` / `YR` — false easting and northing in metres.
    pub false_easting_m: f64,
    /// `YR` — false northing in metres.
    pub false_northing_m: f64,
    /// Scanning-mode flags (Flag Table 3.4), which fix the order of the points.
    pub scanning_mode: u8,
    /// `Di` / `Dj` — grid spacing in metres.
    pub di_metres: f64,
    /// j-direction grid spacing in metres.
    pub dj_metres: f64,
    /// `X1`..`Y2` — first and last grid point in projection metres.
    pub x1_metres: f64,
    /// `Y1` — the first grid point's northing in projection metres.
    pub y1_metres: f64,
    /// `X2` — the last grid point's easting in projection metres.
    pub x2_metres: f64,
    /// `Y2` — the last grid point's northing in projection metres.
    pub y2_metres: f64,
}

/// Template 3.140 — Lambert azimuthal equal-area. The plane is tangent at one
/// point and area is preserved exactly, which is why Europe's statistical grids
/// (ETRS89-LAEA, EPSG:3035) and the CEMS/EFAS flood archive use it, along with
/// EUMETSAT OSI SAF sea-ice products.
///
/// Unlike §3.12 the corners are geographic, so `La1`/`Lo1` are a real first grid
/// point. Shared with §3.12, though, is that every angular field is signed
/// sign-magnitude — longitude included. The grid lengths here are millimetres,
/// the same as 3.10/3.20/3.30 and *not* the same as 3.12.
#[non_exhaustive]
#[derive(Debug, Clone, Copy)]
pub struct LambertAzimuthalTemplate {
    /// Shape of the Earth (Code Table 3.2), which fixes the radius or the
    /// ellipsoid the template's coordinates are on.
    pub shape_of_earth: u8,
    /// Semi-major and semi-minor axes in metres. Both are carried, not a mean
    /// radius: eccodes projects an oblate §3.140 on the true spheroid, and the
    /// mean-radius approximation is 13.5 km out over the EFAS domain.
    pub earth_major_m: f64,
    /// Semi-minor axis in metres, when `shape_of_earth` names an ellipsoid.
    pub earth_minor_m: f64,
    /// Points along the projection plane's x axis (`Nx`).
    pub nx: u32,
    /// Points along the projection plane's y axis (`Ny`).
    pub ny: u32,
    /// Latitude of the first scanned point (`La1`), degrees.
    pub la1: f64,
    /// Longitude of the first scanned point (`Lo1`), degrees.
    pub lo1: f64,
    /// The tangent point: `standardParallel` is its latitude, `centralLongitude`
    /// its longitude. Both in degrees.
    pub standard_parallel: f64,
    /// The tangent point's longitude, degrees.
    pub central_longitude: f64,
    /// Resolution and component flags (Flag Table 3.3).
    pub resolution_flags: u8,
    /// i-direction grid spacing in metres, at the latitude of true scale.
    pub dx_metres: f64,
    /// j-direction grid spacing in metres, at the latitude of true scale.
    pub dy_metres: f64,
    /// Scanning-mode flags (Flag Table 3.4), which fix the order of the points.
    pub scanning_mode: u8,
}

/// GRIB2 §3.150 — the HEALPix grid.
///
/// Unlike every other gridded template this is not a raster: the field is a
/// single list of `12·Nside²` equal-area pixels with no `(ni, nj)`, so
/// [`GridDefinitionSection::dimensions`] reports `None` and the layout is the
/// pixel count alone. Placing a pixel is `fieldglass_core::healpix`'s job.
#[non_exhaustive]
#[derive(Debug, Clone, Copy)]
pub struct HealpixTemplate {
    /// Shape of the Earth (Code Table 3.2), which fixes the radius or the
    /// ellipsoid the template's coordinates are on.
    pub shape_of_earth: u8,
    /// Resolution and component flags (Flag Table 3.3).
    pub resolution_flags: u8,
    /// Pixels along one side of each of the twelve base pixels. The field has
    /// `12·Nside²` points.
    pub nside: u32,
    /// Longitude of the center line of the first rhomboid, degrees, as the
    /// message states it (octets 36-39): carried rather than assumed. The grid
    /// Górski et al. define has it at 45. WMO's note to the octet makes it a
    /// stated value, not a fixed one, so a message stating another describes
    /// that grid turned in longitude by the difference, and the field is
    /// placed that way
    /// ([`fieldglass_core::healpix::resample_to_global_rotated`]).
    pub lon_first: f64,
    /// Code table 3.8 — where in its cell a value sits. 4 is "at the centre",
    /// which is what HEALPix means and what every real message states.
    pub grid_point_position: u8,
    /// `true` for NESTED (code table 3.12 code 1), `false` otherwise: RING
    /// (code 0), or an ordering this build does not read, which
    /// [`Self::placement_refusal`] refuses and [`Self::ordering`] holds. A
    /// NESTED grid whose `Nside` is not a power of two is `true` here and
    /// refused by [`Self::placement_refusal`] too.
    pub nested: bool,
    /// The ordering as the message states it (code table 3.12, octet 41): 0
    /// RING, 1 NESTED. Any other value is recorded rather than refused when
    /// the message is read, so the file opens and its other messages are
    /// readable; [`Self::placement_refusal`] says why such a grid is not
    /// placed (#2279).
    pub ordering: u8,
    /// Scanning-mode flags (Flag Table 3.13, HEALPix scanning mode), which fix
    /// the order of the points.
    pub scanning_mode: u8,
}

impl HealpixTemplate {
    /// Number of pixels the field carries: `12·Nside²`.
    pub fn npix(&self) -> u64 {
        fieldglass_core::healpix::npix(self.nside)
    }

    /// Why the field cannot be placed, or `None` when it can (#2061).
    ///
    /// The values still decode either way; only where they land is refused.
    /// Four statements of the template change where the pixels are, and each
    /// is refused rather than drawn as the standard grid would be:
    ///
    /// - An ordering other than RING (0) or NESTED (1), code table 3.12. Codes
    ///   192 to 254 are for local use, which is valid and not read here; the
    ///   table reserves 2 to 191, and 255 is missing. NESTED with an `Nside`
    ///   that is not a power of two is damage: that ordering exists only on
    ///   such an `Nside` (#2279). This is checked first.
    /// - `Lo` coded missing (all ones, WMO Manual on Codes 92.1.4). Read as a
    ///   number it would turn the grid by about 4250°, which is a guess.
    /// - A grid point position other than 4, the pixel centers (code table
    ///   3.8). Nothing here places a value at a vertex or a side's midpoint.
    /// - A scanning mode other than 0 (flag table 3.13). Its three defined bits
    ///   reverse or transpose the pixel order, which no oracle here checks;
    ///   bits 4-8 are reserved and must be 0.
    ///
    /// A value a code table reserves or codes missing is damage
    /// ([`FieldglassError::Parse`]); a defined value this build does not place
    /// is [`FieldglassError::UnsupportedSection`]. Those two are the only
    /// kinds returned, so a caller can tell damage from a statement this
    /// build does not place by [`FieldglassError::kind`] alone. Damage
    /// arrives wrapped, naming the rule it breaks (#2004).
    ///
    /// "Reserves" means in the edition of the tables this build knows (WMO
    /// GRIB2 tables version 37), which is the edition this answers for. A
    /// message whose §1 states a newer one may use a value that edition
    /// defines.
    /// [`Grib2Message::placement_refusal`](crate::Grib2Message::placement_refusal)
    /// answers for the message's own edition, and there a value reserved in
    /// version 37 is [`FieldglassError::UnsupportedSection`] when the message
    /// states a newer version, the experimental tables (0) or local tables
    /// only (255) (#1061, #2156).
    pub fn placement_refusal(&self) -> Option<FieldglassError> {
        self.placement_refusal_in(Tables::KNOWN)
    }

    /// [`Self::placement_refusal`] for a message that follows `tables`.
    pub(crate) fn placement_refusal_in(&self, tables: Tables) -> Option<FieldglassError> {
        // Why a value the known edition reserves may be valid here, if it may.
        let why = tables.reserved_may_be_defined();
        let version = Tables::KNOWN_VERSION;
        if let Some(refusal) = self.ordering_refusal(why.as_deref()) {
            return Some(refusal);
        }
        if self.lon_first == U32_MISSING as f64 / 1.0e6 {
            return Some(
                FieldglassError::Parse(
                    "GDS template 3.150 codes Lo, the longitude of the first rhomboid, as \
                 missing, so the HEALPix grid cannot be placed"
                        .to_string(),
                )
                .citing(&crate::rules::CODE_TABLE),
            );
        }
        match self.grid_point_position {
            4 => {}
            p @ (0..=5 | 192..=254) => {
                return Some(FieldglassError::UnsupportedSection(format!(
                    "GDS template 3.150 states grid point position {p} (code table 3.8); \
                     only 4, values at the pixel centers, can be placed"
                )));
            }
            p @ 6..=191 if why.is_some() => {
                return Some(FieldglassError::UnsupportedSection(format!(
                    "GDS template 3.150 states grid point position {p}, reserved in code \
                     table 3.8 as of version {version} of the GRIB2 tables; {}, and only \
                     4, values at the pixel centers, can be placed",
                    why.unwrap_or_default()
                )));
            }
            p => {
                return Some(
                    FieldglassError::Parse(format!(
                        "GDS template 3.150 states grid point position {p}, which code table 3.8 \
                     reserves or codes missing, so the HEALPix grid cannot be placed"
                    ))
                    .citing(&crate::rules::CODE_TABLE),
                );
            }
        }
        match self.scanning_mode {
            0 => None,
            m if m & 0x1F != 0 && why.is_some() => {
                Some(FieldglassError::UnsupportedSection(format!(
                    "GDS template 3.150 states scanning mode {m:#010b}, which sets bits \
                     reserved in flag table 3.13 as of version {version} of the GRIB2 \
                     tables; {}, and only 0, the standard pixel order, can be placed",
                    why.unwrap_or_default()
                )))
            }
            m if m & 0x1F != 0 => Some(
                FieldglassError::Parse(format!(
                    "GDS template 3.150 states scanning mode {m:#010b}, which sets bits flag \
                 table 3.13 reserves, so the HEALPix grid cannot be placed"
                ))
                .citing(&crate::rules::CODE_TABLE),
            ),
            m => Some(FieldglassError::UnsupportedSection(format!(
                "GDS template 3.150 states scanning mode {m:#010b} (flag table 3.13); only \
                 0, the standard pixel order, can be placed"
            ))),
        }
    }

    /// Why the ordering cannot be read, or `None` for RING and NESTED. `why`
    /// is the reason a value the known tables reserve may be defined in the
    /// message's own edition, if it may be.
    fn ordering_refusal(&self, why: Option<&str>) -> Option<FieldglassError> {
        match self.ordering {
            // NESTED is a quadtree over each base face, so it exists only for
            // a power-of-two Nside; RING works for any. Refused rather than
            // left to fail pixel by pixel, which would render as an empty
            // field rather than as a malformed message. The pixel count is
            // still defined, so the values decode. The value 1 is one code
            // table 3.12 defines, so the rule broken is not the code-table
            // one but the template's: it allows NESTED only on such an Nside.
            1 if !self.nside.is_power_of_two() => Some(
                FieldglassError::Parse(format!(
                    "GDS template 3.150 states nested ordering with Nside {}, which is not a \
                     power of two",
                    self.nside
                ))
                .citing(&crate::rules::SECTION_OTHER),
            ),
            0 | 1 => None,
            // Code table 3.12 reserves 192 to 254 for local use: valid, and
            // not read here (#1061).
            local @ 192..=254 => Some(FieldglassError::UnsupportedSection(format!(
                "GDS template 3.150 states ordering {local}, which code table 3.12 \
                 reserves for local use; only ring (0) and nested (1) are read"
            ))),
            reserved @ 2..=191 if why.is_some() => {
                Some(FieldglassError::UnsupportedSection(format!(
                    "GDS template 3.150 states ordering {reserved}, reserved in code table \
                     3.12 as of version {} of the GRIB2 tables; {}, and only ring (0) and \
                     nested (1) are read",
                    Tables::KNOWN_VERSION,
                    why.unwrap_or_default()
                )))
            }
            other => Some(
                FieldglassError::Parse(format!(
                    "GDS template 3.150 states ordering {other}, which is neither ring (0) nor \
                     nested (1)"
                ))
                .citing(&crate::rules::CODE_TABLE),
            ),
        }
    }

    /// What to tell a reader whose field is drawn turned from the standard
    /// grid, or `None` when it is not (#2103).
    ///
    /// A field is placed turned eastward by `Lo − 45` (#2061), and nothing on
    /// the map shows that, so this says so: the `Lo` the message states, and
    /// how far and which way the grid is turned, the shorter way round (a turn
    /// of exactly 180° reads east). When `Lo` is exactly 0 it adds a second
    /// sentence. The eccodes GRIB2 sample carries 0, and eccodes up to 2.44
    /// placed such files as if they stated 45 (ECC-2162), so a file written
    /// from the sample may hold data meant for the standard grid. Nothing in
    /// the message tells the two apart; a value other than 0 or 45 cannot come
    /// from the sample.
    ///
    /// `None` for a grid stating 45, or any value a whole number of turns from
    /// it, which lands as the standard grid does, and for a grid
    /// [`placement_refusal`](Self::placement_refusal) refuses, which is drawn
    /// nowhere. The reader's prose, for showing; it may be reworded.
    pub fn turned_note(&self) -> Option<String> {
        if self.placement_refusal().is_some() {
            return None;
        }
        // The same reduction `resample_to_global_rotated` makes, so the note
        // and the placement cannot disagree about whether there is a turn.
        let east =
            (self.lon_first - fieldglass_core::healpix::STANDARD_LON_FIRST_DEG).rem_euclid(360.0);
        if east == 0.0 {
            return None;
        }
        let (by, way) = if east <= 180.0 {
            (east, "east")
        } else {
            (360.0 - east, "west")
        };
        let mut note = format!(
            "this HEALPix grid states {}° as the longitude of its first rhomboid's \
             center line, where the standard grid has 45°, so it is drawn turned {}° {way}.",
            degrees(self.lon_first),
            degrees(by),
        );
        if self.lon_first == 0.0 {
            note.push_str(
                " Files written from the eccodes GRIB2 sample often state 0° by mistake; \
                 the data in such a file belongs on the standard grid, 45° east of where \
                 it is drawn.",
            );
        }
        Some(note)
    }
}

/// Degrees to the microdegree `Lo` is stated in, without trailing zeros:
/// `100.5`, `0.000001`, `45`. Every value given here is at least 0.
fn degrees(value: f64) -> String {
    format!("{value:.6}")
        .trim_end_matches('0')
        .trim_end_matches('.')
        .to_string()
}

/// GRIB2 §3.101 — the general unstructured grid, which ICON is published on.
///
/// The template carries no coordinates at all. It names a mesh by a 16-byte
/// UUID and a grid number, and names which of the mesh's point sets the
/// values sit on by the reference number (cell centers, vertices and edge
/// midpoints are each their own set; which number is which is the originating
/// center's convention, not WMO's). The positions come from outside the
/// message: for DWD, the CLAT and CLON messages on the same grid
/// ([`crate::Grib2Message::unstructured_coordinate`]), see ADR-0019.
///
/// The values decode as one row of [`Self::number_of_points`] cells:
/// [`GridDefinitionSection::dimensions`] reports `(N, 1)`, so statistics and a
/// matrix export need no coordinates. The row is the order the message stores
/// its points in, which is the order of the grid's own point list; it is not a
/// row of a raster and has no neighbors across it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct UnstructuredTemplate {
    /// Shape of the Earth (Code Table 3.2), octet 15. The only octet of the
    /// usual shape block this template has: it states no radius or axes.
    pub shape_of_earth: u8,
    /// Number of the grid used, as the originating center numbers its grids
    /// (`numberOfGridUsed`, octets 16-18). DWD's ICON-D2 grid is 47.
    pub number_of_grid_used: u32,
    /// Which of the mesh's point sets the values are on
    /// (`numberOfGridInReference`, octet 19). DWD's cell-center fields and
    /// their CLAT and CLON are on 1.
    pub number_of_grid_in_reference: u8,
    /// The horizontal grid's UUID (`uuidOfHGrid`, octets 20-35), as stored.
    pub uuid_of_h_grid: [u8; 16],
    /// How many points the values are on: §3's own count (octets 7-10),
    /// repeated here so the template is the whole of what names the grid.
    pub number_of_points: u32,
}

/// Parsed template payload. Templates outside the supported set surface as
/// `Unsupported` so callers can still expose section-header fields and a
/// useful name without erroring out.
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub enum GridTemplate {
    /// §3.0 — regular latitude/longitude.
    LatLon(LatLonTemplate),
    /// §3.1 — rotated latitude/longitude.
    RotatedLatLon(RotatedLatLonTemplate),
    /// §3.10 — Mercator.
    Mercator(MercatorTemplate),
    /// §3.12 — transverse Mercator.
    TransverseMercator(TransverseMercatorTemplate),
    /// §3.20 — polar stereographic.
    PolarStereographic(PolarStereographicTemplate),
    /// §3.30 — Lambert conformal.
    Lambert(LambertTemplate),
    /// §3.140 — Lambert azimuthal equal-area.
    LambertAzimuthal(LambertAzimuthalTemplate),
    /// §3.40 — Gaussian latitude/longitude.
    Gaussian(GaussianTemplate),
    /// §3.90 — space view (geostationary).
    SpaceView(SpaceViewTemplate),
    /// §3.50 — spherical-harmonic coefficients. Not a grid: the message stores
    /// the field's spectral coefficients.
    SphericalHarmonic(SphericalHarmonicTemplate),
    /// §3.51 — bi-Fourier coefficients on a limited-area domain.
    BiFourier(BiFourierTemplate),
    /// §3.150 — HEALPix.
    Healpix(HealpixTemplate),
    /// §3.101 — a general unstructured grid, such as ICON's. Names its grid
    /// and carries no coordinates.
    Unstructured(UnstructuredTemplate),
    /// A template this build does not model, carrying its number so a caller
    /// can name it.
    Unsupported(u16),
}

/// Parsed contents of the Grid Definition Section.
///
/// Not `Copy`: [`Self::row_widths`] owns the `PL` list of a reduced grid, which
/// is one entry per row and so cannot be a fixed-size field. The section is
/// parsed once per message and cloned nowhere on a hot path (#503).
#[non_exhaustive]
#[derive(Debug, Clone)]
pub struct GridDefinitionSection {
    /// Length of §3 in bytes, from its own 4-octet length prefix.
    pub section_length: u32,
    /// Source of the grid definition (Code Table 3.0). 0 means the template
    /// below defines it; anything else means it is defined outside the message.
    pub source: u8,
    /// Number of grid points the section declares for itself (§3 octets 7-10).
    /// Cross-checked against the template's own geometry — `Ni × Nj`, or
    /// `sum(PL)` for a reduced grid — and a disagreement is a malformed
    /// message rather than something to reconcile. Not the §7 value count,
    /// which a bitmap makes smaller; that is
    /// [`crate::drs::DataRepresentationSection::num_data_points`].
    pub num_data_points: u32,
    /// Octet width of each entry in the optional point-count list; 0 when there
    /// is no list. Non-zero for a quasi-regular grid.
    pub optional_list_octet_size: u8,
    /// How to interpret the optional point-count list (Code Table 3.11).
    pub optional_list_interp: u8,
    /// Grid Definition Template number (Code Table 3.1), as the message states
    /// it — kept even for a template this build does not model.
    pub template_number: u16,
    /// The template, parsed, or [`GridTemplate::Unsupported`] carrying the
    /// number when this build does not model it.
    pub template: GridTemplate,
    /// §3's optional list of numbers, read as the `PL` row widths of a reduced
    /// grid — empty when the section carries no list, or one it does not
    /// describe (see `parse_optional_row_widths`).
    ///
    /// This is the raw list. Read it through [`Self::points_per_row`], which
    /// answers only where the list really is a per-row point count.
    pub row_widths: Vec<u32>,
    /// Where the section starts in the file, for a finding about it; 0 until
    /// the message walk sets it.
    pub(crate) section_offset: u64,
    /// A fingerprint of every octet the section declares after its 5-octet
    /// header: the grid as the file states it, whether or not it builds.
    ///
    /// What a declined grid carries in its geometry, so two that declare
    /// different grids do not align by their family name alone (#962).
    pub fingerprint: GridFingerprint,
}

impl LambertTemplate {
    /// The template as `core`'s projection parameters, with the scan sign
    /// applied to `Dx`/`Dy` the way every planar template needs. The one
    /// statement of them, read by [`Self::last_point`] and by the
    /// `GridGeometry` conversion.
    pub(crate) fn projection_params(&self) -> LambertParams {
        let (dx, dy) = signed_grid_increments(
            self.dx_metres,
            self.dy_metres,
            self.scanning_mode & 0x80 != 0,
            self.scanning_mode & 0x40 != 0,
        );
        LambertParams {
            earth_radius_m: self.earth_radius_m,
            ni: self.nx,
            nj: self.ny,
            lat_first: self.la1,
            lon_first: self.lo1,
            lad: self.lad,
            lov: self.lov,
            dx_metres: dx,
            dy_metres: dy,
            latin1: self.latin1,
            latin2: self.latin2,
        }
    }

    /// Geographic `(lat, lon)` of the last scanned grid point — the corner
    /// diagonally opposite the declared first point.
    ///
    /// §3.30 states no second corner (unlike §3.0, which carries La2/Lo2), so
    /// it is recovered the way `fieldglass-grib1` recovers its Lambert corner:
    /// forward-project the first point to plane metres, step `(Nx-1)·Dx` and
    /// `(Ny-1)·Dy` along the grid's own scan, and invert. `None` wherever
    /// `core` places no such point, so a grid nothing places has no corner.
    ///
    /// This asks the template's own parameters. [`GridDefinitionSection::bounds`]
    /// asks the section's `GridGeometry` conversion, which adds that
    /// conversion's own declines (an Earth that describes no body, #844).
    pub fn last_point(&self) -> Option<(f64, f64)> {
        derived_last_point(&GridGeometry::Lambert(self.projection_params()))
    }
}

impl LambertAzimuthalTemplate {
    /// The template as `core`'s projection parameters. §3.140 stores `Dx`/`Dy`
    /// as unsigned magnitudes with the direction in the scanning-mode flags,
    /// like every other planar template, so the sign is baked in here — read
    /// this rather than the raw fields, or a north-down grid walks the plane
    /// upward.
    pub fn projection_params(&self) -> LambertAzimuthalParams {
        let (dx, dy) = signed_grid_increments(
            self.dx_metres,
            self.dy_metres,
            self.scanning_mode & 0x80 != 0,
            self.scanning_mode & 0x40 != 0,
        );
        LambertAzimuthalParams {
            semi_major_m: self.earth_major_m,
            semi_minor_m: self.earth_minor_m,
            ni: self.nx,
            nj: self.ny,
            lat_first: self.la1,
            lon_first: self.lo1,
            standard_parallel: self.standard_parallel,
            central_longitude: self.central_longitude,
            dx_metres: dx,
            dy_metres: dy,
        }
    }

    /// Geographic `(lat, lon)` of the last scanned grid point. §3.140 states a
    /// real first point but no second one, so the corner is derived the same
    /// way §3.20 and §3.30 derive theirs.
    pub fn last_point(&self) -> Option<(f64, f64)> {
        derived_last_point(&GridGeometry::LambertAzimuthal(self.projection_params()))
    }
}

impl TransverseMercatorTemplate {
    /// The template as `core`'s projection parameters.
    ///
    /// Unlike every other planar template §3.12 states its origin in the plane
    /// (`X1`/`Y1`) rather than as a corner latitude, so there is no forward
    /// projection to do here — only the scan sign, which §3.12 keeps in the
    /// flags like the rest.
    pub fn projection_params(&self) -> TransverseMercatorParams {
        let (dx, dy) = signed_grid_increments(
            self.di_metres,
            self.dj_metres,
            self.scanning_mode & 0x80 != 0,
            self.scanning_mode & 0x40 != 0,
        );
        TransverseMercatorParams {
            semi_major_m: self.earth_major_m,
            semi_minor_m: self.earth_minor_m,
            ni: self.ni,
            nj: self.nj,
            lat_ref: self.lat_ref,
            lon_ref: self.lon_ref,
            scale_factor: self.scale_factor,
            false_easting_m: self.false_easting_m,
            false_northing_m: self.false_northing_m,
            x1_metres: self.x1_metres,
            y1_metres: self.y1_metres,
            dx_metres: dx,
            dy_metres: dy,
        }
    }
}

impl SpaceViewTemplate {
    /// The scan-angle grid §3.90 describes, as `core`'s projection parameters,
    /// or `None` for a message that describes no usable camera.
    ///
    /// §3.90 does not state scan angles: it states the Earth's *apparent
    /// diameter* in grid lengths (`Dx`/`Dy`) and the camera altitude `Nr` in
    /// units of the Earth's radius x 10^6, and the angles follow from them.
    /// `Nr <= 1` puts the camera at or below the surface, where the `asin`
    /// has no answer, and a zero apparent diameter has no scan increment;
    /// both are declined rather than turned into infinities. So is an Earth
    /// whose stated axes describe no body (a radius of zero, or a prolate
    /// pair): `r_pol / r_eq` is `NaN` on the first, and PROJ refuses both (#844).
    ///
    /// The row arithmetic is the subtle half. eccodes emits scan rows in
    /// reverse (`for iy = ny-1 .. 0`), so stored data row `k` is geometric row
    /// `(ny-1) - k`: `y0` is the angle of stored row 0 and the per-row step is
    /// negative, while the column loop is not reversed and keeps a positive
    /// step. Index `(i, j)` has to address the stored raster (`raw[j*ni + i]`),
    /// so matching eccodes' data order here is what keeps a reprojected image
    /// from coming out flipped in y.
    pub fn scan_grid(&self) -> Option<GeostationaryParams> {
        let nr = f64::from(self.nr?) / 1.0e6;
        if nr <= 1.0 || self.dx == 0 || self.dy == 0 || !is_oblate_spheroid(self.r_eq, self.r_pol) {
            return None;
        }
        let angular_size = 2.0 * (1.0 / nr).asin();
        let rx = angular_size / f64::from(self.dx);
        let ry = (self.r_pol / self.r_eq) * angular_size / f64::from(self.dy);

        // Scan-direction adjustment of the sub-satellite grid offset, matching
        // the eccodes space-view iterator so index 0 lands at the right angle.
        let i_scans_neg = self.scanning_mode & 0x80 != 0;
        let j_scans_pos = self.scanning_mode & 0x40 != 0;
        let xp_off = self.xp - f64::from(self.xo);
        let yp_off = self.yp - f64::from(self.yo);
        let xp_adj = if i_scans_neg {
            (f64::from(self.nx) - 1.0) - xp_off
        } else {
            xp_off
        };
        let yp_adj = if j_scans_pos {
            yp_off
        } else {
            (f64::from(self.ny) - 1.0) - yp_off
        };

        Some(GeostationaryParams {
            ni: self.nx,
            nj: self.ny,
            h_metres: nr * self.r_eq,
            r_eq: self.r_eq,
            r_pol: self.r_pol,
            sub_lon_deg: self.lop,
            sweep_x: true,
            x0: -xp_adj * rx,
            dx_rad: rx,
            y0: (f64::from(self.ny) - 1.0 - yp_adj) * ry,
            dy_rad: -ry,
        })
    }
}

impl PolarStereographicTemplate {
    /// The template as `core`'s projection parameters, scan-signed like
    /// [`LambertTemplate::projection_params`]. §3.20 states `LaD`, unlike
    /// GRIB1's fixed ±60°.
    pub(crate) fn projection_params(&self) -> PolarStereoParams {
        let (dx, dy) = signed_grid_increments(
            self.dx_metres,
            self.dy_metres,
            self.scanning_mode & 0x80 != 0,
            self.scanning_mode & 0x40 != 0,
        );
        PolarStereoParams {
            earth_radius_m: self.earth_radius_m,
            ni: self.nx,
            nj: self.ny,
            lat_first: self.la1,
            lon_first: self.lo1,
            lov: self.lov,
            lad: self.lad,
            dx_metres: dx,
            dy_metres: dy,
            south_pole: self.south_pole,
        }
    }

    /// Geographic `(lat, lon)` of the last scanned grid point. Same derivation
    /// as [`LambertTemplate::last_point`] — §3.20 likewise states only the
    /// first point.
    pub fn last_point(&self) -> Option<(f64, f64)> {
        derived_last_point(&GridGeometry::PolarStereo(self.projection_params()))
    }
}

/// The last scanned point of a planar grid, as `core` places it, with the
/// longitude normalized to the convention the declared first point uses (the
/// inverse is `lov + atan2(…)`, so a grid with `LoV` = 247° yields ~328°).
/// `None` wherever [`GridGeometry::forward`] declines the point.
///
/// Asked of the geometry rather than of the bare projector, so the corner the
/// section reports and the placement every host reads are one answer (#1011).
/// The projector's own `is_well_defined` measures the projection's plane, which
/// for polar stereographic is `2·R·k₀` and can be wider than the Earth the
/// message declares; `GridGeometry` also measures the step against that Earth
/// (#1002), and asks that the origin be a position one step can move. A grid
/// failing any of these is unplaceable, so it has no far corner either: the
/// derived corner of a 100 km grid on an 80 km Earth, or of a grid with a zero
/// step, is a position for a grid nothing positions.
fn derived_last_point(geom: &GridGeometry) -> Option<(f64, f64)> {
    let (ni, nj) = geom.dims()?;
    geom.forward(ni.checked_sub(1)?, nj.checked_sub(1)?)
        .map(|(lat, lon)| (lat, normalize_lon(lon)))
}

impl GridDefinitionSection {
    /// The `PL` row widths of a reduced grid, or `None` for a grid whose rows
    /// are all `Ni` wide. Mirrors `fieldglass_grib1::GridDescription::points_per_row`.
    ///
    /// Answers only where the list really is a per-row point count:
    ///
    /// * the template is a reduced Gaussian one (3.40 with `Ni` missing) or a
    ///   reduced lat/lon one (3.0 with `Ni` missing, eccodes' `reduced_ll`);
    /// * the list holds exactly `Nj` entries — a list of any other length
    ///   describes a grid this does not understand, the same gate
    ///   [`GaussianTemplate::is_octahedral`] is classified behind;
    /// * §3's interpretation of the list (octet 12, Code Table 3.11) is `0`,
    ///   `1` or `2`. Codes `1` and `2` both mean "numbers of points"; code `3`
    ///   puts *latitudes in microdegrees* in the same list, and reading those
    ///   as row widths would invent a grid. Codes `4` to `254` are reserved and
    ///   `255` is missing, so the list's meaning is not stated (#1061).
    ///
    /// Code `0` ("no list") is accepted beside `1` and `2`, because eccodes
    /// reads the list from `numberOfOctectsForNumberOfPoints` alone and never
    /// consults the interpretation (`PLPresent` in `section.3.def`). An
    /// encoder that writes the list and leaves the interpretation at its `0`
    /// default produces a file eccodes reads and the stricter rule would
    /// refuse, a breadth regression on real data.
    pub fn points_per_row(&self) -> Option<&[u32]> {
        let nj = self.reduced_rows()?;
        // A grid with no rows is not a reduced grid. Without this, a section
        // declaring `Nj = 0` and a list it does not actually carry would agree
        // with itself and report a `0 × 0` raster, where the same section read
        // as a regular grid reports no dimensions at all.
        (self.list_counts_points()
            && !self.row_widths.is_empty()
            && self.row_widths.len() == nj as usize)
            .then_some(self.row_widths.as_slice())
    }

    /// Whether this is a reduced grid with a usable list ([`Self::points_per_row`])
    /// whose first and last longitudes do not close the circle of latitude,
    /// as [`fieldglass_core::reduced_grid_is_global`] decides it.
    ///
    /// Such a grid is valid and this build cannot place it yet (#1773): its
    /// placement is declined, and its refusals say so (#1967). The GRIB1
    /// reader asks the same question of its GDS. A list of only empty rows
    /// has no circle to cover part of, so it is not one.
    pub(crate) fn covers_part_of_a_circle(&self) -> bool {
        let Some(pl) = self.points_per_row() else {
            return false;
        };
        let (lo1, lo2) = match &self.template {
            GridTemplate::LatLon(t) => (t.lo1, t.lo2),
            GridTemplate::Gaussian(t) => (t.lo1, t.lo2),
            _ => return false,
        };
        fieldglass_core::reduced_raster_width(pl) > 0
            && !fieldglass_core::reduced_grid_is_global(lo1, lo2, pl)
    }

    /// Whether this is an ECMWF area cut of a reduced Gaussian grid: §3's
    /// list counts the points of each full circle of latitude (Code Table
    /// 3.11 code 1), its corners cover only part of one, and §3 counts
    /// exactly the points of those circles inside the corners, as
    /// [`fieldglass_core::reduced_gaussian_sub_area_points`] counts them
    /// (eccodes' `numberOfDataPointsExpected`). Valid, and this build cannot
    /// decode it yet (#1773, #1967).
    ///
    /// Any other count disagrees with the list, and stays a damaged section.
    /// So does a reduced lat/lon grid: neither WMO nor eccodes defines which
    /// points a cut of one keeps.
    pub(crate) fn lists_full_circles_over_part_of_one(&self) -> bool {
        const LIST_COUNTS_FULL_CIRCLES: u8 = 1;
        /// GRIB2 states longitudes in micro-degrees.
        const ANGULAR_PRECISION: f64 = 1e-6;
        let GridTemplate::Gaussian(t) = &self.template else {
            return false;
        };
        self.optional_list_interp == LIST_COUNTS_FULL_CIRCLES
            && self.covers_part_of_a_circle()
            && self.points_per_row().is_some_and(|pl| {
                fieldglass_core::reduced_gaussian_sub_area_points(
                    t.lo1,
                    t.lo2,
                    pl,
                    ANGULAR_PRECISION,
                ) == Some(u64::from(self.num_data_points))
            })
    }

    /// What a field's checks ask of this grid's list of points per row
    /// ([`Self::points_per_row`]), each a walk of the whole list, or `None`
    /// for a grid without a usable one. They depend on §3 alone, so a reader
    /// that checks many fields sharing one §3 can ask once (#2312).
    pub(crate) fn list_checks(&self) -> Option<ListChecks> {
        let pl = self.points_per_row()?;
        #[cfg(test)]
        LIST_WALKS.with(|n| n.set(n.get() + 1));
        Some(ListChecks {
            stored: pl.iter().map(|&n| u64::from(n)).sum(),
            width: fieldglass_core::reduced_raster_width(pl),
            full_circles_over_part_of_one: self.lists_full_circles_over_part_of_one(),
        })
    }

    /// `Nj` of a grid whose template marks it reduced, whether or not its list
    /// is usable: 3.40 declaring a list, or 3.0 with `Ni` coded missing, which
    /// is how WMO FM 92 GRIB2 writes a reduced lat/lon grid. `None` for every
    /// other grid.
    fn reduced_rows(&self) -> Option<u32> {
        match &self.template {
            GridTemplate::Gaussian(t) if t.is_reduced => Some(t.nj),
            GridTemplate::LatLon(t) if t.ni == U32_MISSING => Some(t.nj),
            _ => None,
        }
    }

    /// Whether §3's interpretation of the list (Code Table 3.11) leaves it a
    /// count of points; see [`Self::points_per_row`] for why `0` counts.
    fn list_counts_points(&self) -> bool {
        matches!(self.optional_list_interp, 0..=2)
    }

    /// Why this grid has no shape to decode, in words a refusal can show, or
    /// `None` when [`Self::dimensions`] gives one (or the template has no
    /// raster at all: spectral, bi-Fourier, HEALPix, unmodeled).
    ///
    /// A count of points coded missing (all ones) is not a count. A reduced
    /// grid stands a list of points per row in for its missing `Ni`, so the
    /// reason names what is wrong with that list; any other template has
    /// nothing to stand in, and the reason names the missing count. Either
    /// way the raw `4294967295` never reaches a reader (#1760).
    pub(crate) fn unshaped_reason(&self) -> Option<String> {
        if self.dimensions().is_some() {
            return None;
        }
        if let Some(nj) = self.reduced_rows() {
            // A row count coded missing is no count of rows to match a list
            // against, and printing it would show `4294967295`.
            if nj == U32_MISSING {
                return Some(
                    "the grid's number of points along a meridian is coded missing, so the \
                     grid has no size to decode"
                        .to_string(),
                );
            }
            let family = match self.template {
                GridTemplate::LatLon(_) => "reduced lat/lon grid",
                _ => "reduced Gaussian grid",
            };
            let found = if !self.list_counts_points() {
                match self.optional_list_interp {
                    LIST_IS_LATITUDES => {
                        "a list of latitudes instead (Code Table 3.11 code 3)".to_string()
                    }
                    255 => {
                        "a list whose meaning is coded missing (255 in Code Table 3.11)".to_string()
                    }
                    v => format!(
                        "a list whose meaning, {v}, is reserved in Code Table 3.11, which \
                         defines 0 to 3"
                    ),
                }
            } else if self.row_widths.is_empty() {
                "no readable list".to_string()
            } else {
                format!(
                    "a list of {} {}",
                    self.row_widths.len(),
                    if self.row_widths.len() == 1 {
                        "entry"
                    } else {
                        "entries"
                    }
                )
            };
            return Some(format!(
                "a {family} needs one number of points for each of its {}, \
                 and this message has {found}",
                counted(nj, "row")
            ));
        }
        let (along_parallel, along_meridian) = match &self.template {
            GridTemplate::LatLon(t) => (t.ni, t.nj),
            GridTemplate::RotatedLatLon(t) => (t.ni, t.nj),
            GridTemplate::Mercator(t) => (t.ni, t.nj),
            GridTemplate::TransverseMercator(t) => (t.ni, t.nj),
            GridTemplate::PolarStereographic(t) => (t.nx, t.ny),
            GridTemplate::Lambert(t) => (t.nx, t.ny),
            GridTemplate::LambertAzimuthal(t) => (t.nx, t.ny),
            GridTemplate::SpaceView(t) => (t.nx, t.ny),
            GridTemplate::Gaussian(t) => (t.ni.unwrap_or(U32_MISSING), t.nj),
            _ => return None,
        };
        Some(if self.is_reduced_rotated() {
            // eccodes 2.34.1 has no gridType for it either (`section.3.def`
            // names `reduced_ll` on 3.0 only), so there is no oracle to read
            // it against.
            "a reduced rotated lat/lon grid (template 3.1 with a number of points \
             per row) is not a layout this build reads"
                .to_string()
        } else {
            let which = match (along_parallel == U32_MISSING, along_meridian == U32_MISSING) {
                (true, true) => "number of points along a parallel and along a meridian are",
                (true, false) => "number of points along a parallel is",
                _ => "number of points along a meridian is",
            };
            format!("the grid's {which} coded missing, so the grid has no size to decode")
        })
    }

    /// A template 3.1 grid with `Ni` coded missing and a list of points per
    /// row: a reduced rotated lat/lon grid, which is valid GRIB2 that this
    /// build does not read.
    fn is_reduced_rotated(&self) -> bool {
        matches!(self.template, GridTemplate::RotatedLatLon(t) if t.ni == U32_MISSING)
            && self.optional_list_octet_size > 0
    }

    /// The refusal of a decode that needs this grid's size and finds none
    /// ([`Self::dimensions`] is `None`), for a template that is laid out in
    /// rows and columns.
    ///
    /// A template number this build does not model is
    /// [`FieldglassError::UnsupportedSection`], whether Code Table 3.1 defines
    /// it, reserves it or codes it missing: a later edition of the table can
    /// define a reserved number, so the file may be valid and only not read
    /// here (#1061). So is a reduced rotated lat/lon grid, and a reduced grid
    /// whose list holds latitudes (Code Table 3.11 code 3). A list whose
    /// interpretation Code Table 3.11 reserves is refused as `tables` decides
    /// ([`Tables::reserved`]), and one coded missing is damage. A modeled
    /// template with a count coded missing is [`FieldglassError::Parse`].
    /// The text is [`Self::unshaped_reason`] except for a template number.
    pub(crate) fn no_shape_refusal(&self, tables: Tables) -> FieldglassError {
        if let GridTemplate::Unsupported(n) = self.template {
            return FieldglassError::UnsupportedSection(format!(
                "grid definition template 3.{n} is not one this build reads, so it has \
                 no grid size to decode onto"
            ));
        }
        let reason = self
            .unshaped_reason()
            .unwrap_or_else(|| "grid template has no declared dimensions".to_string());
        let unread_list = self.reduced_rows().is_some()
            && self.optional_list_octet_size > 0
            && !self.list_counts_points();
        if unread_list {
            return match self.optional_list_interp {
                LIST_IS_LATITUDES => FieldglassError::UnsupportedSection(reason),
                255 => FieldglassError::Parse(reason).citing(&crate::rules::CODE_TABLE),
                v => tables.reserved(
                    &format!(
                        "the interpretation of the grid's list of numbers, {v}, is reserved \
                         in Code Table 3.11"
                    ),
                    "0, no list; 1 and 2, numbers of points; and 3, latitudes",
                ),
            };
        }
        if self.is_reduced_rotated() {
            FieldglassError::UnsupportedSection(reason)
        } else {
            FieldglassError::Parse(reason)
        }
    }

    /// `(ni, nj)` if the grid has a raster shape. For a reduced grid `ni` is the
    /// *widest* row — the column count the row-expanded raster needs — paired
    /// with the true row count `Nj`, exactly as `fieldglass_grib1` reports it.
    /// That pair is derived, not stated: the file says `N32`, which
    /// [`Self::size_label`] answers with and a display should prefer.
    ///
    /// `None` as well for a grid that codes a count missing (all ones) with no
    /// list of points per row to stand in for it: a missing count is not a
    /// size (#1760).
    pub fn dimensions(&self) -> Option<(u32, u32)> {
        // A reduced grid has no `Ni`; the raster its rows expand into does,
        // and that is the shape every decode-side consumer needs. The list has
        // exactly `Nj` entries, or `points_per_row` would not have answered.
        if let Some(pl) = self.points_per_row() {
            let rows = u32::try_from(pl.len()).ok()?;
            return Some((fieldglass_core::reduced_raster_width(pl), rows));
        }
        let (ni, nj) = self.declared_extent()?;
        (ni != U32_MISSING && nj != U32_MISSING).then_some((ni, nj))
    }

    /// The template's own `(Ni, Nj)` or `(Nx, Ny)`, as the octets state them.
    fn declared_extent(&self) -> Option<(u32, u32)> {
        match &self.template {
            GridTemplate::LatLon(t) => Some((t.ni, t.nj)),
            GridTemplate::RotatedLatLon(t) => Some((t.ni, t.nj)),
            GridTemplate::Mercator(t) => Some((t.ni, t.nj)),
            GridTemplate::TransverseMercator(t) => Some((t.ni, t.nj)),
            GridTemplate::PolarStereographic(t) => Some((t.nx, t.ny)),
            GridTemplate::Lambert(t) => Some((t.nx, t.ny)),
            GridTemplate::LambertAzimuthal(t) => Some((t.nx, t.ny)),
            // A reduced Gaussian grid answered in `dimensions`, from its list.
            GridTemplate::Gaussian(t) => t.ni.map(|ni| (ni, t.nj)),
            GridTemplate::SpaceView(t) => Some((t.nx, t.ny)),
            // Spherical harmonics are coefficients, not a gridded layout.
            GridTemplate::SphericalHarmonic(_) => None,
            // Bi-Fourier coefficients are likewise not a gridded layout.
            GridTemplate::BiFourier(_) => None,
            // HEALPix is a list of pixels, not rows and columns. Reporting
            // `(npix, 1)` here would make it look like a one-row raster to
            // every consumer that keys on this; #443 synthesizes a real
            // lat/lon grid instead.
            GridTemplate::Healpix(_) => None,
            // One row of N cells, in the order the grid lists its points. Not
            // a raster with a shape: it has no second row, so nothing that
            // needs neighbors across rows (contours, arrows) can mistake it
            // for one, and the umbrella places it only once coordinates are
            // attached (ADR-0019).
            GridTemplate::Unstructured(t) => Some((t.number_of_points, 1)),
            GridTemplate::Unsupported(_) => None,
        }
    }

    /// How the file names its own grid, where `Ni × Nj` is not how it is
    /// described.
    ///
    /// Three templates are not laid out in rows and columns, so `Ni × Nj` is
    /// not just unknown for them but meaningless — and a display that shows
    /// `—` implies the message does not say how big it is, when in fact it
    /// says so precisely, in that family's own units. Spectral fields are
    /// sized by their truncation, HEALPix by `Nside`. A reduced Gaussian grid
    /// is a fourth case: it has rows, but of differing width, so it is named
    /// rather than measured — `N32` classic, `O32` octahedral.
    ///
    /// A caller showing a size should prefer this where it is present and fall
    /// back to [`Self::dimensions`]. A reduced grid answers both since #503:
    /// the label is what the file says, the dimensions are the raster this
    /// crate expands its rows into. `fieldglass_grib1` answers the same way for
    /// the same grid.
    ///
    /// Formatting lives here rather than in a host because the convention is
    /// per-family domain knowledge — `T639` is not a string a UI should be
    /// assembling from parts it half-understands.
    pub fn size_label(&self) -> Option<String> {
        match &self.template {
            // Triangular truncation (J = K = M) is what real data carries and
            // the only shape the coefficient traversal is defined for, so it
            // gets the conventional `T` form. A pentagonal message still
            // parses, and says so rather than being flattened to a wrong `T`.
            GridTemplate::SphericalHarmonic(t) => Some(if t.j == t.k && t.k == t.m {
                format!("T{}", t.j)
            } else {
                format!("J{} K{} M{}", t.j, t.k, t.m)
            }),
            // Bi-Fourier is resolved separately in each direction, and there
            // is no single-letter convention for it, so both are named. This
            // field cannot be rendered (there is no inverse transform), but
            // its size is still something the message states.
            GridTemplate::BiFourier(t) => Some(format!("N{} M{}", t.bif_i, t.bif_j)),
            // `Nside` is the HEALPix resolution: the pixel count follows from
            // it as 12·Nside², so naming it names the size.
            GridTemplate::Healpix(t) => Some(format!("Nside {}", t.nside)),
            // A reduced Gaussian grid has no constant `Ni` — the row width
            // varies — but it has a name, and it is the name every tool that
            // prints one uses: `O1280` octahedral, `N320` classic. A regular
            // Gaussian grid reports `Ni × Nj` and needs no label.
            GridTemplate::Gaussian(t) if t.is_reduced => Some(format!(
                "{}{}",
                if t.is_octahedral { "O" } else { "N" },
                t.n_parallels
            )),
            _ => None,
        }
    }

    /// The §3 scanning-mode flags (Flag Table 3.4) the template carries.
    /// `None` for templates that define no data-point layout (`Unsupported`,
    /// spherical harmonics).
    pub fn scanning_mode(&self) -> Option<u8> {
        match &self.template {
            GridTemplate::LatLon(t) => Some(t.scanning_mode),
            GridTemplate::RotatedLatLon(t) => Some(t.scanning_mode),
            GridTemplate::Mercator(t) => Some(t.scanning_mode),
            GridTemplate::TransverseMercator(t) => Some(t.scanning_mode),
            GridTemplate::PolarStereographic(t) => Some(t.scanning_mode),
            GridTemplate::Lambert(t) => Some(t.scanning_mode),
            GridTemplate::LambertAzimuthal(t) => Some(t.scanning_mode),
            GridTemplate::Gaussian(t) => Some(t.scanning_mode),
            GridTemplate::SpaceView(t) => Some(t.scanning_mode),
            GridTemplate::SphericalHarmonic(_) => None,
            GridTemplate::BiFourier(_) => None,
            GridTemplate::Healpix(t) => Some(t.scanning_mode),
            // §3.101 states no scanning mode: its points are in the order of
            // the grid's own list.
            GridTemplate::Unstructured(_) => None,
            GridTemplate::Unsupported(_) => None,
        }
    }

    /// Whether the message's `u`/`v` components are resolved along the grid's
    /// own axes rather than east and north — §3 Flag Table 3.3, bit 5.
    ///
    /// The question a vector plot must ask before it draws an arrow (#241):
    /// drawn as east/north, a grid-relative pair points wrong by the grid's
    /// convergence angle, which is why HRRR and NAM winds must be rotated.
    /// `None` for a template that states no resolution flags.
    pub fn uv_relative_to_grid(&self) -> Option<bool> {
        // Bit 5 counted from the most significant, as the flag tables number
        // them: the same 0x08 GRIB1 uses in its GDS octet 17.
        self.resolution_flags().map(|f| f & 0x08 != 0)
    }

    /// The resolution and component flags (§3 Flag Table 3.3), for the
    /// templates that carry them.
    pub fn resolution_flags(&self) -> Option<u8> {
        match &self.template {
            GridTemplate::LatLon(t) => Some(t.resolution_flags),
            GridTemplate::RotatedLatLon(t) => Some(t.resolution_flags),
            GridTemplate::Mercator(t) => Some(t.resolution_flags),
            GridTemplate::TransverseMercator(t) => Some(t.resolution_flags),
            GridTemplate::PolarStereographic(t) => Some(t.resolution_flags),
            GridTemplate::Lambert(t) => Some(t.resolution_flags),
            GridTemplate::LambertAzimuthal(t) => Some(t.resolution_flags),
            GridTemplate::Gaussian(t) => Some(t.resolution_flags),
            GridTemplate::SpaceView(t) => Some(t.resolution_flags),
            GridTemplate::SphericalHarmonic(_) => None,
            GridTemplate::BiFourier(_) => None,
            GridTemplate::Healpix(_) => None,
            GridTemplate::Unstructured(_) => None,
            GridTemplate::Unsupported(_) => None,
        }
    }

    /// The `(lat, lon)` of the declared first grid point, for the templates
    /// that state one.
    ///
    /// Distinct from [`Self::bounds`], and the reason it exists: a projected
    /// grid always declares where it *starts*, even when its projection is too
    /// degenerate to place the corner it ends at. `bounds` reports a pair, so
    /// it has to give up both; this gives up only what the message does not
    /// state. §3.12 is absent because its origin is `X1`/`Y1` in projection
    /// metres — a caller wanting that inverts it through the projector.
    pub fn first_point(&self) -> Option<(f64, f64)> {
        match &self.template {
            GridTemplate::LatLon(t) => Some((t.la1, t.lo1)),
            GridTemplate::RotatedLatLon(t) => Some((t.la1, t.lo1)),
            GridTemplate::Mercator(t) => Some((t.la1, t.lo1)),
            GridTemplate::PolarStereographic(t) => Some((t.la1, t.lo1)),
            GridTemplate::Lambert(t) => Some((t.la1, t.lo1)),
            GridTemplate::LambertAzimuthal(t) => Some((t.la1, t.lo1)),
            GridTemplate::Gaussian(t) => Some((t.la1, t.lo1)),
            GridTemplate::TransverseMercator(_)
            | GridTemplate::SpaceView(_)
            | GridTemplate::SphericalHarmonic(_)
            | GridTemplate::BiFourier(_)
            // A HEALPix message states no corner: pixel 0 is wherever the
            // ordering and `Lo` put it, `healpix::pix2ang` turned by `Lo − 45`.
            | GridTemplate::Healpix(_)
            // §3.101 states no position for any point.
            | GridTemplate::Unstructured(_)
            | GridTemplate::Unsupported(_) => None,
        }
    }

    /// The corners **as the section states them**.
    ///
    /// For a reduced grid this is not the box the raster [`Self::dimensions`]
    /// reports occupies — see [`Self::raster_bounds`], which is what a consumer
    /// placing decoded values wants.
    pub fn bounds(&self) -> Option<CornerPair> {
        match &self.template {
            GridTemplate::LatLon(t) => Some(CornerPair::new(t.la1, t.lo1, t.la2, t.lo2)),
            GridTemplate::RotatedLatLon(t) => Some(CornerPair::new(t.la1, t.lo1, t.la2, t.lo2)),
            GridTemplate::Mercator(t) => Some(CornerPair::new(t.la1, t.lo1, t.la2, t.lo2)),
            // Transverse Mercator carries no corner latitudes at all — `X1`
            // and `Y1` are projection metres — and unlike Lambert and polar
            // stereographic below, substituting the projection parameters
            // would put a false easting of 400 000 in a field the message
            // table prints as a longitude. Callers that want its corners
            // invert them through `TransverseMercatorProjector`, the same way
            // space view derives its own.
            GridTemplate::TransverseMercator(_) => None,
            // Both state only the first grid point, and both can derive the
            // last one from their projection (#472). They used to report
            // `LaD`/`LoV` in its place — degrees, so it looked plausible, but a
            // latitude of true scale in a column labeled "last point", and the
            // same two values are already reported as the projection parameters
            // they are. A grid whose projection cannot place the corner reports
            // no pair rather than a substitute; see `derived_corners`.
            GridTemplate::PolarStereographic(_) | GridTemplate::Lambert(_) => {
                self.derived_corners()
            }
            // §3.140 likewise states a real first point and no second one.
            // It used to report the tangent point in the corner's place; the
            // napi layer already replaced that with the derived corner, and now
            // the crate does, so both agree (#472).
            GridTemplate::LambertAzimuthal(_) => self.derived_corners(),
            GridTemplate::Gaussian(t) => Some(CornerPair::new(t.la1, t.lo1, t.la2, t.lo2)),
            GridTemplate::SpaceView(_) => None,
            GridTemplate::SphericalHarmonic(_) => None,
            GridTemplate::BiFourier(_) => None,
            // A HEALPix message states no corners; its extent is the whole
            // sphere, which is not what this reports.
            GridTemplate::Healpix(_) => None,
            // Nor does an unstructured grid; its positions are in another file.
            GridTemplate::Unstructured(_) => None,
            GridTemplate::Unsupported(_) => None,
        }
    }

    /// The declared first point and the derived last one of a template that
    /// states only the first, placed by the same `GridGeometry` conversion
    /// every host places the grid with, or `None` where it places no last point.
    ///
    /// Through the section's own conversion rather than the template's
    /// parameters, so a grid that conversion declines (a projected Earth that
    /// is no body, #844) is declined here by the same arm, and the corner pair
    /// and the placement are one answer by construction (#1011).
    fn derived_corners(&self) -> Option<CornerPair> {
        GridGeometry::from(self).corner_pair().map(|c| CornerPair {
            lon_last: normalize_lon(c.lon_last),
            ..c
        })
    }

    /// The corners of the raster [`Self::dimensions`] describes.
    ///
    /// Identical to [`Self::bounds`] for every grid whose rows are all the same
    /// width, which is most of them. It differs for a reduced grid, and only in
    /// the eastern corner: [`Self::dimensions`] reports the widest row, and the
    /// raster those rows expand into puts its last column at
    /// `lo1 + (width - 1)·360/width` by construction. §3's own `Lo2` describes
    /// the `4N`-wide reference grid instead — the same number for a classic
    /// `N32`, wrong by up to an eighth of a cell for an octahedral `O32`, whose
    /// widest row is 144 against a declared 128. See
    /// [`fieldglass_core::reduced_raster_lon_last`].
    ///
    /// Pair this with [`crate::Grib2Reader::decode_message_raster`]: together
    /// they are the shape, the values and the extent of one rectangle, with no
    /// correction left for the caller. A message table showing what the file
    /// says wants [`Self::bounds`]. Mirrors
    /// `fieldglass_grib1::GridDescription::raster_bounds`.
    pub fn raster_bounds(&self) -> Option<CornerPair> {
        let corners = self.bounds()?;
        match self.points_per_row() {
            Some(pl) => Some(CornerPair {
                lon_last: fieldglass_core::reduced_raster_lon_last(
                    corners.lon_first,
                    fieldglass_core::reduced_raster_width(pl),
                ),
                ..corners
            }),
            None => Some(corners),
        }
    }

    /// Short human-readable name of the template (e.g. `"latlon"`,
    /// `"lambert"`, `"gaussian"`, `"unsupported(3.N)"`).
    ///
    /// This is the string a host puts in its grid-type column, and it names
    /// what **this build models**: it is derived from [`GridTemplate`], so a
    /// template the parser declines reads `unsupported(3.N)` however well WMO
    /// names it. The standard's own name for the code is a different question,
    /// answered by [`crate::tables::lookup_grid_template`], which names every
    /// code Code Table 3.1 assigns whether or not the parser models it (#653).
    /// Keeping the two apart is what lets the column stay honest about support
    /// without the lookup having to pretend a grid has no name.
    pub fn template_name(&self) -> String {
        match &self.template {
            // eccodes' `reduced_ll`, and `fieldglass_grib1`'s name for the
            // same grid, for the reason the reduced Gaussian grid below is
            // named apart (#1760).
            GridTemplate::LatLon(t) if t.ni == U32_MISSING => "reduced_latlon".to_string(),
            GridTemplate::LatLon(_) => "latlon".to_string(),
            GridTemplate::RotatedLatLon(_) => "rotated_latlon".to_string(),
            GridTemplate::Mercator(_) => "mercator".to_string(),
            GridTemplate::TransverseMercator(_) => "transverse_mercator".to_string(),
            GridTemplate::PolarStereographic(_) => "polar_stereo".to_string(),
            GridTemplate::Lambert(_) => "lambert".to_string(),
            GridTemplate::LambertAzimuthal(_) => "lambert_azimuthal".to_string(),
            // eccodes calls these `regular_gg` and `reduced_gg`, and
            // `fieldglass_grib1` calls the second `reduced_gaussian`. One
            // template number covers both, but they are not the same grid: one
            // has a constant `Ni` and the other a `PL` list, and the message
            // table shows this string to a reader. Naming them apart is what
            // lets the same grid read the same way in both editions (#503).
            GridTemplate::Gaussian(t) if t.is_reduced => "reduced_gaussian".to_string(),
            GridTemplate::Gaussian(_) => "gaussian".to_string(),
            GridTemplate::SpaceView(_) => "space_view".to_string(),
            GridTemplate::SphericalHarmonic(_) => "spherical_harmonic".to_string(),
            GridTemplate::Healpix(_) => "healpix".to_string(),
            GridTemplate::BiFourier(_) => "bifourier".to_string(),
            // eccodes' `gridType` for the template.
            GridTemplate::Unstructured(_) => "unstructured_grid".to_string(),
            GridTemplate::Unsupported(n) => format!("unsupported(3.{n})"),
        }
    }

    /// Borrow the spherical-harmonic template if that's what the section
    /// carries. Other templates return `None`.
    pub fn spherical_harmonic(&self) -> Option<&SphericalHarmonicTemplate> {
        match &self.template {
            GridTemplate::SphericalHarmonic(t) => Some(t),
            _ => None,
        }
    }

    /// Borrow the bi-Fourier spectral template if that's what the section
    /// carries. Other templates return `None`.
    pub fn bifourier(&self) -> Option<&BiFourierTemplate> {
        match &self.template {
            GridTemplate::BiFourier(t) => Some(t),
            _ => None,
        }
    }
}

/// Alternate-row ("boustrophedon") scanning flag in §3 Flag Table 3.4 — bit 4,
/// "adjacent rows scan in the opposite direction".
pub const SCAN_ALTERNATE_ROWS: u8 = 0x10;
/// §3 Flag Table 3.4 bit 3 — when set, adjacent points in the **j** direction
/// are consecutive (columns), rather than the usual `i`-consecutive rows.
pub const SCAN_J_CONSECUTIVE: u8 = 0x20;

/// Undo alternate-row scanning in a flat, row-major (`i`-consecutive) field.
///
/// GRIB2 Flag Table 3.4 bit 4 (`0x10`) marks a grid whose adjacent rows scan in
/// opposite directions (boustrophedon). The decoder emits points in storage
/// order, so every second row lands column-reversed; the projector addresses
/// the field as `raw[j·ni + i]` and expects a regular raster, so those rows must
/// be flipped back. Row 0 scans in the nominal (`i`-flag) direction, so the
/// odd-indexed rows (1, 3, 5, …) are the reversed ones.
///
/// Only the common `i`-consecutive layout is handled — the caller must confirm
/// `SCAN_ALTERNATE_ROWS` is set and `SCAN_J_CONSECUTIVE` is clear, and pass
/// `ni` = points per row. A `values` length that is not a whole number of `ni`
/// rows leaves any trailing partial row untouched.
///
/// The reversal itself is [`fieldglass_core::reverse_alternate_runs`], shared
/// with the ragged sibling below, with GRIB1's second-order undo, and with
/// GRIB2's own (#605) — four flags asking for one operation.
pub(crate) fn undo_alternate_rows(values: &mut [Option<f64>], ni: usize) {
    fieldglass_core::reverse_alternate_runs(values, StoredRuns::Uniform(ni));
}

/// [`GridDefinitionSection::list_checks`]: what a field's checks ask of a
/// reduced grid's list of points per row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ListChecks {
    /// The points the list adds up to.
    pub(crate) stored: u64,
    /// Its widest row, [`fieldglass_core::reduced_raster_width`]: the
    /// width of the raster the rows expand into.
    pub(crate) width: u32,
    /// [`GridDefinitionSection::lists_full_circles_over_part_of_one`].
    pub(crate) full_circles_over_part_of_one: bool,
}

#[cfg(test)]
thread_local! {
    /// How many times [`GridDefinitionSection::list_checks`] has walked a
    /// list on this thread, so a test can show a shared §3 is walked once.
    pub(crate) static LIST_WALKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The ragged sibling of [`undo_alternate_rows`], for a reduced grid whose rows
/// differ in width.
///
/// Row `j` holds `points_per_row[j]` stored values, so there is no single `ni`
/// to step by; the odd rows are still the ones stored east-to-west. This runs
/// on the *stored* field, before row expansion — reversing an expanded row is
/// not the same operation, because expansion maps columns by longitude and a
/// reversal after it would land the row half a cell off.
///
/// No reduced grid in the wild sets the alternate-row flag (they carry simple
/// or complex packing written west-to-east), so this exists to keep the flag
/// honored rather than quietly ignored on one grid family. The *packing's*
/// boustrophedonic bit is a different matter: second-order packing is ECMWF's
/// and ECMWF's operational grids are reduced Gaussian, which is why
/// [`Grib2Reader::decode_message_values`] now reverses those runs too (#605).
///
/// [`Grib2Reader::decode_message_values`]: crate::Grib2Reader::decode_message_values
pub(crate) fn undo_alternate_reduced_rows(values: &mut [Option<f64>], points_per_row: &[u32]) {
    fieldglass_core::reverse_alternate_runs(values, StoredRuns::Ragged(points_per_row));
}

#[cfg(test)]
/// Parse the Grid Definition Section starting at `bytes[0]`.
pub(crate) fn parse_grid_definition(
    bytes: &[u8],
) -> Result<GridDefinitionSection, FieldglassError> {
    let header = crate::section::parse_section_header(bytes)?;
    parse_grid_definition_with_header(bytes, header)
}

/// Variant for callers that have already read the section header.
pub(crate) fn parse_grid_definition_with_header(
    bytes: &[u8],
    header: SectionHeader,
) -> Result<GridDefinitionSection, FieldglassError> {
    if header.number != GDS_SECTION_NUMBER {
        return Err(FieldglassError::Parse(format!(
            "expected GDS (section {GDS_SECTION_NUMBER}), got section {}",
            header.number
        ))
        .citing(&crate::rules::SECTION_ORDER));
    }
    let len = header.length as usize;
    // The shortest possible §3 has 14 fixed octets (header through template
    // number) before any template payload — short of that we can't read the
    // template number safely.
    if len < 14 {
        return Err(FieldglassError::Parse(format!(
            "GDS section length {len} is below the 14-byte minimum"
        ))
        .citing(&crate::rules::SECTION_LENGTH));
    }
    if bytes.len() < len {
        return Err(FieldglassError::Parse(format!(
            "GDS declares length {len} but only {} available",
            counted(bytes.len(), "byte")
        ))
        .citing(&crate::rules::SECTION_LENGTH));
    }

    let source = bytes[5];
    let num_data_points = u32::from_be_bytes([bytes[6], bytes[7], bytes[8], bytes[9]]);
    let optional_list_octet_size = bytes[10];
    let optional_list_interp = bytes[11];
    let template_number = u16::from_be_bytes([bytes[12], bytes[13]]);

    // Template payload starts at octet 15 (= byte index 14).
    let payload = &bytes[14..len];
    // §3's optional list of numbers trails the template payload. It is read
    // here, once, because its length and per-entry size are section fields
    // (octets 11-12) rather than template ones — a reduced lat/lon grid would
    // carry the same list behind template 3.0.
    let row_widths = template_payload_len(template_number)
        .and_then(|fixed| parse_optional_row_widths(payload, fixed, optional_list_octet_size))
        .unwrap_or_default();
    let template = match template_number {
        0 => GridTemplate::LatLon(parse_template_3_0(payload)?),
        1 => GridTemplate::RotatedLatLon(parse_template_3_1(payload)?),
        10 => GridTemplate::Mercator(parse_template_3_10(payload)?),
        12 => GridTemplate::TransverseMercator(parse_template_3_12(payload)?),
        20 => GridTemplate::PolarStereographic(parse_template_3_20(payload)?),
        30 => GridTemplate::Lambert(parse_template_3_30(payload)?),
        140 => GridTemplate::LambertAzimuthal(parse_template_3_140(payload)?),
        40 => GridTemplate::Gaussian(parse_template_3_40(
            payload,
            optional_list_octet_size,
            &row_widths,
        )?),
        90 => GridTemplate::SpaceView(parse_template_3_90(payload)?),
        50 => GridTemplate::SphericalHarmonic(parse_template_3_50(payload)?),
        // Bi-Fourier spectral subdomains — 3.61 (Mercator), 3.62 (polar
        // stereographic), 3.63 (Lambert). They share the `template.3.bf.def`
        // head (spectralType / N / M / truncation-type); only the discarded
        // projection tail differs, so one parser serves all three.
        61..=63 => GridTemplate::BiFourier(parse_template_3_bf(payload)?),
        150 => GridTemplate::Healpix(parse_template_3_150(payload)?),
        101 => GridTemplate::Unstructured(parse_template_3_101(payload, num_data_points)?),
        other => GridTemplate::Unsupported(other),
    };

    Ok(GridDefinitionSection {
        section_length: header.length,
        source,
        num_data_points,
        optional_list_octet_size,
        optional_list_interp,
        template_number,
        template,
        row_widths,
        section_offset: 0,
        fingerprint: GridFingerprint::of(&bytes[5..len]),
    })
}

/// Where a template's resolution and component flags (Flag Table 3.3) sit in
/// its payload, which starts at §3 octet 15: for the templates
/// [`GridDefinitionSection::resolution_flags`] reads them from.
fn resolution_flags_offset(template_number: u16) -> Option<usize> {
    match template_number {
        0 | 1 | 40 | 140 => Some(40),
        10 | 12 | 20 | 30 | 90 => Some(32),
        _ => None,
    }
}

/// [`GridDefinitionSection::fingerprint`] of `section`, every octet of a
/// §3 from its length on, with the template's resolution and component
/// flags folded in as 0. Folded in place, with no copy of the section.
pub(crate) fn geometry_fingerprint(section: &[u8], template_number: u16) -> GridFingerprint {
    let declared = section.get(5..).unwrap_or_default();
    // `declared` starts at octet 6, the payload at octet 15.
    match resolution_flags_offset(template_number).map(|k| k + 9) {
        Some(at) if at < declared.len() => GridFingerprint::EMPTY
            .with_bytes(&declared[..at])
            .with_u64(0)
            .with_bytes(&declared[at + 1..]),
        _ => GridFingerprint::of(declared),
    }
}

/// Radius of the sphere to project a planar grid on, in metres.
///
/// Derived from [`resolve_earth_shape`], so it inherits that function's handling
/// of the producer-specified shapes and of a missing scaled value. A spherical
/// shape has `a == b` and the mean is exactly the declared radius.
///
/// An oblate shape is an approximation: eccodes projects those on the true
/// spheroid, while these projections are spherical, so we take the spheroid's
/// mean radius `(2a + b) / 3` — within ~0.1 % of the true figure, and far closer
/// than ignoring the declared shape. True ellipsoidal projection is a follow-up.
///
/// Axes that describe no body give a radius of zero, which the geometry then
/// declines. The mean would otherwise hide them: shape 7 with a major axis of
/// 6,378,137 m and a minor axis of zero averages to a healthy-looking 4,252 km
/// sphere (#844).
fn earth_radius_from_shape(p: &[u8]) -> f64 {
    let (major, minor) = resolve_earth_shape(p);
    if !is_oblate_spheroid(major, minor) {
        return 0.0;
    }
    (2.0 * major + minor) / 3.0
}

/// Template 3.0 payload starts at GDS octet 15 (= `payload[0]`).
/// Total payload length = 58 bytes (octets 15..=72 of the section).
fn parse_template_3_0(p: &[u8]) -> Result<LatLonTemplate, FieldglassError> {
    if p.len() < TEMPLATE_3_0_LEN {
        return Err(FieldglassError::Parse(format!(
            "GDS template 3.0 needs {TEMPLATE_3_0_LEN} bytes of payload, got {}",
            p.len()
        ))
        .citing(&crate::rules::SECTION_LENGTH));
    }
    Ok(LatLonTemplate {
        shape_of_earth: p[0],
        ni: u32::from_be_bytes([p[16], p[17], p[18], p[19]]),
        nj: u32::from_be_bytes([p[20], p[21], p[22], p[23]]),
        la1: read_lat_degrees(&p[32..36]),
        lo1: read_lon_degrees(&p[36..40]),
        resolution_flags: p[40],
        la2: read_lat_degrees(&p[41..45]),
        lo2: read_lon_degrees(&p[45..49]),
        di: read_increment_degrees(&p[49..53]),
        dj: read_increment_degrees(&p[53..57]),
        scanning_mode: p[57],
    })
}

/// Template 3.1 payload — the 58-byte 3.0 latitude/longitude block plus a
/// 12-byte rotation suffix (southern-pole lat/lon + IEEE angle of rotation).
/// Total payload length = 70 bytes (octets 15..=84 of the section).
fn parse_template_3_1(p: &[u8]) -> Result<RotatedLatLonTemplate, FieldglassError> {
    if p.len() < 70 {
        return Err(FieldglassError::Parse(format!(
            "GDS template 3.1 needs 70 bytes of payload, got {}",
            p.len()
        ))
        .citing(&crate::rules::SECTION_LENGTH));
    }
    let base = parse_template_3_0(p)?;
    Ok(RotatedLatLonTemplate {
        shape_of_earth: base.shape_of_earth,
        ni: base.ni,
        nj: base.nj,
        la1: base.la1,
        lo1: base.lo1,
        la2: base.la2,
        lo2: base.lo2,
        di: base.di,
        dj: base.dj,
        resolution_flags: base.resolution_flags,
        scanning_mode: base.scanning_mode,
        south_pole_lat: read_lat_degrees(&p[58..62]),
        south_pole_lon: read_lon_degrees(&p[62..66]),
        angle_of_rotation: read_ieee_f32(&p[66..70]) as f64,
    })
}

/// Template 3.10 payload starts at GDS octet 15. Payload length = 58 bytes
/// (octets 15..=72 of the section). Unlike 3.0 there are no basic-angle /
/// subdivision fields: La1/Lo1 follow Ni/Nj directly.
fn parse_template_3_10(p: &[u8]) -> Result<MercatorTemplate, FieldglassError> {
    if p.len() < 58 {
        return Err(FieldglassError::Parse(format!(
            "GDS template 3.10 needs 58 bytes of payload, got {}",
            p.len()
        ))
        .citing(&crate::rules::SECTION_LENGTH));
    }
    Ok(MercatorTemplate {
        shape_of_earth: p[0],
        ni: u32::from_be_bytes([p[16], p[17], p[18], p[19]]),
        nj: u32::from_be_bytes([p[20], p[21], p[22], p[23]]),
        la1: read_lat_degrees(&p[24..28]),
        lo1: read_lat_degrees(&p[28..32]),
        resolution_flags: p[32],
        lad: read_lat_degrees(&p[33..37]),
        la2: read_lat_degrees(&p[37..41]),
        lo2: read_lat_degrees(&p[41..45]),
        scanning_mode: p[45],
        orientation: read_lon_degrees(&p[46..50]),
        di_metres: read_metre_increment(&p[50..54]),
        dj_metres: read_metre_increment(&p[54..58]),
    })
}

/// Template 3.140 payload starts at GDS octet 15. Payload length = 50 bytes
/// (octets 15..=64 of the section), so a §3.140 GDS is 64 octets long.
///
/// Offsets checked against an eccodes-encoded message, as for §3.12. The trap
/// here is the same one and only one of the two: `Lo1`, `standardParallel` and
/// `centralLongitude` are all declared signed, so a message with a western
/// central meridian carries `0x80989680` for -10°, which read unsigned is
/// 2157.48°. The grid lengths, unlike §3.12's, really are millimetres.
fn parse_template_3_140(p: &[u8]) -> Result<LambertAzimuthalTemplate, FieldglassError> {
    if p.len() < 50 {
        return Err(FieldglassError::Parse(format!(
            "GDS template 3.140 needs 50 bytes of payload, got {}",
            p.len()
        ))
        .citing(&crate::rules::SECTION_LENGTH));
    }
    let (major, minor) = resolve_earth_shape(p);
    Ok(LambertAzimuthalTemplate {
        shape_of_earth: p[0],
        earth_major_m: major,
        earth_minor_m: minor,
        nx: u32::from_be_bytes([p[16], p[17], p[18], p[19]]),
        ny: u32::from_be_bytes([p[20], p[21], p[22], p[23]]),
        la1: read_lat_degrees(&p[24..28]),
        lo1: read_lat_degrees(&p[28..32]),
        standard_parallel: read_lat_degrees(&p[32..36]),
        central_longitude: read_lat_degrees(&p[36..40]),
        resolution_flags: p[40],
        dx_metres: read_metre_increment(&p[41..45]),
        dy_metres: read_metre_increment(&p[45..49]),
        scanning_mode: p[49],
    })
}

/// Template 3.12 payload starts at GDS octet 15. Payload length = 70 bytes
/// (octets 15..=84 of the section), which is why a §3.12 GDS is 84 octets long.
///
/// The offsets are those of `grib2/template.3.12.def`, checked against an
/// eccodes-encoded message rather than counted off the WMO table: shape of the
/// earth occupies `p[0..16]`, then Ni, Nj, `LaR`, `LoR`, the resolution flags,
/// the IEEE scale factor, `XR`, `YR`, the scanning mode, `Di`, `Dj`, and the
/// four corner coordinates.
fn parse_template_3_12(p: &[u8]) -> Result<TransverseMercatorTemplate, FieldglassError> {
    if p.len() < 70 {
        return Err(FieldglassError::Parse(format!(
            "GDS template 3.12 needs 70 bytes of payload, got {}",
            p.len()
        ))
        .citing(&crate::rules::SECTION_LENGTH));
    }
    let (major, minor) = resolve_earth_shape(p);
    Ok(TransverseMercatorTemplate {
        shape_of_earth: p[0],
        earth_major_m: major,
        earth_minor_m: minor,
        ni: u32::from_be_bytes([p[16], p[17], p[18], p[19]]),
        nj: u32::from_be_bytes([p[20], p[21], p[22], p[23]]),
        lat_ref: read_lat_degrees(&p[24..28]),
        // `read_lat_degrees` for a longitude on purpose: §3.12 declares `LoR`
        // signed, and a UKV message really does carry -2° as `0x801e8480`.
        // Reading it unsigned gives 2149.48°.
        lon_ref: read_lat_degrees(&p[28..32]),
        resolution_flags: p[32],
        scale_factor: read_ieee_f32(&p[33..37]) as f64,
        false_easting_m: read_signed_centimetres(&p[37..41]),
        false_northing_m: read_signed_centimetres(&p[41..45]),
        scanning_mode: p[45],
        di_metres: read_centimetre_increment(&p[46..50]),
        dj_metres: read_centimetre_increment(&p[50..54]),
        x1_metres: read_signed_centimetres(&p[54..58]),
        y1_metres: read_signed_centimetres(&p[58..62]),
        x2_metres: read_signed_centimetres(&p[62..66]),
        y2_metres: read_signed_centimetres(&p[66..70]),
    })
}

/// Template 3.20 payload starts at GDS octet 15. Payload length = 51 bytes
/// (octets 15..=65 of the section).
fn parse_template_3_20(p: &[u8]) -> Result<PolarStereographicTemplate, FieldglassError> {
    if p.len() < 51 {
        return Err(FieldglassError::Parse(format!(
            "GDS template 3.20 needs 51 bytes of payload, got {}",
            p.len()
        ))
        .citing(&crate::rules::SECTION_LENGTH));
    }
    let projection_centre = p[49];
    Ok(PolarStereographicTemplate {
        shape_of_earth: p[0],
        earth_radius_m: earth_radius_from_shape(p),
        nx: u32::from_be_bytes([p[16], p[17], p[18], p[19]]),
        ny: u32::from_be_bytes([p[20], p[21], p[22], p[23]]),
        la1: read_lat_degrees(&p[24..28]),
        lo1: read_lon_degrees(&p[28..32]),
        resolution_flags: p[32],
        lad: read_lat_degrees(&p[33..37]),
        lov: read_lat_degrees(&p[37..41]),
        dx_metres: read_metre_increment(&p[41..45]),
        dy_metres: read_metre_increment(&p[45..49]),
        projection_centre,
        // WMO bit 1 (most significant) of the projection-center flag: set
        // means the south pole is on the projection plane.
        south_pole: projection_centre & 0x80 != 0,
        scanning_mode: p[50],
    })
}

/// Template 3.90 payload starts at GDS octet 15. Payload length = 66 bytes
/// (octets 15..=80 of the section).
fn parse_template_3_50(p: &[u8]) -> Result<SphericalHarmonicTemplate, FieldglassError> {
    // J / K / M (4 bytes each) then the type and mode code octets: 14 bytes,
    // section octets 15–28.
    if p.len() < 14 {
        return Err(FieldglassError::Parse(format!(
            "GDS template 3.50 needs 14 bytes of payload, got {}",
            p.len()
        ))
        .citing(&crate::rules::SECTION_LENGTH));
    }
    Ok(SphericalHarmonicTemplate {
        j: u32::from_be_bytes([p[0], p[1], p[2], p[3]]),
        k: u32::from_be_bytes([p[4], p[5], p[6], p[7]]),
        m: u32::from_be_bytes([p[8], p[9], p[10], p[11]]),
        spectral_type: p[12],
        spectral_mode: p[13],
    })
}

/// Templates 3.61 / 3.62 / 3.63 payloads all begin with the 10-byte
/// `template.3.bf.def` head (GDS octets 15–24): spectralType (1),
/// biFourierResolutionParameterN (4), biFourierResolutionParameterM (4),
/// biFourierTruncationType (1). Only these four fields are read; the projection
/// tail that follows is not needed to decode the §5.53 coefficients.
fn parse_template_3_bf(p: &[u8]) -> Result<BiFourierTemplate, FieldglassError> {
    if p.len() < 10 {
        return Err(FieldglassError::Parse(format!(
            "GDS bi-Fourier template needs 10 bytes of payload for its bf head, got {}",
            p.len()
        ))
        .citing(&crate::rules::SECTION_LENGTH));
    }
    Ok(BiFourierTemplate {
        spectral_type: p[0],
        bif_i: u32::from_be_bytes([p[1], p[2], p[3], p[4]]),
        bif_j: u32::from_be_bytes([p[5], p[6], p[7], p[8]]),
        truncation_type: p[9],
    })
}

fn parse_template_3_90(p: &[u8]) -> Result<SpaceViewTemplate, FieldglassError> {
    if p.len() < 66 {
        return Err(FieldglassError::Parse(format!(
            "GDS template 3.90 needs 66 bytes of payload, got {}",
            p.len()
        ))
        .citing(&crate::rules::SECTION_LENGTH));
    }
    let (r_eq, r_pol) = resolve_earth_shape(p);
    Ok(SpaceViewTemplate {
        shape_of_earth: p[0],
        r_eq,
        r_pol,
        nx: u32::from_be_bytes([p[16], p[17], p[18], p[19]]),
        ny: u32::from_be_bytes([p[20], p[21], p[22], p[23]]),
        lap: read_lat_degrees(&p[24..28]),
        lop: read_lat_degrees(&p[28..32]),
        resolution_flags: p[32],
        dx: u32::from_be_bytes([p[33], p[34], p[35], p[36]]),
        dy: u32::from_be_bytes([p[37], p[38], p[39], p[40]]),
        // Xp/Yp are 10⁻³-grid-length integers; scale down to grid lengths.
        xp: u32::from_be_bytes([p[41], p[42], p[43], p[44]]) as f64 / 1.0e3,
        yp: u32::from_be_bytes([p[45], p[46], p[47], p[48]]) as f64 / 1.0e3,
        scanning_mode: p[49],
        orientation: read_lat_degrees(&p[50..54]),
        nr: read_u32_or_missing(&p[54..58]),
        xo: u32::from_be_bytes([p[58], p[59], p[60], p[61]]),
        yo: u32::from_be_bytes([p[62], p[63], p[64], p[65]]),
    })
}

/// Template 3.30 payload starts at GDS octet 15. Payload length = 67 bytes
/// (octets 15..=81 of the section).
fn parse_template_3_30(p: &[u8]) -> Result<LambertTemplate, FieldglassError> {
    if p.len() < 67 {
        return Err(FieldglassError::Parse(format!(
            "GDS template 3.30 needs 67 bytes of payload, got {}",
            p.len()
        ))
        .citing(&crate::rules::SECTION_LENGTH));
    }
    Ok(LambertTemplate {
        shape_of_earth: p[0],
        earth_radius_m: earth_radius_from_shape(p),
        nx: u32::from_be_bytes([p[16], p[17], p[18], p[19]]),
        ny: u32::from_be_bytes([p[20], p[21], p[22], p[23]]),
        la1: read_lat_degrees(&p[24..28]),
        lo1: read_lon_degrees(&p[28..32]),
        resolution_flags: p[32],
        lad: read_lat_degrees(&p[33..37]),
        lov: read_lon_degrees(&p[37..41]),
        dx_metres: read_metre_increment(&p[41..45]),
        dy_metres: read_metre_increment(&p[45..49]),
        projection_centre: p[49],
        scanning_mode: p[50],
        latin1: read_lat_degrees(&p[51..55]),
        latin2: read_lat_degrees(&p[55..59]),
        // Octets 74..=81 of the section (= payload[59..=66]) carry the
        // southern-pole lat/lon for the projection — surfaced via the
        // raw payload length but not needed for grid rendering.
    })
}

/// Template 3.40 payload starts at GDS octet 15. Payload length = 58 bytes
/// (octets 15..=72 of the section).
/// Read §3's optional list of numbers — the `PL` row widths of a reduced grid.
///
/// The list follows the template in the section payload, `octet_size` octets
/// per entry, one entry per row. Both the size and the byte count come from an
/// untrusted file, so this reads what is actually there rather than what the
/// section claims: entries are taken from whatever remains after the template,
/// and each width is assembled big-endian into a `u32`.
///
/// `None` when there is no list, when an entry could not fit a `u32`
/// (`octet_size > 4`), or when the remaining bytes are not a whole number of
/// entries — a partial trailing width is a section that does not say what it
/// claims to, and rounding it off would put a fabricated row into the grid.
fn parse_optional_row_widths(
    payload: &[u8],
    template_len: usize,
    octet_size: u8,
) -> Option<Vec<u32>> {
    let width = usize::from(octet_size);
    if width == 0 || width > 4 {
        return None;
    }
    let list = payload.get(template_len..)?;
    if list.is_empty() || !list.len().is_multiple_of(width) {
        return None;
    }
    Some(
        list.chunks_exact(width)
            .map(|entry| {
                entry
                    .iter()
                    .fold(0u32, |acc, &byte| (acc << 8) | u32::from(byte))
            })
            .collect(),
    )
}

/// The fixed payload length of template 3.40, before its optional `PL` list.
const TEMPLATE_3_40_LEN: usize = 58;

/// The fixed payload length of template 3.0, before its optional `PL` list.
const TEMPLATE_3_0_LEN: usize = 58;

/// Where a template's fixed payload ends, for the templates that may carry §3's
/// optional list of numbers behind it. `None` means this crate reads no list
/// for that template, and the bytes past the payload are left alone.
///
/// 3.40 (reduced Gaussian) and 3.0 (reduced lat/lon, `Ni` missing, #1760),
/// both 58 octets. [`GridDefinitionSection::points_per_row`] decides whether
/// the list read here is a row count.
fn template_payload_len(template_number: u16) -> Option<usize> {
    match template_number {
        0 => Some(TEMPLATE_3_0_LEN),
        40 => Some(TEMPLATE_3_40_LEN),
        _ => None,
    }
}

fn parse_template_3_40(
    p: &[u8],
    optional_list_octet_size: u8,
    row_widths: &[u32],
) -> Result<GaussianTemplate, FieldglassError> {
    if p.len() < TEMPLATE_3_40_LEN {
        return Err(FieldglassError::Parse(format!(
            "GDS template 3.40 needs {TEMPLATE_3_40_LEN} bytes of payload, got {}",
            p.len()
        ))
        .citing(&crate::rules::SECTION_LENGTH));
    }
    let is_reduced = optional_list_octet_size > 0;
    let nj = u32::from_be_bytes([p[20], p[21], p[22], p[23]]);
    // Classify only when the list is the one the section declares: `Nj` rows,
    // no more and no fewer. A list of any other length describes a grid this
    // does not understand, and a confident `O`/`N` on it would be a guess.
    let is_octahedral = is_reduced
        && row_widths.len() == nj as usize
        && fieldglass_core::is_octahedral_pl(row_widths);
    Ok(GaussianTemplate {
        shape_of_earth: p[0],
        ni: read_u32_or_missing(&p[16..20]),
        nj,
        la1: read_lat_degrees(&p[32..36]),
        lo1: read_lon_degrees(&p[36..40]),
        resolution_flags: p[40],
        la2: read_lat_degrees(&p[41..45]),
        lo2: read_lon_degrees(&p[45..49]),
        di: read_increment_degrees(&p[49..53]),
        n_parallels: u32::from_be_bytes([p[53], p[54], p[55], p[56]]),
        scanning_mode: p[57],
        is_reduced,
        is_octahedral,
    })
}

/// Octets 15-35 of a §3.101: the shape of the Earth, the grid number, the
/// reference number and the 16-octet UUID.
const TEMPLATE_3_101_LEN: usize = 21;

/// §3.101 (general unstructured grid). `number_of_points` is §3's own count,
/// which the template repeats so it names the grid whole.
fn parse_template_3_101(
    p: &[u8],
    number_of_points: u32,
) -> Result<UnstructuredTemplate, FieldglassError> {
    if p.len() < TEMPLATE_3_101_LEN {
        return Err(FieldglassError::Parse(format!(
            "GDS template 3.101 needs {TEMPLATE_3_101_LEN} bytes of payload, got {}",
            p.len()
        ))
        .citing(&crate::rules::SECTION_LENGTH));
    }
    let mut uuid_of_h_grid = [0; 16];
    uuid_of_h_grid.copy_from_slice(&p[5..21]);
    Ok(UnstructuredTemplate {
        shape_of_earth: p[0],
        number_of_grid_used: u32::from_be_bytes([0, p[1], p[2], p[3]]),
        number_of_grid_in_reference: p[4],
        uuid_of_h_grid,
        number_of_points,
    })
}

/// §3.150 (HEALPix). Payload after the 16-octet shape-of-the-earth block and
/// the resolution flags: `Nside`, the first rhomboid's longitude, the point
/// position, the ordering, and the scanning mode — 28 octets in all.
fn parse_template_3_150(p: &[u8]) -> Result<HealpixTemplate, FieldglassError> {
    if p.len() < 28 {
        return Err(FieldglassError::Parse(format!(
            "GDS template 3.150 needs 28 bytes of payload, got {}",
            p.len()
        ))
        .citing(&crate::rules::SECTION_LENGTH));
    }
    // The two `Nside` checks stay here, where the bytes enter, unlike the
    // statements `placement_refusal` refuses: every holder of a
    // `HealpixTemplate` sizes the grid from `Nside` (`npix`, the synthesis
    // grid's spacing), and with these values that arithmetic overflows or
    // divides by zero, so letting them through would need a guard at each.
    let nside = u32::from_be_bytes([p[17], p[18], p[19], p[20]]);
    if nside == 0 {
        // No count is wrong here, so the rule is the section's own: the
        // template allows no value of 0.
        return Err(FieldglassError::Parse(
            "GDS template 3.150 states Nside = 0, which is not a grid".to_string(),
        )
        .citing(&crate::rules::SECTION_OTHER));
    }
    // `12·Nside²` passes `u64::MAX` above 2^31, and these are four untrusted
    // octets. The decode cap (`MAX_GRID_POINTS`) refuses anything remotely this
    // large anyway, so the only messages this turns away are malformed ones.
    // Above 2^24 the grid has more than 12·2^48 points, which §3's four-octet
    // number of data points cannot state, so the count rule is the one broken.
    if nside > (1 << 24) {
        return Err(FieldglassError::Parse(format!(
            "GDS template 3.150 states Nside {nside}, which implies more pixels than any grid holds"
        ))
        .citing(&crate::rules::POINT_COUNT));
    }
    Ok(HealpixTemplate {
        shape_of_earth: p[0],
        resolution_flags: p[16],
        nside,
        lon_first: read_lon_degrees(&p[21..25]),
        grid_point_position: p[25],
        // Code table 3.12: 0 ring, 1 nested. Any other value, and NESTED
        // with an `Nside` that is not a power of two, is kept and refused
        // where the grid is placed (`placement_refusal`), so the file still
        // opens (#2279).
        nested: p[26] == 1,
        ordering: p[26],
        scanning_mode: p[27],
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Append `n` unsigned big-endian bytes encoding `v` into `buf`.
    fn push_be(buf: &mut Vec<u8>, v: u32, width: usize) {
        let bytes = v.to_be_bytes();
        buf.extend_from_slice(&bytes[(4 - width)..]);
    }

    fn signed_lat_bytes(lat_micro: i32) -> [u8; 4] {
        let mag = lat_micro.unsigned_abs();
        let raw = if lat_micro < 0 {
            mag | 0x8000_0000
        } else {
            mag
        };
        raw.to_be_bytes()
    }

    /// Build a minimum §3 with template 3.0, lat/lon corners, and Di/Dj.
    fn build_gds_3_0() -> Vec<u8> {
        let mut buf: Vec<u8> = Vec::new();
        // Section header: length placeholder + section number 3
        push_be(&mut buf, 72, 4);
        buf.push(3);
        // source, num_data_points, optional list size/interp, template
        buf.push(0);
        push_be(&mut buf, 144 * 73, 4);
        buf.push(0);
        buf.push(0);
        push_be(&mut buf, 0, 2); // template number 0
        // Payload (58 bytes)
        buf.push(6); // shape of earth = sphere R = 6371229 m
        buf.extend_from_slice(&[0u8; 15]); // earth-shape parameters (ignored)
        push_be(&mut buf, 144, 4); // Ni
        push_be(&mut buf, 73, 4); // Nj
        push_be(&mut buf, 0, 4); // basic angle
        push_be(&mut buf, 0, 4); // subdivisions
        buf.extend_from_slice(&signed_lat_bytes(90_000_000)); // La1 = 90°
        push_be(&mut buf, 0, 4); // Lo1 = 0°
        buf.push(0); // resolution flags
        buf.extend_from_slice(&signed_lat_bytes(-90_000_000)); // La2 = -90°
        push_be(&mut buf, 357_500_000, 4); // Lo2 = 357.5°
        push_be(&mut buf, 2_500_000, 4); // Di = 2.5°
        push_be(&mut buf, 2_500_000, 4); // Dj = 2.5°
        buf.push(0); // scanning mode
        assert_eq!(buf.len(), 72);
        buf
    }

    /// Build a §3 with template 3.50 (spherical harmonics): 14-byte header plus
    /// J / K / M / type / mode, 28 bytes total.
    fn build_gds_3_50(j: u32, k: u32, m: u32) -> Vec<u8> {
        let mut buf: Vec<u8> = Vec::new();
        push_be(&mut buf, 28, 4); // section length
        buf.push(3); // section number
        buf.push(0); // source
        push_be(&mut buf, (j + 1) * (j + 2), 4); // num_data_points
        buf.push(0); // optional list size
        buf.push(0); // optional list interp
        push_be(&mut buf, 50, 2); // template number 3.50
        push_be(&mut buf, j, 4);
        push_be(&mut buf, k, 4);
        push_be(&mut buf, m, 4);
        buf.push(1); // spectral type
        buf.push(1); // spectral mode
        assert_eq!(buf.len(), 28);
        buf
    }

    #[test]
    fn parses_template_3_50() {
        let gds = parse_grid_definition(&build_gds_3_50(63, 63, 63)).expect("parse 3.50");
        assert_eq!(gds.template_number, 50);
        assert_eq!(gds.template_name(), "spherical_harmonic");
        assert_eq!(gds.num_data_points, 64 * 65);
        // A spectral message has no grid dimensions, scanning mode, or bounds.
        assert_eq!(gds.dimensions(), None);
        assert_eq!(gds.scanning_mode(), None);
        assert_eq!(gds.bounds(), None);
        let sh = gds.spherical_harmonic().expect("3.50 template");
        assert_eq!((sh.j, sh.k, sh.m), (63, 63, 63));
        assert_eq!(sh.spectral_type, 1);
        assert_eq!(sh.spectral_mode, 1);
    }

    #[test]
    fn rejects_short_template_3_50() {
        let mut buf = build_gds_3_50(63, 63, 63);
        // Declare a length that truncates the 14-byte template payload.
        buf[3] = 20;
        buf.truncate(20);
        assert!(parse_grid_definition(&buf).is_err());
    }

    /// A synthetic §3.101 whose every field has a distinct value in every
    /// octet: grid number 0x010203 (octets 16-18, so reading only 17-18 gives
    /// 0x0203), reference 0x04 (octet 19) and UUID 0x10..=0x1f (octets
    /// 20-35). ICON's grid 47 fits in one octet and would not tell them apart.
    #[test]
    fn parses_template_3_101_octet_by_octet() {
        let mut buf: Vec<u8> = Vec::new();
        push_be(&mut buf, 35, 4); // section length
        buf.push(3); // section number
        buf.push(0); // source
        push_be(&mut buf, 1234, 4); // num_data_points
        buf.push(0); // optional list size
        buf.push(0); // optional list interp
        push_be(&mut buf, 101, 2); // template number 3.101
        buf.push(6); // shape of the Earth
        buf.extend_from_slice(&[0x01, 0x02, 0x03]); // numberOfGridUsed
        buf.push(0x04); // numberOfGridInReference
        let uuid: [u8; 16] = std::array::from_fn(|i| 0x10 + i as u8);
        buf.extend_from_slice(&uuid);
        assert_eq!(buf.len(), 35);

        let gds = parse_grid_definition(&buf).expect("parse 3.101");
        let GridTemplate::Unstructured(t) = gds.template else {
            panic!("expected §3.101, got {:?}", gds.template);
        };
        assert_eq!(t.shape_of_earth, 6);
        assert_eq!(t.number_of_grid_used, 0x01_02_03);
        assert_eq!(t.number_of_grid_in_reference, 0x04);
        assert_eq!(t.uuid_of_h_grid, uuid);
        assert_eq!(t.number_of_points, 1234);
        assert_eq!(gds.dimensions(), Some((1234, 1)));
    }

    /// Build a §3 with a bi-Fourier template (default 3.63 / Lambert): the
    /// 10-byte bf head (spectralType / N / M / truncation-type) plus a short
    /// filler tail standing in for the discarded projection fields.
    fn build_gds_3_bf(template_number: u16, n: u32, m: u32, trunc: u8) -> Vec<u8> {
        let mut p: Vec<u8> = Vec::new();
        p.push(2); // spectralType
        push_be(&mut p, n, 4); // biFourierResolutionParameterN
        push_be(&mut p, m, 4); // biFourierResolutionParameterM
        p.push(trunc); // biFourierTruncationType
        p.extend_from_slice(&[0u8; 20]); // discarded projection tail (filler)
        wrap_gds(template_number, 4 * (n + 1) * (m + 1), &p)
    }

    #[test]
    fn parses_bifourier_templates_3_61_62_63() {
        for tn in [61u16, 62, 63] {
            let gds = parse_grid_definition(&build_gds_3_bf(tn, 4, 4, 88)).expect("parse bf");
            assert_eq!(gds.template_number, tn);
            assert_eq!(gds.template_name(), "bifourier");
            // Coefficients, not a grid: no dimensions, scanning mode, or bounds.
            assert_eq!(gds.dimensions(), None);
            assert_eq!(gds.scanning_mode(), None);
            assert_eq!(gds.bounds(), None);
            let bf = gds.bifourier().expect("bf template");
            assert_eq!((bf.bif_i, bf.bif_j), (4, 4));
            assert_eq!(bf.spectral_type, 2);
            assert_eq!(bf.truncation_type, 88);
            assert!(gds.spherical_harmonic().is_none());
        }
    }

    #[test]
    fn rejects_short_bifourier_template() {
        let mut buf = build_gds_3_bf(63, 4, 4, 88);
        // Declare a length that truncates the 10-byte bf head.
        buf[0..4].copy_from_slice(&18u32.to_be_bytes());
        buf.truncate(18);
        assert!(parse_grid_definition(&buf).is_err());
    }

    #[test]
    fn template_3_0_round_trips_synthesized_payload() {
        let bytes = build_gds_3_0();
        let gds = parse_grid_definition(&bytes).expect("parse 3.0");
        assert_eq!(gds.template_number, 0);
        assert_eq!(gds.num_data_points, 144 * 73);
        let t = match gds.template {
            GridTemplate::LatLon(t) => t,
            _ => panic!("expected LatLon"),
        };
        assert_eq!(t.ni, 144);
        assert_eq!(t.nj, 73);
        assert!((t.la1 - 90.0).abs() < 1e-9);
        assert!((t.la2 - (-90.0)).abs() < 1e-9);
        assert!((t.lo2 - 357.5).abs() < 1e-9);
        assert_eq!(t.di, Some(2.5));
        assert_eq!(t.dj, Some(2.5));
        assert_eq!(gds.dimensions(), Some((144, 73)));
        assert_eq!(gds.template_name(), "latlon");
    }

    #[test]
    fn template_3_0_handles_negative_latitude_via_sign_magnitude() {
        let mut bytes = build_gds_3_0();
        // La1 is at section octets 47–50 = bytes 46–49.
        let neg = 0x8000_0000u32 | 45_000_000;
        bytes[46..50].copy_from_slice(&neg.to_be_bytes());
        let gds = parse_grid_definition(&bytes).expect("parse");
        let t = match gds.template {
            GridTemplate::LatLon(t) => t,
            _ => unreachable!(),
        };
        assert!((t.la1 - (-45.0)).abs() < 1e-9);
    }

    #[test]
    fn template_3_0_increment_missing_sentinel_yields_none() {
        let mut bytes = build_gds_3_0();
        // Di is at section octets 64–67 = bytes 63–66.
        bytes[63..67].copy_from_slice(&U32_MISSING.to_be_bytes());
        let gds = parse_grid_definition(&bytes).expect("parse");
        let t = match gds.template {
            GridTemplate::LatLon(t) => t,
            _ => unreachable!(),
        };
        assert_eq!(t.di, None);
    }

    #[test]
    fn rejects_short_buffer() {
        let bytes = [0u8; 10];
        assert!(parse_grid_definition(&bytes).is_err());
    }

    #[test]
    fn rejects_wrong_section_number() {
        let mut bytes = build_gds_3_0();
        bytes[4] = 4; // claim §4
        assert!(parse_grid_definition(&bytes).is_err());
    }

    /// Append the 16-byte shape-of-earth block (sphere R = 6371229 m).
    fn push_shape_of_earth(buf: &mut Vec<u8>) {
        buf.push(6);
        buf.extend_from_slice(&[0u8; 15]);
    }

    /// Wrap a template payload in a minimal §3 header (source 0, the given
    /// number of data points, no optional list, the given template number).
    fn wrap_gds(template_number: u16, num_points: u32, payload: &[u8]) -> Vec<u8> {
        let mut buf: Vec<u8> = Vec::new();
        push_be(&mut buf, (14 + payload.len()) as u32, 4);
        buf.push(3);
        buf.push(0); // source
        push_be(&mut buf, num_points, 4);
        buf.push(0); // optional list octet size
        buf.push(0); // optional list interpretation
        push_be(&mut buf, template_number as u32, 2);
        buf.extend_from_slice(payload);
        buf
    }

    #[test]
    fn template_3_1_round_trips_rotation_suffix() {
        let mut p: Vec<u8> = Vec::new();
        push_shape_of_earth(&mut p);
        push_be(&mut p, 16, 4); // Ni
        push_be(&mut p, 31, 4); // Nj
        push_be(&mut p, 0, 4); // basic angle
        push_be(&mut p, 0, 4); // subdivisions
        p.extend_from_slice(&signed_lat_bytes(60_000_000)); // La1 = 60°
        push_be(&mut p, 0, 4); // Lo1 = 0°
        p.push(0x30); // resolution flags (i/j increments given)
        p.extend_from_slice(&signed_lat_bytes(0)); // La2 = 0°
        push_be(&mut p, 30_000_000, 4); // Lo2 = 30°
        push_be(&mut p, 2_000_000, 4); // Di = 2°
        push_be(&mut p, 2_000_000, 4); // Dj = 2°
        p.push(0); // scanning mode
        // Rotation suffix
        p.extend_from_slice(&signed_lat_bytes(-30_000_000)); // S-pole lat = -30°
        push_be(&mut p, 10_000_000, 4); // S-pole lon = 10°
        p.extend_from_slice(&15.0f32.to_be_bytes()); // angle of rotation = 15°
        assert_eq!(p.len(), 70);

        let bytes = wrap_gds(1, 16 * 31, &p);
        let gds = parse_grid_definition(&bytes).expect("parse 3.1");
        assert_eq!(gds.template_number, 1);
        let t = match gds.template {
            GridTemplate::RotatedLatLon(t) => t,
            other => panic!("expected RotatedLatLon, got {other:?}"),
        };
        assert_eq!((t.ni, t.nj), (16, 31));
        assert!((t.la1 - 60.0).abs() < 1e-9);
        assert!((t.lo2 - 30.0).abs() < 1e-9);
        assert_eq!(t.di, Some(2.0));
        assert_eq!(t.dj, Some(2.0));
        assert!((t.south_pole_lat - (-30.0)).abs() < 1e-9);
        assert!((t.south_pole_lon - 10.0).abs() < 1e-9);
        assert!((t.angle_of_rotation - 15.0).abs() < 1e-6);
        assert_eq!(gds.dimensions(), Some((16, 31)));
        assert_eq!(gds.bounds(), Some(CornerPair::new(60.0, 0.0, 0.0, 30.0)));
        assert_eq!(gds.template_name(), "rotated_latlon");
    }

    /// A grid with no size refuses a decode as damage only when a modeled
    /// template codes a count missing. A template number this build does not
    /// model, and a reduced rotated lat/lon grid, are valid and not read here
    /// (#1061).
    #[test]
    fn a_grid_with_no_size_is_damaged_only_when_a_count_is_missing() {
        let unread = |gds: &GridDefinitionSection| {
            assert_eq!(gds.dimensions(), None);
            matches!(
                gds.no_shape_refusal(Tables::KNOWN),
                FieldglassError::UnsupportedSection(_)
            )
        };
        let mut gds = parse_grid_definition(&build_gds_3_0()).expect("parse 3.0");
        gds.template = GridTemplate::Unsupported(204);
        assert!(unread(&gds), "an unmodeled template number");

        // Template 3.1 with Ni coded missing: with a list of points per row it
        // is a reduced rotated grid, and without one its size is missing.
        let mut p: Vec<u8> = Vec::new();
        push_shape_of_earth(&mut p);
        push_be(&mut p, U32_MISSING, 4); // Ni
        push_be(&mut p, 31, 4); // Nj
        p.extend_from_slice(&[0u8; 62]);
        let mut bytes = wrap_gds(1, 16 * 31, &p);
        let gds = parse_grid_definition(&bytes).expect("parse 3.1");
        assert!(!unread(&gds), "Ni missing, no list");
        assert!(
            matches!(gds.no_shape_refusal(Tables::KNOWN), FieldglassError::Parse(m) if m.contains("coded missing"))
        );
        bytes[10] = 2;
        let gds = parse_grid_definition(&bytes).expect("parse 3.1 with a list size");
        assert!(unread(&gds), "a reduced rotated grid");

        // A reduced lat/lon grid whose list's interpretation, Code Table
        // 3.11, is coded missing: damage, citing the code table (#2004).
        let mut bytes = build_gds_3_0();
        bytes[30..34].copy_from_slice(&U32_MISSING.to_be_bytes()); // Ni
        bytes[10] = 2;
        bytes[11] = 255;
        let gds = parse_grid_definition(&bytes).expect("parse 3.0 with a list size");
        let err = gds.no_shape_refusal(Tables::KNOWN);
        assert!(matches!(err.kind(), FieldglassError::Parse(_)), "{err:?}");
        assert_eq!(err.rule().map(|r| r.id()), Some("grib2.code-table.value"));
    }

    #[test]
    fn template_3_10_round_trips_mercator() {
        let mut p: Vec<u8> = Vec::new();
        push_shape_of_earth(&mut p);
        push_be(&mut p, 360, 4); // Ni
        push_be(&mut p, 181, 4); // Nj
        p.extend_from_slice(&signed_lat_bytes(-80_000_000)); // La1 = -80°
        push_be(&mut p, 0, 4); // Lo1 = 0°
        p.push(0x30); // resolution flags
        p.extend_from_slice(&signed_lat_bytes(20_000_000)); // LaD = 20°
        p.extend_from_slice(&signed_lat_bytes(80_000_000)); // La2 = 80°
        push_be(&mut p, 359_000_000, 4); // Lo2 = 359°
        p.push(64); // scanning mode (j scans positively)
        push_be(&mut p, 0, 4); // orientation = 0°
        push_be(&mut p, 25_000_000, 4); // Di = 25000 m
        push_be(&mut p, 25_000_000, 4); // Dj = 25000 m
        assert_eq!(p.len(), 58);

        let bytes = wrap_gds(10, 360 * 181, &p);
        let gds = parse_grid_definition(&bytes).expect("parse 3.10");
        let t = match gds.template {
            GridTemplate::Mercator(t) => t,
            other => panic!("expected Mercator, got {other:?}"),
        };
        assert_eq!((t.ni, t.nj), (360, 181));
        assert!((t.la1 - (-80.0)).abs() < 1e-9);
        assert!((t.lad - 20.0).abs() < 1e-9);
        assert!((t.la2 - 80.0).abs() < 1e-9);
        assert!((t.lo2 - 359.0).abs() < 1e-9);
        assert!((t.di_metres - 25_000.0).abs() < 1e-6);
        assert!((t.dj_metres - 25_000.0).abs() < 1e-6);
        assert_eq!(gds.dimensions(), Some((360, 181)));
        assert_eq!(gds.template_name(), "mercator");
    }

    /// A cone too degenerate to place the far corner still reports the corner
    /// the message states. `bounds` gives up the pair, because it *is* a pair;
    /// `first_point` gives up only the half the message does not state.
    #[test]
    fn a_degenerate_lambert_keeps_its_declared_first_point() {
        // latin1 == latin2 == 0 collapses the cone (n = sin 0 = 0).
        let mut p = Vec::new();
        p.push(6u8); // shape of earth
        p.extend([0u8; 15]);
        push_be(&mut p, 10, 4); // nx
        push_be(&mut p, 10, 4); // ny
        p.extend_from_slice(&signed_lat_bytes(45_000_000)); // la1
        push_be(&mut p, 250_000_000, 4); // lo1
        p.push(0x30); // resolution
        p.extend_from_slice(&signed_lat_bytes(0)); // LaD = 0
        push_be(&mut p, 265_000_000, 4); // LoV
        push_be(&mut p, 12_000_000, 4); // Dx
        push_be(&mut p, 12_000_000, 4); // Dy
        p.push(0); // projection center
        p.push(64); // scanning mode
        p.extend_from_slice(&signed_lat_bytes(0)); // Latin1 = 0
        p.extend_from_slice(&signed_lat_bytes(0)); // Latin2 = 0
        p.extend_from_slice(&signed_lat_bytes(0)); // lat south pole
        push_be(&mut p, 0, 4); // lon south pole
        let bytes = wrap_gds(30, 100, &p);
        let gds = parse_grid_definition(&bytes).expect("parse 3.30");
        let GridTemplate::Lambert(t) = gds.template else {
            panic!("expected Lambert");
        };
        assert!((t.la1 - 45.0).abs() < 1e-9 && (t.lo1 - 250.0).abs() < 1e-9);
        assert_eq!(
            t.last_point(),
            None,
            "a collapsed cone cannot place the far corner"
        );
        assert_eq!(gds.bounds(), None, "so there is no corner pair to report");
        let (la1, lo1) = gds.first_point().expect("the first point is stated");
        assert!((la1 - 45.0).abs() < 1e-9 && (lo1 - 250.0).abs() < 1e-9);
    }

    #[test]
    fn template_3_20_round_trips_polar_stereo_south_pole_flag() {
        let mut p: Vec<u8> = Vec::new();
        push_shape_of_earth(&mut p);
        push_be(&mut p, 512, 4); // Nx
        push_be(&mut p, 512, 4); // Ny
        p.extend_from_slice(&signed_lat_bytes(-20_000_000)); // La1 = -20°
        push_be(&mut p, 225_000_000, 4); // Lo1 = 225°
        p.push(0x08); // resolution flags
        p.extend_from_slice(&signed_lat_bytes(-60_000_000)); // LaD = -60°
        push_be(&mut p, 100_000_000, 4); // LoV = 100°
        push_be(&mut p, 12_700_000, 4); // Dx = 12700 m
        push_be(&mut p, 12_700_000, 4); // Dy = 12700 m
        p.push(0x80); // projection center: south pole on plane
        p.push(64); // scanning mode
        assert_eq!(p.len(), 51);

        let bytes = wrap_gds(20, 512 * 512, &p);
        let gds = parse_grid_definition(&bytes).expect("parse 3.20");
        let t = match gds.template {
            GridTemplate::PolarStereographic(t) => t,
            other => panic!("expected PolarStereographic, got {other:?}"),
        };
        assert_eq!((t.nx, t.ny), (512, 512));
        assert!((t.la1 - (-20.0)).abs() < 1e-9);
        assert!((t.lad - (-60.0)).abs() < 1e-9);
        assert!((t.lov - 100.0).abs() < 1e-9);
        assert!((t.dx_metres - 12_700.0).abs() < 1e-6);
        assert!(t.south_pole, "projection-center bit 1 set → south pole");
        assert_eq!(gds.dimensions(), Some((512, 512)));
        // The last point is derived from the projection, not substituted with
        // `LaD`/`LoV` as it was before #472. Checked against eccodes' own
        // point iterator: encoding this exact grid (via the eccodes 2.48
        // Python wheel, which can write the 512×512 values array) and running
        // `grib_get_data` from the pinned 2.34.1 CLI reports the last point as
        // (6.919425280, 182.657847210), i.e. -177.342152790 in the ±180
        // convention this crate reports.
        let CornerPair {
            lat_first: la1,
            lon_first: lo1,
            lat_last: la2,
            lon_last: lo2,
        } = gds.bounds().expect("polar stereo has bounds");
        assert_eq!((la1, lo1), (-20.0, 225.0), "first point unchanged");
        assert!(
            (la2 - 6.919_425_280).abs() < 1e-6 && (lo2 - (-177.342_152_790)).abs() < 1e-6,
            "derived last point ({la2}, {lo2}) should match eccodes' iterator"
        );
        assert_eq!(gds.template_name(), "polar_stereo");
    }

    /// Shape-of-earth code 1 is a producer-*specified* radius, so a §3.20 grid
    /// can declare a zero one and every number downstream stays finite: the
    /// forward map collapses the whole Earth onto the projected origin, the
    /// derived corner reads as the projection pole, and nothing says the grid
    /// is broken. `resolve_earth_shape` substitutes the mean sphere only where
    /// the radius is *unresolvable*, which a stated zero is not (#603).
    #[test]
    fn a_polar_stereo_grid_on_a_declared_radius_of_zero_reports_no_corner() {
        let mut p: Vec<u8> = Vec::new();
        p.push(1); // shape of earth: spherical, radius specified below
        p.push(0); // radius scale factor
        push_be(&mut p, 0, 4); // radius scaled value = 0
        p.extend_from_slice(&[0xFFu8; 10]); // major/minor axes: missing
        push_be(&mut p, 512, 4); // Nx
        push_be(&mut p, 512, 4); // Ny
        p.extend_from_slice(&signed_lat_bytes(-20_000_000)); // La1 = -20°
        push_be(&mut p, 225_000_000, 4); // Lo1 = 225°
        p.push(0x08); // resolution flags
        p.extend_from_slice(&signed_lat_bytes(-60_000_000)); // LaD = -60°
        push_be(&mut p, 100_000_000, 4); // LoV = 100°
        push_be(&mut p, 12_700_000, 4); // Dx = 12700 m
        push_be(&mut p, 12_700_000, 4); // Dy = 12700 m
        p.push(0x80); // projection center: south pole on plane
        p.push(64); // scanning mode
        assert_eq!(p.len(), 51);

        let bytes = wrap_gds(20, 512 * 512, &p);
        let gds = parse_grid_definition(&bytes).expect("parse 3.20");
        let GridTemplate::PolarStereographic(t) = gds.template else {
            panic!("expected PolarStereographic");
        };
        assert_eq!(
            t.earth_radius_m, 0.0,
            "the declared radius reaches us as-is"
        );
        assert_eq!(
            t.last_point(),
            None,
            "a collapsed plane cannot place the far corner"
        );
        assert_eq!(gds.bounds(), None, "so there is no corner pair to report");
        // The first point is stated by the message rather than derived, and
        // survives for the same reason a collapsed cone's does.
        let (la1, lo1) = gds.first_point().expect("the first point is stated");
        assert!((la1 - (-20.0)).abs() < 1e-9 && (lo1 - 225.0).abs() < 1e-9);
    }

    /// The same octets one step further along (#610): scale = 6, value = 1 is a
    /// *positive* radius of 1e-6 m, so the `> 0.0` guard the case above added
    /// passes and the plane still collapses — every point on Earth lands within
    /// a micrometre of an origin the message spaces 12.7 km apart. Written from
    /// the bytes rather than from the projector so the whole path is pinned:
    /// the shape-of-earth octets, `resolve_earth_shape`, and the corner walk.
    #[test]
    fn a_polar_stereo_grid_on_an_earth_smaller_than_its_cell_reports_no_corner() {
        let mut p: Vec<u8> = Vec::new();
        p.push(1); // shape of earth: spherical, radius specified below
        p.push(6); // radius scale factor: 10^-6
        push_be(&mut p, 1, 4); // radius scaled value = 1 → 1e-6 m
        p.extend_from_slice(&[0xFFu8; 10]); // major/minor axes: missing
        push_be(&mut p, 512, 4); // Nx
        push_be(&mut p, 512, 4); // Ny
        p.extend_from_slice(&signed_lat_bytes(-20_000_000)); // La1 = -20°
        push_be(&mut p, 225_000_000, 4); // Lo1 = 225°
        p.push(0x08); // resolution flags
        p.extend_from_slice(&signed_lat_bytes(-60_000_000)); // LaD = -60°
        push_be(&mut p, 100_000_000, 4); // LoV = 100°
        push_be(&mut p, 12_700_000, 4); // Dx = 12700 m
        push_be(&mut p, 12_700_000, 4); // Dy = 12700 m
        p.push(0x80); // projection center: south pole on plane
        p.push(64); // scanning mode
        assert_eq!(p.len(), 51);

        let bytes = wrap_gds(20, 512 * 512, &p);
        let gds = parse_grid_definition(&bytes).expect("parse 3.20");
        let GridTemplate::PolarStereographic(t) = gds.template else {
            panic!("expected PolarStereographic");
        };
        assert_eq!(
            t.earth_radius_m, 1e-6,
            "the declared radius reaches us as-is"
        );
        assert_eq!(
            t.last_point(),
            None,
            "a plane narrower than one cell cannot place the far corner"
        );
        assert_eq!(gds.bounds(), None, "so there is no corner pair to report");
        let (la1, lo1) = gds.first_point().expect("the first point is stated");
        assert!((la1 - (-20.0)).abs() < 1e-9 && (lo1 - 225.0).abs() < 1e-9);
    }

    #[test]
    fn template_3_90_round_trips_space_view() {
        let mut p: Vec<u8> = Vec::new();
        push_shape_of_earth(&mut p);
        push_be(&mut p, 3712, 4); // Nx
        push_be(&mut p, 3712, 4); // Ny
        p.extend_from_slice(&signed_lat_bytes(0)); // Lap = 0°
        push_be(&mut p, 0, 4); // Lop = 0°
        p.push(0); // resolution flags
        push_be(&mut p, 3622, 4); // dx (grid lengths)
        push_be(&mut p, 3622, 4); // dy (grid lengths)
        push_be(&mut p, 1_856_000, 4); // Xp = 1856.0 grid lengths
        push_be(&mut p, 1_856_000, 4); // Yp = 1856.0 grid lengths
        p.push(0); // scanning mode
        p.extend_from_slice(&signed_lat_bytes(180_000_000)); // orientation = 180°
        push_be(&mut p, 6_610_710, 4); // Nr
        push_be(&mut p, 0, 4); // Xo
        push_be(&mut p, 0, 4); // Yo
        assert_eq!(p.len(), 66);

        let bytes = wrap_gds(90, 3712 * 3712, &p);
        let gds = parse_grid_definition(&bytes).expect("parse 3.90");
        let t = match gds.template {
            GridTemplate::SpaceView(t) => t,
            other => panic!("expected SpaceView, got {other:?}"),
        };
        assert_eq!((t.nx, t.ny), (3712, 3712));
        assert_eq!(t.dx, 3622);
        assert!((t.xp - 1856.0).abs() < 1e-6);
        assert!((t.orientation - 180.0).abs() < 1e-9);
        assert_eq!(t.nr, Some(6_610_710));
        // Shape code 6 → WMO mean sphere (r_eq == r_pol).
        assert!((t.r_eq - 6_371_229.0).abs() < 1e-3);
        assert!((t.r_pol - 6_371_229.0).abs() < 1e-3);
        assert_eq!(gds.dimensions(), Some((3712, 3712)));
        // Space view carries only a sub-satellite point — no corner bounds.
        assert_eq!(gds.bounds(), None);
        assert_eq!(gds.template_name(), "space_view");
    }

    /// A shape-of-earth group: the shape, a radius in metres (scale 0) and
    /// axes in the shape's own unit (scale 0); `None` codes a value missing.
    fn earth_group(
        shape: u8,
        radius: Option<u32>,
        major: Option<u32>,
        minor: Option<u32>,
    ) -> Vec<u8> {
        let mut p = vec![shape];
        for v in [radius, major, minor] {
            match v {
                Some(v) => {
                    p.push(0);
                    p.extend_from_slice(&v.to_be_bytes());
                }
                None => p.extend_from_slice(&[0xFF; 5]),
            }
        }
        p
    }

    /// Every fallback `resolve_earth_shape` makes is reported as a repair
    /// naming what was used, and a group read as stated is not (#2004).
    #[test]
    fn an_earth_shape_read_in_place_of_what_it_states_is_a_repair() {
        let r = earth_shape_repair(30, &earth_group(1, None, None, None)).expect("radius missing");
        assert_eq!(
            r.message,
            "shape of the Earth 1 takes its radius from octets 16-20, which code it missing; \
             the reader uses the WMO mean sphere of 6371229 m"
        );
        assert_eq!((r.offset, r.octets), (15, 5));
        assert_eq!(r.used, "6371229 m");
        assert!(
            r.message.contains("WMO mean sphere of 6371229 m"),
            "{}",
            r.message
        );

        let r = earth_shape_repair(20, &earth_group(7, None, Some(6_378_137), None))
            .expect("minor axis missing");
        assert_eq!((r.offset, r.octets), (20, 10));
        assert_eq!(r.found, "the minor axis missing");
        assert_eq!(r.used, "6378137 m, 6356752.314 m");
        assert_eq!(
            r.message,
            "shape of the Earth 7 takes its axes from octets 21-30, which code the minor axis \
             missing; the reader uses WGS 84's in its place, axes of 6378137 m and \
             6356752.314 m"
        );

        let r = earth_shape_repair(12, &earth_group(3, None, None, Some(6_356)))
            .expect("major axis missing");
        assert_eq!(r.found, "the major axis missing");
        let r = earth_shape_repair(90, &earth_group(3, None, None, None)).expect("both missing");
        assert_eq!(r.found, "both axes missing");

        for (shape, what) in [
            (20, "reserved"),
            (200, "reserved for local use"),
            (255, "missing"),
            (10, "a shape this reader does not model"),
        ] {
            let r = earth_shape_repair(140, &earth_group(shape, None, None, None)).expect("unread");
            assert_eq!((r.offset, r.octets), (14, 1));
            assert_eq!(r.found, shape.to_string());
            assert!(r.message.contains(what), "{}", r.message);
            assert_eq!(r.used, "6371229 m");
            assert_eq!(
                r.message,
                format!(
                    "shape of the Earth {shape} is {what} in Code Table 3.2; the reader uses \
                     the WMO mean sphere of 6371229 m"
                )
            );
        }

        // Read as stated: a fixed shape, a stated radius or axes, and a
        // template that does not take the Earth from the group.
        assert_eq!(
            earth_shape_repair(30, &earth_group(6, None, None, None)),
            None
        );
        assert_eq!(
            earth_shape_repair(30, &earth_group(1, Some(6_371_000), None, None)),
            None
        );
        assert_eq!(
            earth_shape_repair(30, &earth_group(7, None, Some(6_378_137), Some(6_356_752))),
            None
        );
        assert_eq!(
            earth_shape_repair(0, &earth_group(255, None, None, None)),
            None
        );
        assert_eq!(earth_shape_repair(30, &[1, 0xFF]), None);
    }

    /// The template numbers v37 reserves that are easy to miss between
    /// defined neighbors: 3.1's 11 and 32, 4.0's 52 and 69, and 5.0's 52.
    #[test]
    fn the_generated_ranges_reserve_the_numbers_between_defined_templates() {
        use crate::template_ranges::*;
        for n in [6, 11, 32, 1201, 32767] {
            assert!(grid_template_reserved(n), "3.{n}");
        }
        for n in [0, 10, 12, 31, 33, 150, 32768, 65535] {
            assert!(!grid_template_reserved(n), "3.{n}");
        }
        for n in [52, 69, 16] {
            assert!(product_template_reserved(n), "4.{n}");
        }
        for n in [51, 53, 68, 70, 254] {
            assert!(!product_template_reserved(n), "4.{n}");
        }
        assert!(data_template_reserved(52));
        for n in [51, 53, 200, 49152, 65535] {
            assert!(!data_template_reserved(n), "5.{n}");
        }
    }

    #[test]
    fn earth_radius_matches_the_declared_shape() {
        // The radius the planar projections actually use. Getting these wrong by
        // one part in 1700 misplaces a continental grid by kilometres (#271), so
        // pin each spherical shape to its exact declared value.
        let shape = |code: u8| {
            let mut p = vec![code];
            p.extend_from_slice(&[0xFFu8; 15]); // scaled values all "missing"
            earth_radius_from_shape(&p)
        };
        assert_eq!(shape(0), 6_367_470.0, "shape 0 sphere");
        assert_eq!(shape(6), 6_371_229.0, "shape 6 sphere (the WMO default)");
        assert_eq!(shape(8), 6_371_200.0, "shape 8 sphere");
        // An oblate shape collapses to the spheroid's mean radius, which must sit
        // between the two axes rather than outside them.
        let wgs84 = shape(5);
        assert!(
            (6_356_752.0..6_378_137.0).contains(&wgs84),
            "WGS84 mean radius {wgs84} is not between the axes"
        );
        // A producer-specified shape whose scaled value is *missing* must not
        // yield a nonsense radius — `resolve_earth_shape` falls back, and the
        // radius stays a plausible Earth.
        for code in [1u8, 3, 7] {
            let r = shape(code);
            assert!(
                (6_300_000.0..6_400_000.0).contains(&r),
                "shape {code} with a missing scaled value gave radius {r}"
            );
        }
        // A producer-specified radius that *is* stated reaches the projections
        // as stated, however small (#610). Shape 1, scale = 6, value = 1 is a
        // legal encoding of 1e-6 m, and the substitution above deliberately
        // does not fire — the value is resolvable, just absurd.
        let mut micrometre = vec![1u8, 6];
        micrometre.extend_from_slice(&1u32.to_be_bytes());
        micrometre.extend_from_slice(&[0xFFu8; 10]);
        assert_eq!(earth_radius_from_shape(&micrometre), 1e-6);
        // Axes that describe no body give no radius rather than a mean that
        // looks healthy: a zero minor axis would otherwise average to 4,252 km,
        // and a prolate pair to a sphere between the two (#844).
        let axes = |major: u32, minor: u32| {
            let mut p = vec![7u8, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0];
            p.extend_from_slice(&major.to_be_bytes());
            p.push(0);
            p.extend_from_slice(&minor.to_be_bytes());
            earth_radius_from_shape(&p)
        };
        assert_eq!(axes(6_378_137, 0), 0.0, "zero minor axis");
        assert_eq!(axes(6_356_752, 6_378_137), 0.0, "prolate");
        assert!((axes(6_378_137, 6_356_752) - 6_371_008.667).abs() < 1e-3);
    }

    #[test]
    fn resolve_earth_shape_handles_fixed_and_specified_codes() {
        // Code 6 → WMO mean sphere.
        let mut sphere = vec![6u8];
        sphere.extend_from_slice(&[0u8; 15]);
        assert_eq!(resolve_earth_shape(&sphere), (6_371_229.0, 6_371_229.0));

        // Code 5 → WGS84 ellipsoid (oblate).
        let mut wgs84 = vec![5u8];
        wgs84.extend_from_slice(&[0u8; 15]);
        let (a, b) = resolve_earth_shape(&wgs84);
        assert!((a - 6_378_137.0).abs() < 1e-3 && b < a);

        // Code 7 → oblate, axes specified in metres via the scaled-value octets.
        // major = 6378137 m (scale 0), minor = 6356752 m (scale 0).
        let mut p = vec![0u8; 16];
        p[0] = 7;
        p[6] = 0; // major scale factor
        p[7..11].copy_from_slice(&6_378_137u32.to_be_bytes());
        p[11] = 0; // minor scale factor
        p[12..16].copy_from_slice(&6_356_752u32.to_be_bytes());
        let (a, b) = resolve_earth_shape(&p);
        assert!((a - 6_378_137.0).abs() < 1e-3, "r_eq = {a}");
        assert!((b - 6_356_752.0).abs() < 1e-3, "r_pol = {b}");

        // Code 1 → spherical radius specified in metres (octets 16-20),
        // here with a scale factor of 1 (value 63712290 · 10⁻¹).
        let mut p1 = vec![0u8; 16];
        p1[0] = 1;
        p1[1] = 1; // scale factor
        p1[2..6].copy_from_slice(&63_712_290u32.to_be_bytes());
        let (a, b) = resolve_earth_shape(&p1);
        assert!((a - 6_371_229.0).abs() < 1e-3 && (a - b).abs() < 1e-9);
    }

    #[test]
    fn template_3_90_missing_nr_sentinel_yields_none() {
        // 16-byte shape block + 50 bytes of template fields (p[16..66]).
        let mut p: Vec<u8> = Vec::new();
        push_shape_of_earth(&mut p);
        p.extend_from_slice(&[0u8; 50]);
        assert_eq!(p.len(), 66);
        // Nr occupies p[54..58]; set it to the all-ones missing sentinel.
        p[54..58].copy_from_slice(&U32_MISSING.to_be_bytes());

        let bytes = wrap_gds(90, 0, &p);
        let gds = parse_grid_definition(&bytes).expect("parse 3.90");
        let t = match gds.template {
            GridTemplate::SpaceView(t) => t,
            _ => unreachable!(),
        };
        assert_eq!(t.nr, None);
    }

    #[test]
    fn unsupported_template_round_trips_with_label() {
        let mut bytes = build_gds_3_0();
        // Template number lives at section octets 13–14 = bytes 12–13.
        bytes[12..14].copy_from_slice(&99u16.to_be_bytes());
        let gds = parse_grid_definition(&bytes).expect("parse");
        assert!(matches!(gds.template, GridTemplate::Unsupported(99)));
        assert_eq!(gds.template_name(), "unsupported(3.99)");
        assert_eq!(gds.dimensions(), None);
        assert_eq!(gds.bounds(), None);
        assert_eq!(gds.scanning_mode(), None);
    }

    fn some(vs: &[f64]) -> Vec<Option<f64>> {
        vs.iter().map(|v| Some(*v)).collect()
    }

    #[test]
    fn undo_alternate_rows_flips_only_odd_rows() {
        // 3 rows of 4. Rows 0 and 2 stay; row 1 (odd) reverses.
        let mut v = some(&[
            1.0, 2.0, 3.0, 4.0, // row 0
            8.0, 7.0, 6.0, 5.0, // row 1, stored reversed
            9.0, 10.0, 11.0, 12.0, // row 2
        ]);
        undo_alternate_rows(&mut v, 4);
        assert_eq!(
            v,
            some(&[
                1.0, 2.0, 3.0, 4.0, //
                5.0, 6.0, 7.0, 8.0, //
                9.0, 10.0, 11.0, 12.0,
            ])
        );
    }

    #[test]
    fn undo_alternate_rows_carries_masked_points() {
        let mut v = vec![Some(1.0), None, Some(3.0), None, Some(6.0), Some(4.0)];
        undo_alternate_rows(&mut v, 3); // row 1 = [None, 6, 4] -> [4, 6, None]
        assert_eq!(
            v,
            vec![Some(1.0), None, Some(3.0), Some(4.0), Some(6.0), None]
        );
    }

    #[test]
    fn undo_alternate_rows_leaves_trailing_partial_row() {
        // 4 full elems (row 0) + 4 (row 1) + 2 trailing: the partial row is
        // shorter than ni and must not be touched (would corrupt it).
        let mut v = some(&[1.0, 2.0, 8.0, 7.0, 99.0, 98.0]);
        undo_alternate_rows(&mut v, 2);
        assert_eq!(v, some(&[1.0, 2.0, 7.0, 8.0, 99.0, 98.0]));
    }

    /// A row width that overflows when doubled must stop, not wrap.
    ///
    /// `ni` is a `u32` from §3 widened to `usize`; the decoder's cap bounds
    /// `ni · nj`, which says nothing about `ni` when `nj` is zero. On a 32-bit
    /// target the first row start then wraps — this is that same arithmetic,
    /// written at a width where any target reaches it.
    #[test]
    fn undo_alternate_rows_does_not_overflow_on_a_huge_width() {
        let mut v = some(&[1.0, 2.0, 3.0]);
        undo_alternate_rows(&mut v, usize::MAX);
        assert_eq!(v, some(&[1.0, 2.0, 3.0]));
        undo_alternate_rows(&mut v, usize::MAX / 2 + 1);
        assert_eq!(v, some(&[1.0, 2.0, 3.0]));
    }

    #[test]
    fn undo_alternate_rows_ni_zero_is_noop() {
        let mut v = some(&[1.0, 2.0, 3.0]);
        undo_alternate_rows(&mut v, 0);
        assert_eq!(v, some(&[1.0, 2.0, 3.0]));
    }

    #[test]
    fn scan_flag_constants_match_table_3_4() {
        // scanningMode 80 (NBM): j-positive (0x40) + alternate rows (0x10).
        let sm: u8 = 80;
        assert_eq!(sm, 0x40 | SCAN_ALTERNATE_ROWS);
        assert!(sm & SCAN_ALTERNATE_ROWS != 0);
        assert!(sm & SCAN_J_CONSECUTIVE == 0);
    }
    /// The `PL` reader refuses every shape it cannot read honestly.
    ///
    /// Both the entry size and the byte count come from the file, so these are
    /// the values a fuzzer reaches first. The rule throughout is that a list
    /// this cannot read exactly becomes `None` rather than a shorter list: a
    /// fabricated or dropped row would put a wrong grid in front of someone
    /// with no indication anything was missing.
    #[test]
    fn optional_row_widths_refuses_what_it_cannot_read_exactly() {
        // Four rows of two octets, immediately after a 4-byte "template".
        let payload = [0xAA, 0xAA, 0xAA, 0xAA, 0, 20, 0, 24, 0, 24, 0, 20];
        assert_eq!(
            parse_optional_row_widths(&payload, 4, 2),
            Some(vec![20, 24, 24, 20])
        );

        // No list declared, and entries too wide to fit a u32.
        assert_eq!(parse_optional_row_widths(&payload, 4, 0), None);
        assert_eq!(parse_optional_row_widths(&payload, 4, 5), None);
        assert_eq!(parse_optional_row_widths(&payload, 4, 255), None);

        // A trailing partial entry: 8 bytes is not a whole number of 3-octet
        // widths, so this is a section that does not say what it claims.
        // Truncating to two rows would invent a grid.
        assert_eq!(parse_optional_row_widths(&payload, 4, 3), None);

        // No bytes after the template, and a template longer than the payload
        // — neither may index out of bounds.
        assert_eq!(parse_optional_row_widths(&payload, payload.len(), 2), None);
        assert_eq!(
            parse_optional_row_widths(&payload, payload.len() + 99, 2),
            None
        );

        // Four octets is the widest entry that fits, read big-endian.
        assert_eq!(
            parse_optional_row_widths(&[0xFF, 0xFF, 0xFF, 0xFF], 0, 4),
            Some(vec![u32::MAX])
        );
    }

    /// A section declaring no rows is not a reduced grid.
    ///
    /// `Nj = 0` with a list the section does not carry makes the length gate
    /// agree with itself — zero entries, zero rows — and `dimensions` would then
    /// report a `0 × 0` raster for a message that states no shape at all. The
    /// same octets read as a regular Gaussian grid report `None`, and that is
    /// the honest answer for both.
    #[test]
    fn a_section_with_no_rows_is_not_a_reduced_grid() {
        let mut payload = vec![0u8; TEMPLATE_3_40_LEN];
        payload[16..20].copy_from_slice(&u32::MAX.to_be_bytes()); // Ni missing
        payload[20..24].copy_from_slice(&0u32.to_be_bytes()); // Nj = 0
        let widths = parse_optional_row_widths(&payload, TEMPLATE_3_40_LEN, 2);
        assert_eq!(widths, None, "there are no bytes past the template");
        let template = parse_template_3_40(&payload, 2, &[]).expect("parses");
        assert!(template.is_reduced, "the section declares a list");

        let gds = GridDefinitionSection {
            section_length: 14 + TEMPLATE_3_40_LEN as u32,
            source: 0,
            num_data_points: 0,
            optional_list_octet_size: 2,
            optional_list_interp: 1,
            template_number: 40,
            template: GridTemplate::Gaussian(template),
            row_widths: Vec::new(),
            section_offset: 0,
            fingerprint: GridFingerprint::EMPTY,
        };
        assert_eq!(gds.points_per_row(), None, "no rows, no PL list");
        assert_eq!(gds.dimensions(), None, "and so no raster either");
    }

    /// A `PL` list of the wrong length never produces a grid name.
    ///
    /// The classification is gated on the list holding exactly `Nj` rows. A
    /// list of any other length describes a grid this does not understand, and
    /// `O32` on it would be a confident guess — the failure the `size_label`
    /// seam exists to avoid.
    #[test]
    fn a_pl_list_that_is_not_nj_rows_is_not_classified() {
        // Octahedral widths, but three rows where Nj declares four.
        let mut payload = vec![0u8; TEMPLATE_3_40_LEN];
        payload[20..24].copy_from_slice(&4u32.to_be_bytes());
        payload[53..57].copy_from_slice(&1u32.to_be_bytes());
        for width in [20u16, 24, 28] {
            payload.extend_from_slice(&width.to_be_bytes());
        }
        let widths =
            parse_optional_row_widths(&payload, TEMPLATE_3_40_LEN, 2).expect("a readable list");
        let template = parse_template_3_40(&payload, 2, &widths).expect("parses");
        assert!(template.is_reduced, "a list is present");
        assert!(
            !template.is_octahedral,
            "but it is not the declared Nj rows"
        );
    }

    /// A §3.12 GDS truncated inside its payload must be rejected, not read past.
    /// §3.12 is the longest of the planar templates at 84 octets, so a producer
    /// that writes a 3.10-sized section and calls it 3.12 is the realistic way to
    /// arrive here.
    #[test]
    fn a_truncated_template_3_12_is_rejected() {
        // Section header (length, number 3), source, point count, optional-list
        // octets, template number 12 — then a payload one byte short of the 70
        // the template needs.
        let payload_len = 69usize;
        let section_len = 14 + payload_len;
        let mut gds = Vec::with_capacity(section_len);
        gds.extend_from_slice(&(section_len as u32).to_be_bytes());
        gds.push(3);
        gds.push(0);
        gds.extend_from_slice(&720u32.to_be_bytes());
        gds.push(0);
        gds.push(0);
        gds.extend_from_slice(&12u16.to_be_bytes());
        gds.resize(section_len, 0);

        let err =
            parse_grid_definition(&gds).expect_err("a 70-byte payload cannot fit in 69 bytes");
        let text = format!("{err}");
        assert!(
            text.contains("3.12") && text.contains("70"),
            "unexpected error: {text}"
        );
    }

    /// A §3.140 GDS truncated inside its payload must be rejected, not read past.
    #[test]
    fn a_truncated_template_3_140_is_rejected() {
        let payload_len = 49usize;
        let section_len = 14 + payload_len;
        let mut gds = Vec::with_capacity(section_len);
        gds.extend_from_slice(&(section_len as u32).to_be_bytes());
        gds.push(3);
        gds.push(0);
        gds.extend_from_slice(&320u32.to_be_bytes());
        gds.push(0);
        gds.push(0);
        gds.extend_from_slice(&140u16.to_be_bytes());
        gds.resize(section_len, 0);

        let err =
            parse_grid_definition(&gds).expect_err("a 50-byte payload cannot fit in 49 bytes");
        let text = format!("{err}");
        assert!(
            text.contains("3.140") && text.contains("50"),
            "unexpected error: {text}"
        );
    }

    /// A §3.101 shorter than its 35 octets is malformed, not a grid with fewer
    /// fields: truncating the UUID must refuse rather than read past the section.
    #[test]
    fn a_truncated_template_3_101_is_refused() {
        let bytes = std::fs::read("tests/fixtures/icon_d2_t_2m.grib2").expect("fixture");
        // Walk from past §0 to §3 (DWD writes a §2 between).
        let mut at = 16;
        while bytes[at + 4] != 3 {
            at += u32::from_be_bytes(bytes[at..at + 4].try_into().expect("4")) as usize;
        }
        let section = &bytes[at..at + 35];
        assert_eq!(section[..4], 35u32.to_be_bytes(), "§3.101 is 35 octets");
        let mut short = section.to_vec();
        short.truncate(34);
        short[..4].copy_from_slice(&34u32.to_be_bytes());
        assert!(parse_grid_definition(&short).is_err());
        assert!(parse_grid_definition(section).is_ok());
    }
}

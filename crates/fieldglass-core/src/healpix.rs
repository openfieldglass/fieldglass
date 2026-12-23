//! Functions that convert between a HEALPix pixel number and its position,
//! and resample a HEALPix field onto a latitude and longitude grid.
//!
//! HEALPix (Górski et al. 2005) divides the sphere into `12·Nside²` pixels of
//! equal area, arranged on rings of constant latitude. GRIB2 template 3.150
//! carries a field on one. Unlike every other grid Fieldglass reads, it is a
//! single list of pixels rather than a rectangle: there are no rows and
//! columns, only a pixel number. [`npix`] gives the pixel count for an
//! `Nside`, which is capped at [`MAX_NSIDE`] because it comes from the file.
//!
//! A file states one of two orders for the pixel numbers:
//!
//! - RING numbers pixels along each ring in turn, north to south.
//!   [`pix2ang_ring`] gives a RING pixel's center, and [`ang2pix_ring`] the
//!   pixel containing a point.
//! - NESTED groups each of the twelve base pixels into a tree, so a pixel's
//!   four children are numbered together, which makes working across
//!   resolutions cheap. [`nest2ring`] converts a NESTED number to RING, so the
//!   same position math serves both.
//!
//! [`pix2ang`] gives a pixel's center in whichever order the file declared.
//!
//! To be drawn, the field is put on a regular latitude and longitude grid.
//! Each grid point takes the value of the pixel that contains it.
//! [`healpix_render_dims`] and [`healpix_render_grid`] choose that grid from
//! the pixel size, no finer than the shared 0.5° cap of
//! [`global_grid`](crate::global_grid), since a finer grid would only repeat
//! pixels. [`resample_to_global`] resamples onto it, and
//! [`resample_to_latlon`] onto a grid you choose.
//! [`resample_to_global_rotated`] does the same for a grid turned in longitude
//! from the standard one, as a GRIB2 message may state.
//!
//! Positions are checked against eccodes: RING against the pinned 2.34.1, and
//! NESTED against a newer release, because 2.34.1 can place RING pixels only.

use std::f64::consts::PI;

use crate::global_grid::{GlobalGrid, SYNTHESIS_NI, SYNTHESIS_STEP_DEG, SynthesizedField};

/// Face-to-ring offsets from the HEALPix reference implementation: for each of
/// the twelve base faces, the ring row and the phi column its corner sits on.
/// The four north faces, four equatorial, four south, in face order.
const JRLL: [u64; 12] = [2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4];
const JPLL: [u64; 12] = [1, 3, 5, 7, 0, 2, 4, 6, 1, 3, 5, 7];

/// Largest `Nside` these maps will work on.
///
/// `Nside` reaches them from four untrusted octets, and the pixel arithmetic
/// runs to about `12·Nside²`, which passes `u64::MAX` above 2³¹. Rather than
/// widen every intermediate, the range where `u64` is sound is stated once and
/// everything above it is refused. `2²⁴` leaves four orders of magnitude of
/// headroom in `u64` and is still some six orders above any published grid —
/// ECMWF's HEALPix open data is Nside 1024 — so the only messages this turns
/// away are malformed.
///
/// The limit may rise in a later release, never fall.
pub const MAX_NSIDE: u32 = 1 << 24;

/// Total pixels on a HEALPix sphere of this `nside`. Zero for `nside = 0`,
/// which is not a grid.
///
/// Computed in `u128` and clamped, because `nside` reaches this straight from
/// a message's four untrusted octets and `12·Nside²` passes `u64::MAX` above
/// `Nside = 2³¹`. Clamping keeps the bounds checks below sound — every pixel
/// number is then "in range", so nothing indexes past an array — while the
/// real refusal happens where the bytes are parsed.
pub fn npix(nside: u32) -> u64 {
    // `u128` so this stays total for an `nside` past `MAX_NSIDE`: callers use
    // it as a bound, and a wrapped count would make an out-of-range pixel look
    // in range.
    let n = nside as u128;
    u64::try_from(12 * n * n).unwrap_or(u64::MAX)
}

/// Pixels in the north polar cap — those on rings above the equatorial belt.
fn ncap(nside: u32) -> u64 {
    let n = nside as u128;
    u64::try_from(2 * n * n.saturating_sub(1)).unwrap_or(u64::MAX)
}

/// Center of RING-ordered pixel `ipix` as `(lat, lon)` in degrees, longitude in
/// `[0, 360)`.
///
/// `None` when `nside` is zero or the pixel is off the sphere.
///
/// The sphere is in three parts and each has its own closed form: two polar
/// caps, where ring `i` holds `4i` pixels and the rings crowd towards the pole,
/// and the equatorial belt, where every ring holds `4·Nside` and alternate
/// rings are offset by half a pixel — the `fodd` term, and the thing most
/// easily got wrong, since a grid with it dropped still looks plausible.
pub fn pix2ang_ring(nside: u32, ipix: u64) -> Option<(f64, f64)> {
    let npix = npix(nside);
    if nside == 0 || nside > MAX_NSIDE || ipix >= npix {
        return None;
    }
    let n = nside as u64;
    let nf = nside as f64;
    let ncap = ncap(nside);

    let (z, phi) = if ipix < ncap {
        // North polar cap. Inverting `ipix = 2·i·(i−1)` for the ring index.
        let iring = (((1.0 + (1.0 + 2.0 * ipix as f64).sqrt()) * 0.5).floor()) as u64;
        let iphi = ipix - 2 * iring * (iring - 1);
        (
            1.0 - (iring * iring) as f64 / (3.0 * nf * nf),
            (iphi as f64 + 0.5) * PI / (2.0 * iring as f64),
        )
    } else if ipix < npix - ncap {
        // Equatorial belt: every ring holds 4·Nside pixels.
        let ip = ipix - ncap;
        let iring = ip / (4 * n) + n;
        // One-based within the ring, matching the reference implementation:
        // the stagger below is *subtracted*, so an off-by-one here shifts every
        // other ring by a whole pixel and still looks like a grid.
        let iphi = ip % (4 * n) + 1;
        // Alternate rings are offset by half a pixel, which is what makes the
        // pixels interlock rather than stack.
        let fodd = if (iring + n) % 2 == 1 { 1.0 } else { 0.5 };
        (
            (2 * n) as f64 - iring as f64,
            (iphi as f64 - fodd) * PI / (2.0 * nf),
        )
    } else {
        // South polar cap: the north form, counted from the other pole.
        let ip = npix - ipix;
        let iring = (((1.0 + (2.0 * ip as f64 - 1.0).sqrt()) * 0.5).floor()) as u64;
        let iphi = 4 * iring + 1 - (ip - 2 * iring * (iring - 1));
        (
            -1.0 + (iring * iring) as f64 / (3.0 * nf * nf),
            (iphi as f64 - 0.5) * PI / (2.0 * iring as f64),
        )
    };

    // The equatorial branch above returns `2n − iring`, still to be scaled.
    let z = if ipix >= ncap && ipix < npix - ncap {
        z * 2.0 / (3.0 * nf)
    } else {
        z
    };

    Some((
        z.clamp(-1.0, 1.0).asin().to_degrees(),
        phi.rem_euclid(2.0 * PI).to_degrees(),
    ))
}

/// RING pixel containing `(lat, lon)` in degrees — the inverse of
/// [`pix2ang_ring`]. `None` when `nside` is zero or the position is not finite.
pub fn ang2pix_ring(nside: u32, lat: f64, lon: f64) -> Option<u64> {
    if nside == 0 || nside > MAX_NSIDE || !lat.is_finite() || !lon.is_finite() {
        return None;
    }
    let n = nside as u64;
    let nf = nside as f64;
    let z = lat.to_radians().sin().clamp(-1.0, 1.0);
    let za = z.abs();
    // Longitude in units of 90 degrees, wrapped into [0, 4).
    let tt = (lon.rem_euclid(360.0) / 90.0).rem_euclid(4.0);

    if za <= 2.0 / 3.0 {
        // Equatorial belt: the pixel is where two diagonal edge families cross.
        let temp1 = nf * (0.5 + tt);
        let temp2 = nf * z * 0.75;
        let jp = (temp1 - temp2) as i64; // ascending edge index
        let jm = (temp1 + temp2) as i64; // descending edge index
        // `jp - jm` is signed — negative for the northern half of the belt — so
        // this stays in `i64`. Clamping it at zero instead shifts the ring by
        // one and returns a neighboring pixel, which still looks like an
        // answer.
        let ir = n as i64 + 1 + jp - jm; // ring, counted from the top of the belt
        let kshift = 1 - (ir & 1);
        let ip = ((jp + jm + kshift + 1 - n as i64) / 2).rem_euclid(4 * n as i64);
        Some(ncap(nside) + (ir as u64 - 1) * 4 * n + ip as u64)
    } else {
        // Polar cap: rings crowd towards the pole, so the ring index comes from
        // the distance to it rather than from a linear scale.
        let tp = tt - tt.floor();
        let tmp = nf * (3.0 * (1.0 - za)).sqrt();
        let jp = (tp * tmp) as u64;
        let jm = ((1.0 - tp) * tmp) as u64;
        let ir = jp + jm + 1;
        let ip = ((tt * ir as f64) as u64) % (4 * ir);
        Some(if z > 0.0 {
            2 * ir * (ir - 1) + ip
        } else {
            npix(nside) - 2 * ir * (ir + 1) + ip
        })
    }
}

/// Take every other bit of `v` (bits 0, 2, 4, …) and pack them down.
///
/// A NESTED pixel number interleaves its within-face `x` and `y` bits, so
/// pulling them apart is what turns it back into a position on its face. An
/// explicit loop rather than the usual chain of masks and shifts: it runs once
/// per pixel at decode, never in an inner loop, and this way it is checkable by
/// eye.
fn compress_bits(v: u64) -> u64 {
    let mut out = 0u64;
    for b in 0..32u32 {
        out |= ((v >> (2 * b)) & 1) << b;
    }
    out
}

/// Convert a NESTED pixel number to its RING equivalent.
///
/// `None` when `nside` is not a power of two — NESTED is a quadtree over each
/// base face, so it is only defined there, while RING works for any `nside` —
/// or when the pixel is off the sphere.
pub fn nest2ring(nside: u32, ipnest: u64) -> Option<u64> {
    if nside == 0 || nside > MAX_NSIDE || !nside.is_power_of_two() || ipnest >= npix(nside) {
        return None;
    }
    let n = nside as u64;
    let npface = n * n;
    // `ipnest < npix(nside) == 12 · npface`, so the face number is 0..12 and
    // fits `usize` on any target.
    let face = (ipnest / npface) as usize;
    let pix = ipnest % npface;
    // The interleaved bits are the pixel's (x, y) within its face.
    let ix = compress_bits(pix);
    let iy = compress_bits(pix >> 1);

    let nl4 = 4 * n;
    let jr = JRLL[face] * n - ix - iy - 1;
    let (nr, n_before, kshift) = if jr < n {
        (jr, 2 * jr * (jr - 1), 0)
    } else if jr > 3 * n {
        let nr = nl4 - jr;
        (nr, npix(nside) - 2 * (nr + 1) * nr, 0)
    } else {
        (n, ncap(nside) + (jr - n) * nl4, (jr - n) & 1)
    };

    // `ix - iy` is genuinely signed — it is negative for every pixel below its
    // face's diagonal — so this step leaves unsigned arithmetic rather than
    // wrapping through it.
    let mut jp = ((JPLL[face] * nr) as i64 + ix as i64 - iy as i64 + 1 + kshift as i64) / 2;
    let nl4 = nl4 as i64;
    if jp > nl4 {
        jp -= nl4;
    } else if jp < 1 {
        jp += nl4;
    }
    Some(n_before + jp as u64 - 1)
}

/// How a HEALPix field numbers its pixels: along the rings of equal latitude,
/// or by the hierarchical NESTED scheme (Górski et al. 2005, section 4; GRIB2
/// code table 3.12, 0 ring and 1 nested) (#1075).
///
/// What [`pix2ang`] and the resampling functions take where they took a
/// `nested: bool`, `true` being [`Nested`](Self::Nested).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
#[non_exhaustive]
pub enum PixelOrdering {
    /// RING: pixels numbered along each ring of equal latitude, north to south.
    Ring,
    /// NESTED: pixels numbered within each base pixel's quadtree.
    Nested,
}

impl PixelOrdering {
    /// Whether this is [`Nested`](Self::Nested).
    #[must_use]
    pub const fn is_nested(self) -> bool {
        matches!(self, Self::Nested)
    }
}

/// Center of a pixel in whichever ordering the message declared.
///
/// NESTED goes through [`nest2ring`] rather than getting its own position map,
/// so there is one implementation of where a pixel is and only the indexing
/// differs.
pub fn pix2ang(nside: u32, ipix: u64, ordering: PixelOrdering) -> Option<(f64, f64)> {
    let ring = if ordering.is_nested() {
        nest2ring(nside, ipix)?
    } else {
        ipix
    };
    pix2ang_ring(nside, ring)
}

/// Resample a HEALPix field onto a regular lat/lon grid.
///
/// Each output point takes the value of the HEALPix pixel that *contains* it —
/// nearest-cell, found in closed form by [`ang2pix_ring`] rather than by search.
/// `values` is indexed by pixel number in the message's own ordering, so a
/// NESTED field is reindexed through [`nest2ring`] here and nowhere else.
///
/// # This is lossy, and differently so from spectral synthesis
///
/// A spectral field is band-limited: its coefficients evaluate anywhere, so any
/// grid at or above the minimum reproduces it *exactly*. HEALPix is a sampled
/// grid, so this is a resample. Above the pixel scale the output merely repeats
/// pixels — blocky, but nothing is lost; below it, pixels are skipped and the
/// field is genuinely downsampled. Callers choose the grid accordingly.
///
/// Returns `None` if `values` is not `12·Nside²` long, which would mean the
/// caller paired a field with the wrong geometry.
pub fn resample_to_latlon(
    nside: u32,
    ordering: PixelOrdering,
    values: &[Option<f64>],
    lats: &[f64],
    lons: &[f64],
) -> Option<Vec<Option<f64>>> {
    let npix = npix(nside);
    if nside == 0 || nside > MAX_NSIDE || values.len() as u64 != npix {
        return None;
    }
    // A NESTED field is permuted into RING order once, rather than per output
    // point: the output grid is normally larger than the field, so doing it the
    // other way round would run the reindex more often than there are pixels.
    let ring_values: Option<Vec<Option<f64>>> = if ordering.is_nested() {
        let mut v = vec![None; values.len()];
        for (ipnest, value) in values.iter().enumerate() {
            let ring = nest2ring(nside, ipnest as u64)?;
            // Both pixel numberings run over the same `npix`, which the guard
            // above pinned to `values.len()` — an in-memory length, so every
            // index here fits `usize` however wide it is.
            v[ring as usize] = *value;
        }
        Some(v)
    } else {
        None
    };
    let source = ring_values.as_deref().unwrap_or(values);

    let mut out = Vec::with_capacity(lats.len() * lons.len());
    for &lat in lats {
        for &lon in lons {
            out.push(
                // Same bound as the reindex above: `p < npix == source.len()`.
                ang2pix_ring(nside, lat, lon)
                    .and_then(|p| source.get(p as usize).copied())
                    .flatten(),
            );
        }
    }
    Some(out)
}

/// Choose the regular lat/lon grid to resample a HEALPix field onto.
///
/// A HEALPix pixel subtends `sqrt(4π/Npix) = sqrt(π/3)/Nside` radians, or
/// `58.63/Nside` degrees, so sampling at that step visits every pixel and skips
/// none. That is the rule — and it is a different rule from the spectral one
/// ([`crate::sht::spectral_render_dims`]), for a reason worth keeping straight:
/// a spectral field is band-limited and any grid at or above its minimum
/// reproduces it *exactly*, while HEALPix is a sampled grid, so this is a
/// genuine resample. Finer than the pixel scale merely repeats pixels; coarser
/// drops them.
///
/// Capped at the same [`SYNTHESIS_STEP_DEG`] the spectral path pins. Past that
/// the memory is what runs out first: Nside 1024 at its own pixel scale is
/// about 6285×3143 points, some 300 MB of `Option<f64>`, and past what a viewer
/// can show. A large `Nside` is therefore downsampled, exactly as a large
/// truncation already is.
pub fn healpix_render_dims(nside: u32) -> (usize, usize) {
    // sqrt(pi/3) in degrees: the angular size of a HEALPix pixel times Nside.
    const PIXEL_DEG_TIMES_NSIDE: f64 = 58.632_047_691_1;
    let step = (PIXEL_DEG_TIMES_NSIDE / nside as f64).max(SYNTHESIS_STEP_DEG);
    // Round the point count *up*: rounding to nearest can land a step coarser
    // than a pixel — at Nside 2 it gives 30° against a 29.3° pixel — and then
    // pixels are skipped, which is the one thing this rule exists to prevent.
    // Up to an even `ni` as well, so the pole-to-pole grid has a whole number
    // of rows and `nj = ni/2 + 1` holds exactly, at the cap included.
    let ni = (((360.0 / step).ceil() as usize).next_multiple_of(2)).max(2);
    let ni = ni.min(SYNTHESIS_NI);
    (ni, ni / 2 + 1)
}

/// [`healpix_render_dims`] as the grid itself.
pub fn healpix_render_grid(nside: u32) -> GlobalGrid {
    GlobalGrid::from(healpix_render_dims(nside))
}

/// Resample a HEALPix field onto the grid [`healpix_render_grid`] chooses for
/// its `Nside`, and hand that grid back with it.
///
/// The pairing is the point: the field and the grid it is on come from one
/// call, so a host cannot declare one shape in its render meta and evaluate at
/// another. Returns `None` on the same mismatch
/// [`resample_to_latlon`] does — `values` not `12·Nside²` long.
///
/// Places the grid Górski et al. define, with base pixels 0 and 8 centered on
/// the 45° meridian. [`resample_to_global_rotated`] places one turned from there.
pub fn resample_to_global(
    nside: u32,
    ordering: PixelOrdering,
    values: &[Option<f64>],
) -> Option<SynthesizedField> {
    resample_to_global_rotated(nside, ordering, STANDARD_LON_FIRST_DEG, values)
}

/// Longitude, in degrees, of the meridian through the centers of base pixels 0
/// and 8 on the grid Górski et al. (2005) define: 45°. Every other function in
/// this module places pixels on that grid.
///
/// GRIB2 template 3.150 states this longitude in octets 36-39 rather than
/// assuming it. WMO's note to the octet ("Lo") defines it as the longitude of
/// the line dividing rhomboids 0 and 8 vertically, given in microdegrees, and
/// gives 45 as an example, not as the only value. A message stating another
/// value describes the same grid turned about the polar axis by the
/// difference; [`resample_to_global_rotated`] places it.
pub const STANDARD_LON_FIRST_DEG: f64 = 45.0;

/// [`resample_to_global`] for a grid whose base pixels 0 and 8 are centered on
/// `lon_first_deg` rather than on [`STANDARD_LON_FIRST_DEG`].
///
/// The whole grid is turned eastward by `lon_first_deg − 45` about the polar
/// axis, so the output point at `(lat, lon)` takes the pixel the standard grid
/// has at `(lat, lon − (lon_first_deg − 45))`. The output grid is the same one
/// [`resample_to_global`] returns; only which pixel lands where changes. At
/// `lon_first_deg = 45` the result is identical to [`resample_to_global`]'s,
/// bit for bit.
///
/// Returns `None` where [`resample_to_global`] does, and when `lon_first_deg`
/// is not finite, which places no pixel anywhere.
pub fn resample_to_global_rotated(
    nside: u32,
    ordering: PixelOrdering,
    lon_first_deg: f64,
    values: &[Option<f64>],
) -> Option<SynthesizedField> {
    if !lon_first_deg.is_finite() {
        return None;
    }
    // Reduced to one turn first: `Lo` reaches this from four octets, up to
    // 4294.97°, and subtracting thousands of degrees from each longitude would
    // spend the low bits of every one. Zero stays zero, so 45 is unchanged.
    let shift = (lon_first_deg - STANDARD_LON_FIRST_DEG).rem_euclid(360.0);
    let grid = healpix_render_grid(nside);
    let (lats, lons) = grid.axes();
    // Where each output longitude sits on the standard grid. A zero shift
    // leaves every longitude untouched, so the standard case is unchanged.
    // `ang2pix_ring` wraps any finite longitude itself.
    let lons: Vec<f64> = lons.into_iter().map(|lon| lon - shift).collect();
    let out = resample_to_latlon(nside, ordering, values, &lats, &lons)?;
    Some((grid, out))
}

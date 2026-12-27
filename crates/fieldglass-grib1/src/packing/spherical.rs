//! Spherical-harmonic coefficient encoding — GRIB1 BDS flag bit 0 = 1.
//!
//! Used by IFS analyses and other spectral-model output. The section holds the
//! *spectral coefficients* of the field, not values on a grid: there is nothing
//! to sample, and recovering a grid needs an inverse Legendre transform. So this
//! module decodes the coefficients and stops there, and a spectral message is
//! not routed through the scalar `decode_message_values` path — exactly as the
//! true `matrixOfValues` form isn't, and for the same reason (see
//! [`super::matrix`]). [`crate::Grib1Reader::decode_spectral_message`] is the
//! entry point; the inverse transform that does recover a grid lives one level
//! up, in [`crate::Grib1Reader::synthesize_spectral_global`].
//!
//! Two packings exist and both decode here:
//!
//! - `spectral_simple`: the whole array is simple-packed, except the real part
//!   of the `(0, 0)` coefficient — the field mean — which is lifted out into the
//!   section header as a bare IBM float so its magnitude doesn't swamp the
//!   quantization of every other coefficient.
//! - `spectral_complex`: coefficients up to a *sub-truncation* (`n ≤ KS`) are
//!   stored as raw IBM floats, and the rest are simple-packed after division by
//!   a Laplacian operator `(n·(n+1))^P`. That flattens the steep fall-off of a
//!   spectral field's amplitude with degree, so a modest `bitsPerValue` still
//!   resolves the small high-degree coefficients.
//!
//! Ported from eccodes' `DataComplexPacking::unpack_real` and
//! `DataG1ShSimplePacking::unpack` — the code `grib_get_data` runs — and
//! validated against its output on a real T63 message.

use fieldglass_core::bits::{BitReader, ibm_float_to_f64};
use fieldglass_core::error::counted;
use fieldglass_core::unpacking::unpack_simple_into;
use fieldglass_core::{FieldglassError, StoredRuns};

use crate::bds::{
    BdsHeader, SPECTRAL_COMPLEX_DATA_OFFSET, SPECTRAL_SIMPLE_DATA_OFFSET, SphericalExtendedHeader,
};

use super::{Grib1Packing, message_scaling};

/// Bit width of one unpacked sub-truncation coefficient part: a 4-byte IBM
/// float. eccodes hard-codes the same 32 when it inverts the value count.
const UNPACKED_BITS: u8 = 32;

/// The decoded spherical-harmonic coefficients of one message.
///
/// `coefficients` is the flat `(real, imaginary)` interleaving eccodes reports,
/// traversed by zonal wavenumber `m` (outer) and total wavenumber `n` (inner):
///
/// ```text
/// for m in 0..=T:
///     for n in m..=T:
///         push Re(X[m][n]); push Im(X[m][n])
/// ```
///
/// so the length is `(T + 1)·(T + 2)` for a triangular truncation `T` — 4160 at
/// T63, which is what eccodes reports as `numberOfValues`.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq)]
pub struct SpectralCoefficients {
    /// Pentagonal resolution parameters from the GDS. Triangular truncation
    /// (the only form in the wild, and the only one eccodes decodes) has
    /// `j == k == m`.
    pub j: u16,
    /// Pentagonal resolution parameter `K`.
    pub k: u16,
    /// Pentagonal resolution parameter `M`.
    pub m: u16,
    /// `(real, imaginary)` pairs — see the type docs for the traversal.
    pub coefficients: Vec<f64>,
    /// Set when the data section holds more than the truncation reads, and
    /// the coefficients were read by the truncation anyway (#2062): what
    /// [`Grib1Reader::try_spectral_counts_disagree`](crate::Grib1Reader::try_spectral_counts_disagree)
    /// says for the message. `None` when they agree. The reader's prose, for
    /// showing; it may be reworded.
    pub counts_disagree: Option<String>,
}

impl SpectralCoefficients {
    /// Number of *complex* coefficients — half the stored value count.
    pub fn len(&self) -> usize {
        self.coefficients.len() / 2
    }

    /// Whether the message carries no coefficients at all.
    pub fn is_empty(&self) -> bool {
        self.coefficients.is_empty()
    }
}

/// Stored value count (real *and* imaginary parts) of a triangular truncation
/// `t`: `(t + 1)·(t + 2)`, capped by the ceiling every spectral path in the
/// stack shares ([`fieldglass_core::sht::coefficient_count`]).
///
/// This used to be an unchecked multiply, which made `check_declared_size` the
/// only bound on the allocation — and that check is vacuous on the
/// zero-bit-width (constant-field) path, where the declared layout needs no §7
/// bits at all. A 112-byte message declaring `J = K = M = 10000` therefore
/// sized a `Vec` at 763 MB, and `J = 65535` at 34 GB (#631). Past the cap is
/// a limit of this reader, [`FieldglassError::UnsupportedSection`] (#2607).
fn triangular_value_count(t: u16) -> Result<usize, FieldglassError> {
    fieldglass_core::sht::coefficient_count(u32::from(t))
}

/// The values a triangular truncation `t` states, `(t + 1)·(t + 2)`, with no
/// cap, so [`check_declared_size`] runs before [`triangular_value_count`]'s:
/// a section too short for them is damage at any truncation (#2607). A
/// `u16`'s count, and the bits it takes at any width, fit `u64`.
fn stated_value_count(t: u16) -> u64 {
    let t = u64::from(t);
    (t + 1) * (t + 2)
}

/// Reject a truncation the section cannot possibly hold, before anything is
/// allocated from it.
///
/// `J` is a bare `u16` from the GDS, so a corrupt or hostile message can declare
/// `J = 65535` — 4.3 billion values, which sizes a `Vec` at tens of gigabytes and
/// aborts the process long before the short data section is found to be short.
/// Counting the bits the declared layout would need and comparing them against
/// the bits actually present bounds every later allocation by the file itself —
/// but only where the declared layout needs bits. A zero bit-width needs none,
/// so [`triangular_value_count`]'s ceiling is what bounds that path. Checked
/// before that ceiling, so a short section is damage at any truncation.
fn check_declared_size(
    available_bits: u64,
    required_bits: u64,
    t: u16,
) -> Result<(), FieldglassError> {
    if required_bits > available_bits {
        return Err(FieldglassError::Parse(format!(
            "spectral truncation T={t} needs {} but the data section holds only \
             {available_bits}",
            counted(required_bits, "bit")
        )));
    }
    Ok(())
}

/// The scalar-grid decoder. A spectral message has no grid, so this always
/// refuses — and names the call that *does* decode it, rather than leaving the
/// caller to guess.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SphericalPacking;

impl Grib1Packing for SphericalPacking {
    fn decode(
        &self,
        _bds: &[u8],
        _header: &BdsHeader,
        _decimal_scale: i16,
        _bitmap: Option<&[bool]>,
        _expected_count: usize,
        _runs: StoredRuns<'_>,
    ) -> Result<Vec<Option<f64>>, FieldglassError> {
        Err(FieldglassError::UnsupportedSection(
            "BDS holds spherical-harmonic coefficients, which are not values on \
             a grid — decode them with `Grib1Reader::decode_spectral_message`, \
             or `Grib1Reader::synthesize_spectral_global` to run the inverse \
             transform and get a lat/lon field."
                .into(),
        ))
    }
}

/// Decode the coefficients of a spherical-harmonic BDS. `j`/`k`/`m` come from
/// the GDS; `decimal_scale` is the PDS's `D`.
pub(crate) fn decode_spectral(
    bds: &[u8],
    header: &BdsHeader,
    decimal_scale: i16,
    j: u16,
    k: u16,
    m: u16,
) -> Result<SpectralCoefficients, FieldglassError> {
    // ON388 defines pentagonal truncations other than the triangular one, so
    // such a message is valid; eccodes rejects it, and no encoder emits one. It
    // would change both the coefficient count and the traversal, so refuse it
    // as not read here rather than decode it wrong.
    if j != k || j != m {
        return Err(FieldglassError::UnsupportedSection(format!(
            "spectral truncation J={j} K={k} M={m} is not triangular, and only a \
             triangular truncation (J = K = M) is decoded"
        )));
    }
    let spherical = header.spherical_extended.ok_or_else(|| {
        FieldglassError::Parse("spectral BDS is missing its follow-on header".to_string())
    })?;
    // Before the sizes, which a wide field would fail first (#2155), and only
    // when a value is packed: a complex message whose sub-truncation is the
    // whole truncation (KS = J) stores every coefficient unpacked and never
    // reads bits per value, as eccodes does not.
    let packs_values = match spherical {
        SphericalExtendedHeader::Simple { .. } => true,
        SphericalExtendedHeader::Complex { ks, .. } => u16::from(ks) < j,
    };
    if packs_values && header.bits_per_value > 32 {
        return Err(FieldglassError::packed_width(
            "spectral BDS bits_per_value",
            header.bits_per_value.into(),
        ));
    }

    let coefficients = match spherical {
        SphericalExtendedHeader::Simple { real_part } => {
            decode_simple(bds, header, decimal_scale, j, real_part)?
        }
        SphericalExtendedHeader::Complex { p, js, ks, ms } => {
            decode_complex(bds, header, decimal_scale, j, p, js, ks, ms)?
        }
    };
    Ok(SpectralCoefficients {
        j,
        k,
        m,
        coefficients,
        counts_disagree: spectral_counts_disagree(header, j, k, m),
    })
}

/// What a spherical-harmonic BDS holds that its truncation does not read,
/// worded for showing, or `None` when the two agree (#2062).
///
/// A GRIB1 message states no value count: the data section's length is the
/// only one, and eccodes derives `numberOfCodedValues` from it. A section
/// shorter than the truncation needs is refused by the decode. One longer by
/// more than the octet GRIB1 encoders pad a section to an even length with
/// (`spectral_simple_t63.grib1`, written by eccodes, carries one) holds
/// values the truncation does not lay out, and is named here: the truncation
/// is what lays the coefficients out, so the decode reads by it.
///
/// `None` as well for a truncation or packing the decode refuses, whose
/// counts are not defined.
pub(crate) fn spectral_counts_disagree(
    header: &BdsHeader,
    j: u16,
    k: u16,
    m: u16,
) -> Option<String> {
    if j != k || j != m {
        return None;
    }
    let n = triangular_value_count(j).ok()?;
    let bits = usize::from(header.bits_per_value);
    let wide = header.bits_per_value > 32;
    let (offset, read) = match header.spherical_extended? {
        SphericalExtendedHeader::Simple { .. } if !wide => (
            SPECTRAL_SIMPLE_DATA_OFFSET,
            (n - 1).checked_mul(bits)?.div_ceil(8),
        ),
        SphericalExtendedHeader::Simple { .. } => return None,
        SphericalExtendedHeader::Complex { js, ks, ms, .. } => {
            // A wide width is refused only where a value is packed (KS < J).
            if js != ks || js != ms || u16::from(ks) > j || (wide && u16::from(ks) < j) {
                return None;
            }
            let unpacked = triangular_value_count(u16::from(ks)).ok()?;
            let packed = (n - unpacked).checked_mul(bits)?.div_ceil(8);
            (
                SPECTRAL_COMPLEX_DATA_OFFSET,
                unpacked
                    .checked_mul(usize::from(UNPACKED_BITS / 8))?
                    .checked_add(packed)?,
            )
        }
    };
    let end = offset.checked_add(read)?;
    let pad = end % 2;
    let extra = (header.section_len as usize).checked_sub(end.checked_add(pad)?)?;
    (extra > 0).then(|| {
        format!(
            "the data section holds {counted_a} past the last value of truncation \
             T{j} ({values}), which {verb_a}. The coefficients were read by the \
             truncation.",
            counted_a = counted(extra, "octet"),
            values = counted(n, "value"),
            verb_a = if extra == 1 {
                "was not read"
            } else {
                "were not read"
            }
        )
    })
}

/// `spectral_simple`: `values[0]` is the header's IBM-float real part, copied
/// through unscaled. Everything after it comes from the simple-packed stream —
/// *including* the imaginary part of `(0, 0)`, which is mathematically zero but
/// is really stored, and which eccodes does not force back to zero here (unlike
/// complex packing). Reproduce that, or the two decoders disagree.
fn decode_simple(
    bds: &[u8],
    header: &BdsHeader,
    decimal_scale: i16,
    t: u16,
    real_part: f64,
) -> Result<Vec<f64>, FieldglassError> {
    let data = bds
        .get(SPECTRAL_SIMPLE_DATA_OFFSET..)
        .ok_or_else(|| FieldglassError::Parse("spectral_simple BDS is truncated".to_string()))?;
    // values[0] comes from the header; the other (n_values - 1) are packed.
    check_declared_size(
        data.len() as u64 * 8,
        (stated_value_count(t) - 1) * u64::from(header.bits_per_value),
        t,
    )?;
    let n_values = triangular_value_count(t)?;
    let scaling = message_scaling(header, decimal_scale);

    let mut out = Vec::with_capacity(n_values);
    out.push(real_part);
    if header.bits_per_value == 0 {
        // A zero width means every coded value is the reference value.
        out.resize(n_values, scaling.constant());
        return Ok(out);
    }
    unpack_simple_into(
        data,
        header.bits_per_value,
        &scaling,
        n_values - 1,
        &mut out,
    )?;
    Ok(out)
}

/// `spectral_complex`: the sub-truncation triangle `{(m, n) : n ≤ KS}` is stored
/// as raw 32-bit IBM floats and the rest is simple-packed and Laplacian-scaled.
/// The two streams are read independently, front to back, woven together by one
/// triangular traversal.
#[allow(clippy::too_many_arguments)]
fn decode_complex(
    bds: &[u8],
    header: &BdsHeader,
    decimal_scale: i16,
    t: u16,
    p: i16,
    js: u8,
    ks: u8,
    ms: u8,
) -> Result<Vec<f64>, FieldglassError> {
    if js != ks || js != ms {
        return Err(FieldglassError::UnsupportedSection(format!(
            "spectral_complex sub-truncation JS={js} KS={ks} MS={ms} is not triangular, \
             and only a triangular sub-truncation is decoded"
        )));
    }
    let ks = u16::from(ks);
    if ks > t {
        return Err(FieldglassError::Parse(format!(
            "spectral_complex sub-truncation KS={ks} exceeds the truncation T={t}"
        )));
    }
    let data = bds
        .get(SPECTRAL_COMPLEX_DATA_OFFSET..)
        .ok_or_else(|| FieldglassError::Parse("spectral_complex BDS is truncated".to_string()))?;

    // The unpacked block is `(KS+1)·(KS+2)` values of four bytes each, at the
    // front of the data; the packed block follows immediately, with no
    // re-alignment. eccodes derives this offset the same way rather than read the
    // section's own `N` pointer, which it writes relative to the *message* — its
    // own source calls that out as wrong. Don't trust `N`.
    // The declared truncation must fit the bytes actually present, or a hostile
    // J would size the output before the short section is ever noticed; and
    // before the cap, so a short section is damage at any truncation.
    let stated_unpacked = stated_value_count(ks);
    check_declared_size(
        data.len() as u64 * 8,
        stated_unpacked * u64::from(UNPACKED_BITS)
            + (stated_value_count(t) - stated_unpacked) * u64::from(header.bits_per_value),
        t,
    )?;
    let n_values = triangular_value_count(t)?;
    let unpacked_values = triangular_value_count(ks)?;
    let unpacked_bytes = unpacked_values * (UNPACKED_BITS as usize / 8);
    let packed_bytes = data.get(unpacked_bytes..).ok_or_else(|| {
        FieldglassError::Parse(format!(
            "spectral_complex BDS is too short for a {unpacked_bytes}-byte sub-truncation block"
        ))
    })?;

    // Laplacian de-scaling. The encoder divided coefficient (m, n) by
    // (n·(n+1))^P, so multiply it back. Degree 0 has no Laplacian, and eccodes
    // defines its factor as 0 rather than 1 — which matters only through the
    // GRIBEX quirk below, since the packed branch never reaches degree 0.
    let p_operator = f64::from(p) / 1000.0;
    let scals: Vec<f64> = (0..=t)
        .map(|n| {
            if n == 0 {
                0.0
            } else {
                let operator = (f64::from(n) * f64::from(n + 1)).powf(p_operator);
                if operator == 0.0 { 0.0 } else { 1.0 / operator }
            }
        })
        .collect();

    let scaling = message_scaling(header, decimal_scale);
    let bits = header.bits_per_value;

    let mut unpacked = BitReader::new(data);
    let mut packed = BitReader::new(packed_bytes);
    let mut out = Vec::with_capacity(n_values);

    for zonal in 0..=t {
        // One row of coefficients at a time (#1527).
        fieldglass_core::cancel::check()?;
        let mut degree = zonal;
        // Coefficients of this row inside the sub-truncation: degree m..=KS.
        // None once the row itself starts above KS.
        if let Some(last) = ks.checked_sub(zonal) {
            for row in 0..=last {
                let mut re = ibm_float_to_f64(unpacked.read_bits(UNPACKED_BITS)?);
                let mut im = ibm_float_to_f64(unpacked.read_bits(UNPACKED_BITS)?);
                // The GRIBEX quirk, faithfully reproduced. The encoder scaled the
                // last coefficient of each sub-truncation row — the one at degree
                // KS — when it should not have, so the decoder scales it back.
                // eccodes carries the same branch, comment and all ("bug in ecmwf
                // data, last row is scaled but should not").
                if row == last {
                    let scale = scals[usize::from(degree)];
                    re *= scale;
                    im *= scale;
                }
                out.push(re);
                out.push(im);
                degree += 1;
            }
        }
        // The rest of the row is simple-packed and Laplacian-scaled.
        while degree <= t {
            let (raw_re, raw_im) = if bits == 0 {
                (0.0, 0.0)
            } else {
                (
                    f64::from(packed.read_bits(bits)?),
                    f64::from(packed.read_bits(bits)?),
                )
            };
            let scale = scals[usize::from(degree)];
            out.push(scaling.apply(raw_re) * scale);
            // Zonal wavenumber 0 has no imaginary part. It is stored anyway, so
            // it decodes to quantization noise; eccodes forces it to zero, and so
            // must we, or a real field comes back faintly complex.
            let im = scaling.apply(raw_im) * scale;
            out.push(if zonal == 0 { 0.0 } else { im });
            degree += 1;
        }
    }
    Ok(out)
}

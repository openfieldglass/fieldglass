//! GRIB2 spherical-harmonic (spectral) coefficient decode.
//!
//! A spectral message (§3 template 3.50 + §5 template 5.50) carries the
//! spherical-harmonic coefficients of a field, not values on a grid, so it
//! decodes to coefficients rather than through the scalar
//! [`decode_values`](crate::ds::decode_values) path — mirroring the GRIB1
//! reader. Recovering a lat/lon field needs an inverse spherical-harmonic
//! transform, which lives one level up, in
//! [`Grib2Reader::synthesize_spectral_global`](crate::Grib2Reader::synthesize_spectral_global).
//!
//! Template 5.50 (`spectral_simple`): the real part of the `(0, 0)` coefficient
//! is stored out of band in §5 ([`SpectralSimplePackingTemplate::real_part_of_00`])
//! and copied through unscaled; every other coefficient part is simple-packed
//! in §7 with the usual `value = (R + X · 2^E) · 10^-D` transform. This matches
//! eccodes' `data_g2shsimple_packing` over `data_g2simple_packing`.
//!
//! Template 5.51 (`spectral_complex`): coefficients up to a sub-truncation
//! `(JS, KS, MS)` are stored as raw IEEE floats, and the rest are simple-packed
//! after division by a Laplacian operator `(n·(n+1))^P` — a faithful port of
//! eccodes' `DataComplexPacking::unpack_real` (see [`decode_spectral_complex`]).

use crate::code_table::{
    BIFOURIER_SUB_TRUNCATION, BIFOURIER_TRUNCATION, CodeTable, PRECISION, Tables,
};
use crate::drs::DataRepresentationSection;
use crate::drs::{
    BiFourierPackingTemplate, SpectralComplexPackingTemplate, SpectralSimplePackingTemplate,
    packing_scaling,
};
use crate::gds::{BiFourierTemplate, SphericalHarmonicTemplate};
use fieldglass_core::error::counted;
use fieldglass_core::unpacking::{decimal_factor, unpack_simple_into};
use fieldglass_core::{FieldglassError, bits::BitReader};

/// The decoded spherical-harmonic coefficients of one message.
///
/// `coefficients` is the flat `(real, imaginary)` interleaving eccodes reports,
/// traversed by zonal wavenumber `m` (outer) and total wavenumber `n` (inner),
/// so its length is `(T + 1)·(T + 2)` for a triangular truncation `T` — 4160 at
/// T63, which is what eccodes reports as `numberOfValues`.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq)]
pub struct SpectralCoefficients {
    /// Pentagonal resolution parameters from §3.50. Triangular truncation (the
    /// only form eccodes decodes) has `j == k == m`.
    pub j: u32,
    /// Pentagonal resolution parameter `K`.
    pub k: u32,
    /// Pentagonal resolution parameter `M`.
    pub m: u32,
    /// `(real, imaginary)` pairs — see the type docs for the traversal.
    pub coefficients: Vec<f64>,
    /// Set when the message's own counts disagree with its truncation, and
    /// the coefficients were read by the truncation anyway (#2062): what
    /// [`Grib2Reader::spectral_counts_disagree`](crate::Grib2Reader::spectral_counts_disagree)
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
/// `t`: `(t + 1)·(t + 2)`, bounded by the ceiling every spectral path in the
/// stack shares ([`fieldglass_core::sht::coefficient_count`]).
///
/// `J` is a bare `u32` from §3.50, so a hostile message can declare an enormous
/// truncation. This crate had its own 200 M-value (~1.6 GB) envelope for that;
/// it now takes core's, which is `(T+1)(T+2)` at `MAX_TRUNCATION` — 67,133,442
/// values, 537 MB — so both GRIB editions and the transform itself refuse the
/// same truncations (#631). Past it is a limit of this reader, citing
/// `fieldglass.grib2.truncation-limit` (#2607).
fn triangular_value_count(t: u32) -> Result<usize, FieldglassError> {
    fieldglass_core::sht::coefficient_count(t)
        .map_err(|e| e.citing(&crate::rules::TRUNCATION_LIMIT))
}

/// The values a triangular truncation `t` states, `(t + 1)·(t + 2)`, with no
/// cap, so §7 is checked against them before [`triangular_value_count`]'s:
/// a §7 too short for them is damage at any truncation (#2607). In `u128`,
/// which holds it for every `u32`, as it holds the bits it takes at any
/// width.
fn stated_value_count(t: u32) -> u128 {
    let t = u128::from(t);
    (t + 1) * (t + 2)
}

/// How many octets of §7 a `spectral_simple` decode of truncation `j` reads,
/// or `None` where [`decode_spectral_simple`] refuses the template outright.
fn simple_octets_read(t: &SpectralSimplePackingTemplate, j: u32) -> Option<usize> {
    if t.bits_per_value > 32 {
        return None;
    }
    let packed = triangular_value_count(j).ok()? - 1;
    Some(
        packed
            .checked_mul(usize::from(t.bits_per_value))?
            .div_ceil(8),
    )
}

/// How many octets of §7 a `spectral_complex` decode of truncation `j` reads,
/// or `None` where [`decode_spectral_complex`] refuses the template outright.
fn complex_octets_read(t: &SpectralComplexPackingTemplate, j: u32) -> Option<usize> {
    let ks = u32::from(t.ks);
    // A wide width is refused only where a value is packed (KS < J).
    if t.js != t.ks
        || t.js != t.ms
        || (t.bits_per_value > 32 && ks < j)
        || t.unpacked_subset_precision != 1
        || ks > j
    {
        return None;
    }
    let n = triangular_value_count(j).ok()?;
    let unpacked = triangular_value_count(ks).ok()?;
    let unpacked_octets = unpacked.checked_mul(4)?;
    if ks == j {
        return Some(unpacked_octets);
    }
    let packed_bits = (n - unpacked).checked_mul(usize::from(t.bits_per_value))?;
    unpacked_octets.checked_add(packed_bits.div_ceil(8))
}

/// What a spherical-harmonic message's own counts say that its truncation
/// does not (#2062), worded for showing, or `None` when they agree.
///
/// A triangular truncation `J` holds `(J+1)(J+2)` coefficient parts, and the
/// message states that count twice more: §3's number of data points (octets
/// 7-10) and §5's number of values (octets 6-9). Template 5.51 also states its
/// unpacked subset's count, `TS` (octets 31-34), which sub-truncation `KS`
/// fixes at `(KS+1)(KS+2)`. eccodes calls a message whose three counts differ
/// invalid (ECC-2126) and errors or crashes on one whose §5 count differs. The
/// truncation is what lays the coefficients out, and §7 is checked against
/// it, so the decode reads by the truncation and this says what disagreed.
/// §7 octets past the last value the truncation reads are named too.
///
/// `None` as well wherever the decode refuses the message, since its text
/// says the coefficients were read: a §7 too short for the truncation, and a
/// truncation or packing whose counts are not defined.
pub(crate) fn spectral_counts_disagree(
    sh: &SphericalHarmonicTemplate,
    section3_points: u32,
    drs: &DataRepresentationSection,
    payload_octets: usize,
) -> Option<String> {
    let j = sh.j;
    if j != sh.k || j != sh.m {
        return None;
    }
    let n = triangular_value_count(j).ok()?;
    let (read, subset) = if let Some(t) = drs.spectral_simple() {
        (simple_octets_read(t, j)?, None)
    } else {
        let t = drs.spectral_complex()?;
        let read = complex_octets_read(t, j)?;
        let held = triangular_value_count(u32::from(t.ks)).ok()?;
        (read, (t.ts as usize != held).then_some((t.ts, t.ks, held)))
    };
    // Short of the truncation: the decode refuses it, and says why.
    let extra = payload_octets.checked_sub(read)?;

    let mut clauses = Vec::new();
    if section3_points as usize != n {
        clauses.push(format!(
            "§3 declares {} where truncation T{j} holds {n}",
            counted(section3_points, "data point")
        ));
    }
    if drs.num_data_points as usize != n {
        clauses.push(format!(
            "§5 declares {} where truncation T{j} holds {n}",
            counted(drs.num_data_points, "value")
        ));
    }
    if let Some((ts, ks, held)) = subset {
        clauses.push(format!(
            "§5 declares {} (TS) where sub-truncation KS={ks} holds {held}",
            counted(ts, "unpacked value")
        ));
    }
    if extra > 0 {
        clauses.push(format!(
            "§7 holds {counted_a} past the last value of truncation T{j}, which {verb_a}",
            counted_a = counted(extra, "octet"),
            verb_a = if extra == 1 {
                "was not read"
            } else {
                "were not read"
            }
        ));
    }
    (!clauses.is_empty()).then(|| {
        format!(
            "{}. The coefficients were read by the truncation.",
            clauses.join("; ")
        )
    })
}

/// Decode a `spectral_simple` (template 5.50) data section into coefficients.
///
/// `ds_payload` is §7 with its section header already stripped. `j`/`k`/`m`
/// come from §3.50. WMO also defines rhomboidal and trapezoidal truncations,
/// but only a triangular one (`j == k == m`) is decoded here: another changes
/// the coefficient count and traversal, so it is refused as
/// [`FieldglassError::UnsupportedSection`] rather than decoded wrong.
pub(crate) fn decode_spectral_simple(
    ds_payload: &[u8],
    t: &SpectralSimplePackingTemplate,
    j: u32,
    k: u32,
    m: u32,
) -> Result<SpectralCoefficients, FieldglassError> {
    if j != k || j != m {
        return Err(FieldglassError::UnsupportedSection(format!(
            "spectral truncation J={j} K={k} M={m} is not triangular, and only a \
             triangular truncation (J = K = M) is decoded"
        )));
    }
    if t.bits_per_value > 32 {
        return Err(FieldglassError::packed_width(
            "spectral_simple: bits_per_value",
            t.bits_per_value.into(),
        ));
    }

    // For a non-constant field, check the bits §7 holds against the values
    // the truncation states first: a §7 too short for them is damage at any
    // truncation, so it is named before the cap (#2607). Then the coefficient
    // count (capped) BEFORE any allocation: `J` is attacker-controlled, so a
    // huge `Vec` must not OOM. values[0] is the out-of-band real part of
    // (0, 0); the other (n_values - 1) are packed in §7. The GRIB1 reader
    // guards in this same order.
    if t.bits_per_value != 0 {
        let available_bits = ds_payload.len() as u128 * 8;
        let required_bits = (stated_value_count(j) - 1) * u128::from(t.bits_per_value);
        if required_bits > available_bits {
            return Err(FieldglassError::Parse(format!(
                "spectral_simple truncation T={j} needs {} but §7 holds only {available_bits}",
                counted(required_bits, "bit")
            ))
            .citing(&crate::rules::DATA_VALUES));
        }
    }
    let n_values = triangular_value_count(j)?;
    let n_packed = n_values - 1;

    let scaling = packing_scaling(
        t.reference_value,
        t.binary_scale_factor,
        t.decimal_scale_factor,
    );

    let mut out = Vec::with_capacity(n_values);
    out.push(t.real_part_of_00 as f64);

    // A zero bit-width means every packed coefficient equals the reference
    // value R · 10^-D (the simple-packing constant-field case). The cap in
    // `triangular_value_count` bounds this allocation, since an empty §7 gives
    // no bit budget to check against.
    if t.bits_per_value == 0 {
        out.resize(n_values, scaling.constant());
        return Ok(SpectralCoefficients {
            j,
            k,
            m,
            coefficients: out,
            counts_disagree: None,
        });
    }

    unpack_simple_into(ds_payload, t.bits_per_value, &scaling, n_packed, &mut out)?;

    Ok(SpectralCoefficients {
        j,
        k,
        m,
        coefficients: out,
        counts_disagree: None,
    })
}

/// Read a big-endian IEEE 32-bit float from `payload` at `*offset`, advancing
/// `*offset` by four bytes. Errors rather than panics if the block is short.
fn read_f32_be(payload: &[u8], offset: &mut usize) -> Result<f64, FieldglassError> {
    let end = offset.checked_add(4).ok_or_else(|| {
        FieldglassError::Parse("spectral_complex: unpacked-block offset overflow".to_string())
    })?;
    let bytes = payload.get(*offset..end).ok_or_else(|| {
        FieldglassError::Parse(
            "spectral_complex: unpacked sub-truncation block is truncated".to_string(),
        )
        .citing(&crate::rules::DATA_VALUES)
    })?;
    let v = f32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as f64;
    *offset = end;
    Ok(v)
}

/// Read a big-endian IEEE 64-bit float from `payload` at `*offset`, advancing
/// `*offset` by eight bytes. Errors rather than panics if the block is short.
fn read_f64_be(payload: &[u8], offset: &mut usize) -> Result<f64, FieldglassError> {
    let end = offset.checked_add(8).ok_or_else(|| {
        FieldglassError::Parse("bifourier_complex: unpacked-block offset overflow".to_string())
    })?;
    let b = payload.get(*offset..end).ok_or_else(|| {
        FieldglassError::Parse(
            "bifourier_complex: unpacked sub-truncation block is truncated".to_string(),
        )
        .citing(&crate::rules::DATA_VALUES)
    })?;
    let v = f64::from_be_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]);
    *offset = end;
    Ok(v)
}

/// Decode a `spectral_complex` (template 5.51) data section into coefficients.
///
/// §7 has two parts: coefficients up to the triangular sub-truncation `KS` are
/// stored as raw IEEE 32-bit floats (copied through unscaled), and the rest are
/// simple-packed after division by the Laplacian operator `(n·(n+1))^P` — the
/// packed value at degree `n` is `(R + X · 2^E) · 10^-D / (n·(n+1))^P`. This is
/// a faithful port of eccodes' `DataComplexPacking::unpack_real` for GRIB2,
/// where `GRIBEXShBugPresent` is a constant `0` (so the GRIB1 last-row scaling
/// quirk is deliberately absent) and the packed imaginary part of zonal
/// wavenumber 0 is forced back to zero.
pub(crate) fn decode_spectral_complex(
    ds_payload: &[u8],
    t: &SpectralComplexPackingTemplate,
    j: u32,
    k: u32,
    m: u32,
    tables: Tables,
) -> Result<SpectralCoefficients, FieldglassError> {
    if j != k || j != m {
        return Err(FieldglassError::UnsupportedSection(format!(
            "spectral truncation J={j} K={k} M={m} is not triangular, and only a \
             triangular truncation (J = K = M) is decoded"
        )));
    }
    if t.js != t.ks || t.js != t.ms {
        return Err(FieldglassError::UnsupportedSection(format!(
            "spectral_complex sub-truncation JS={} KS={} MS={} is not triangular, and \
             only a triangular sub-truncation is decoded",
            t.js, t.ks, t.ms
        )));
    }
    // Only when a value is packed: a sub-truncation that is the whole
    // truncation (KS = J) stores every coefficient unpacked and never reads
    // bits per value, as eccodes does not. KS > J is damage, refused below.
    if t.bits_per_value > 32 && u32::from(t.ks) < j {
        return Err(FieldglassError::packed_width(
            "spectral_complex: bits_per_value",
            t.bits_per_value.into(),
        ));
    }
    // The unpacked sub-truncation block is read as 4-byte IEEE floats
    // (`unpackedSubsetPrecision == 1`), the only width eccodes reads. Code
    // Table 5.7 also defines 64- and 128-bit, valid and not read here; any
    // other value is reserved or missing, which is damage (#1061). Either way
    // it is refused rather than misread at the wrong width.
    match t.unpacked_subset_precision {
        1 => {}
        p @ (2 | 3) => {
            return Err(FieldglassError::UnsupportedSection(format!(
                "spectral_complex: unpackedSubsetPrecision {p}, IEEE {}-bit (Code Table \
                 5.7), is not read; only 1, IEEE 32-bit, is",
                32 << (p - 1)
            )));
        }
        other => {
            return Err(PRECISION.refuse(
                "spectral_complex",
                Some("unpackedSubsetPrecision"),
                other,
                tables,
            ));
        }
    }
    let ks = t.ks as u32;
    if ks > j {
        return Err(FieldglassError::Parse(format!(
            "spectral_complex sub-truncation KS={ks} exceeds the truncation T={j}"
        )));
    }

    // §7 against what the truncation states first, in `u128` so no J or KS
    // can overflow it: a §7 too short for the coefficients is damage at any
    // truncation, so it is named before the cap (#2607). The unpacked block
    // is (KS+1)(KS+2) IEEE 32-bit values; the packed real and imaginary parts
    // follow it.
    let stated_unpacked_bytes = stated_value_count(ks) * 4;
    let available_bits = ds_payload.len() as u128 * 8;
    if j == ks && (ds_payload.len() as u128) < stated_unpacked_bytes {
        return Err(FieldglassError::Parse(format!(
            "spectral_complex: §7 holds {counted_a} but the unpacked block needs \
             {stated_unpacked_bytes}",
            counted_a = counted(ds_payload.len(), "byte")
        ))
        .citing(&crate::rules::DATA_VALUES));
    }
    let required_bits = stated_unpacked_bytes * 8
        + (stated_value_count(j) - stated_value_count(ks)) * u128::from(t.bits_per_value);
    if j != ks && required_bits > available_bits {
        return Err(FieldglassError::Parse(format!(
            "spectral_complex truncation T={j}/KS={ks} needs {} but §7 holds only \
             {available_bits}",
            counted(required_bits, "bit")
        ))
        .citing(&crate::rules::DATA_VALUES));
    }

    // Coefficient counts, capped BEFORE any allocation or read so a hostile
    // J cannot size a huge `Vec`. KS ≤ J, so its count is under the cap too.
    let n_values = triangular_value_count(j)?;
    let unpacked_values = triangular_value_count(ks)?; // (KS+1)(KS+2)
    let unpacked_bytes = unpacked_values * 4; // IEEE 32-bit, §7 holds them
    let d_inv = decimal_factor(t.decimal_scale_factor);

    // Edge case: the sub-truncation is the whole field — everything is unpacked
    // and multiplied by the decimal scale (eccodes' `pen_j == sub_j` branch).
    if j == ks {
        let block = &ds_payload[..unpacked_bytes];
        let coefficients = block
            .as_chunks::<4>()
            .0
            .iter()
            .map(|c| f32::from_be_bytes(*c) as f64 * d_inv)
            .collect();
        return Ok(SpectralCoefficients {
            j,
            k,
            m,
            coefficients,
            counts_disagree: None,
        });
    }

    // §7 holds the unpacked block and the packed parts, checked above.
    let packed_bytes = &ds_payload[unpacked_bytes..];

    let scaling = packing_scaling(
        t.reference_value,
        t.binary_scale_factor,
        t.decimal_scale_factor,
    );
    let p = t.laplacian_scaling_factor as f64 / 1e6;

    // Laplacian de-scaling factors `1/(n·(n+1))^P`; degree 0 has none. Sized by
    // the *initial* `maxv = J+1`, since the traversal below mutates `maxv`.
    let maxv0 = j as usize + 1;
    let mut scals = Vec::with_capacity(maxv0);
    scals.push(0.0f64);
    for n in 1..maxv0 {
        // `n <= J <= MAX_TRUNCATION` (8,192, checked by `triangular_value_count`
        // above), so `n·(n+1)` fits even a 32-bit `usize`.
        let operator = ((n * (n + 1)) as f64).powf(p);
        scals.push(if operator != 0.0 { 1.0 / operator } else { 0.0 });
    }

    // Direct port of eccodes' triangular traversal: `sub_k` shrinks the unpacked
    // run each outer step, `maxv` shrinks and `mmax` grows so `lup` (the degree
    // index into `scals`) stays in `0..=J`.
    let mut out = Vec::with_capacity(n_values);
    let mut hpos = 0usize; // byte cursor into the unpacked block at the payload start
    let mut packed = BitReader::new(packed_bytes);
    let mut sub_k: i64 = ks as i64;
    let mut maxv: i64 = j as i64 + 1;
    let mut mmax: i64 = 0;

    while maxv > 0 {
        let mut lup = mmax;
        let unpacked_count = if sub_k >= 0 { sub_k + 1 } else { 0 };
        for _ in 0..unpacked_count {
            let re = read_f32_be(ds_payload, &mut hpos)?;
            let im = read_f32_be(ds_payload, &mut hpos)?;
            out.push(re);
            out.push(im);
            lup += 1;
        }
        if sub_k >= 0 {
            sub_k -= 1;
        }
        for _ in unpacked_count..maxv {
            // `lup` stays in `0..=J` per the traversal note above, and `scals`
            // was sized `J + 1`, so this index fits `usize` on any target.
            let scale = scals[lup as usize];
            let re = scaling.apply(packed.read_bits(t.bits_per_value)? as f64) * scale;
            let mut im = scaling.apply(packed.read_bits(t.bits_per_value)? as f64) * scale;
            // Zonal wavenumber 0 has no imaginary part; it is packed anyway, so
            // force it back to zero, matching eccodes.
            if mmax == 0 {
                im = 0.0;
            }
            out.push(re);
            out.push(im);
            lup += 1;
        }
        maxv -= 1;
        mmax += 1;
    }

    Ok(SpectralCoefficients {
        j,
        k,
        m,
        coefficients: out,
        counts_disagree: None,
    })
}

// ---------------------------------------------------------------------------
// Bi-Fourier spectral packing (§3.61/62/63 + §5.53)
// ---------------------------------------------------------------------------

/// Sentinel `laplacianScalingFactor` (§5.53) meaning "unset".
const LAPLACIAN_UNSET: i32 = -2_147_483_647;

// Bi-Fourier truncation shapes — WMO Code Table 3.25 / 5.25.
const TRUNC_RECTANGLE: u8 = 77;
const TRUNC_ELLIPSE: u8 = 88;
const TRUNC_DIAMOND: u8 = 99;

/// The decoded bi-Fourier spectral coefficients of one message.
///
/// `coefficients` is the flat sequence eccodes reports — four values per
/// bi-Fourier `(i, j)` wavenumber pair, traversed by `j` (outer, `0..=bif_j`)
/// then `i` (inner, `0..=itruncation_bif[j]`). Its length is the `size_bif` of
/// eccodes' `DataG2BifourierPacking`, which equals §5 `numberOfValues`.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq)]
pub struct BiFourierCoefficients {
    /// Bi-Fourier resolution parameters `(N, M)` from §3 (`bif_i`, `bif_j`).
    pub bif_i: u32,
    /// Bi-Fourier resolution parameter `M` (`bif_j`).
    pub bif_j: u32,
    /// Truncation shape (Code Table 3.25): 77 rectangle, 88 ellipse, 99 diamond.
    pub truncation_type: u8,
    /// The flat coefficient sequence — see the type docs for the traversal.
    pub coefficients: Vec<f64>,
}

impl BiFourierCoefficients {
    /// Total number of coefficients decoded.
    pub fn len(&self) -> usize {
        self.coefficients.len()
    }

    /// Whether the message carries no coefficients at all.
    pub fn is_empty(&self) -> bool {
        self.coefficients.is_empty()
    }
}

/// Upper bound on `size_bif` — the rectangle case `4·(bif_i+1)·(bif_j+1)`, which
/// dominates the ellipse and diamond shapes. `bif_i`/`bif_j` are bare `u32` from
/// §3, so a hostile message can declare an enormous truncation; this caps the
/// coefficient count (and therefore each factor, so the geometry arrays too)
/// with the same [`fieldglass_core::sht::MAX_COEFFICIENTS`] envelope the
/// spherical-harmonic path uses, BEFORE any allocation.
///
/// GRIB2 states `N` and `M` in four octets each, so a field past the envelope
/// may be valid, and it is [`FieldglassError::UnsupportedSection`] citing
/// `fieldglass.grib2.bifourier-limit`: a limit of this reader, whose text
/// says the file may be fine or may be damaged (#2607). The decode refuses
/// as damage, before it, a field whose sections can't hold what they state.
fn bifourier_max_count(bif_i: u32, bif_j: u32) -> Result<usize, FieldglassError> {
    let rectangle = bifourier_rectangle(bif_i, bif_j);
    if rectangle > fieldglass_core::sht::MAX_COEFFICIENTS as u128 {
        return Err(FieldglassError::UnsupportedSection(format!(
            "bi-Fourier truncation N={bif_i} M={bif_j} spans {rectangle} coefficients, \
             4(N+1)(M+1), more than the {} this reader decodes in one field. The file may be \
             fine, or it may be damaged.",
            fieldglass_core::sht::MAX_COEFFICIENTS
        ))
        .citing(&crate::rules::BIFOURIER_LIMIT));
    }
    // The envelope fits `usize` on a 32-bit target, so the cast cannot
    // truncate. Same cap, same reasoning as `triangular_value_count`.
    Ok(rectangle as usize)
}

/// `4·(N+1)·(M+1)`, the coefficients of the rectangle truncation `N`, `M`,
/// with no cap. In `u128`, which holds it for every pair of `u32`s.
fn bifourier_rectangle(bif_i: u32, bif_j: u32) -> u128 {
    4 * (u128::from(bif_i) + 1) * (u128::from(bif_j) + 1)
}

/// Refuses as damage, for a truncation past [`bifourier_max_count`]'s
/// envelope, what its sections show without its layout, which is not built
/// for it: a `number_of_values` §5 states that the truncation can't hold
/// ([`bifourier_count_bounds`]), and a §7 of `payload_octets` that can't hold
/// that many at the narrower of the packed width and the unpacked one
/// (#2607). Under the envelope, the decode checks the count and §7 against
/// the layout itself.
fn bifourier_sections_hold(
    t: &BiFourierPackingTemplate,
    gds: &BiFourierTemplate,
    number_of_values: usize,
    unpacked_float_bytes: usize,
    payload_octets: usize,
) -> Result<(), FieldglassError> {
    let stated = number_of_values as u128;
    let (lower, upper) = bifourier_count_bounds(gds);
    if !(lower..=upper).contains(&stated) {
        let holds = if lower == upper {
            counted(lower, "coefficient")
        } else {
            format!("{lower} to {upper} coefficients")
        };
        return Err(FieldglassError::Parse(format!(
            "bifourier_complex: truncation reconstructs {holds} but §5 declares \
             {number_of_values}"
        )));
    }
    // Each coefficient is either unpacked, at `unpacked_float_bytes`, or
    // packed at the bits per value, so §7 holds at least this many bits.
    let narrowest = u128::from(t.bits_per_value).min(unpacked_float_bytes as u128 * 8);
    let required_bits = stated * narrowest;
    let available_bits = payload_octets as u128 * 8;
    if required_bits > available_bits {
        return Err(FieldglassError::Parse(format!(
            "bifourier_complex: §5 declares {} of at least {} each, but §7 holds only \
             {available_bits}",
            counted(number_of_values, "coefficient"),
            counted(narrowest, "bit")
        ))
        .citing(&crate::rules::DATA_VALUES));
    }
    Ok(())
}

/// The fewest and most coefficients a truncation of `gds`'s shape can hold,
/// in O(1), for one whose count is not affordable to walk. Every shape fits
/// in its rectangle, `4(N+1)(M+1)`, which a rectangle holds exactly. An
/// ellipse, or a diamond with `M > 0`, holds row 0's `N+1` pairs and at least
/// one pair in each of the `M` other rows ([`bifourier_limit`] is at least 0
/// there), so at least `4(N+M+1)`. A diamond with `M = 0` holds none, its
/// one row's limit being -1. A shape other than the three is not reached:
/// [`check_truncation_type`] refuses it first.
fn bifourier_count_bounds(gds: &BiFourierTemplate) -> (u128, u128) {
    let rectangle = bifourier_rectangle(gds.bif_i, gds.bif_j);
    let (n, m) = (u128::from(gds.bif_i), u128::from(gds.bif_j));
    match gds.truncation_type {
        TRUNC_RECTANGLE => (rectangle, rectangle),
        TRUNC_DIAMOND if m == 0 => (0, 0),
        _ => (4 * (n + m + 1), rectangle),
    }
}

/// Refuse a bi-Fourier truncation shape that is not in `table`: Code Table
/// 3.25 for the §3 truncation, 5.25 for the §5 sub-truncation. Both define
/// the same three shapes; only 3.25 has a local-use range (#1061).
fn check_truncation_type(
    kind: u8,
    table: &CodeTable,
    tables: Tables,
) -> Result<(), FieldglassError> {
    match kind {
        TRUNC_RECTANGLE | TRUNC_ELLIPSE | TRUNC_DIAMOND => Ok(()),
        other => Err(table.refuse("bifourier_complex", None, other, tables)),
    }
}

/// The truncation limit along one axis at index `j` of the other, for a shape
/// `kind` already accepted by [`check_truncation_type`]: `itrunc[j]` is
/// `bifourier_limit(kind, ni, nj, j)`, and `jtrunc[i]` is the same with the
/// axes swapped, since every shape is symmetric in them. A faithful port of
/// eccodes' `rectangle` / `ellipse` / `diamond`; diamond yields `-1` on a zero
/// axis, so the limit is `i64`. `ni`/`nj` must already be bounded by
/// [`bifourier_max_count`], so every `as i64` below is exact, and the squares
/// are taken in `u64` so they cannot overflow a 32-bit `usize`.
fn bifourier_limit(kind: u8, ni: usize, nj: usize, j: usize) -> i64 {
    match kind {
        TRUNC_RECTANGLE => ni as i64,
        TRUNC_ELLIPSE => {
            if j == 0 {
                ni as i64
            } else if j >= nj {
                0
            } else {
                const ZEPS: f64 = 1e-10;
                let (nj64, j64) = (nj as u64, j as u64);
                let zi = ni as f64 / nj as f64 * ((nj64 * nj64 - j64 * j64) as f64).sqrt();
                (zi + ZEPS) as i64
            }
        }
        // TRUNC_DIAMOND, the only other shape `check_truncation_type` admits.
        _ => {
            if nj == 0 {
                -1
            } else {
                ni as i64 - (j as u64 * ni as u64 / nj as u64) as i64
            }
        }
    }
}

/// Compute the bi-Fourier truncation limit arrays `itrunc[0..=nj]` and
/// `jtrunc[0..=ni]` for a shape `kind` (see [`bifourier_limit`]). Each array is
/// as long as its axis, so call this only once the axes are known to be
/// affordable: on a sub-truncation (`u16` axes) or after
/// [`bifourier_count`] has matched §5.
fn bifourier_truncation(
    kind: u8,
    ni: usize,
    nj: usize,
) -> Result<(Vec<i64>, Vec<i64>), FieldglassError> {
    check_truncation_type(kind, &BIFOURIER_SUB_TRUNCATION, Tables::KNOWN)?;
    let it = (0..=nj).map(|j| bifourier_limit(kind, ni, nj, j)).collect();
    let jt = (0..=ni).map(|i| bifourier_limit(kind, nj, ni, i)).collect();
    Ok((it, jt))
}

/// `size_bif`, the number of coefficients a truncation holds: four per
/// `(i, j)` pair, `Σ_j 4·(itrunc[j]+1)`, with a `-1` diamond limit counting
/// zero. Computed without building either limit array, so a message whose
/// layout disagrees with §5 is refused before anything proportional to its
/// axes is allocated (#849). The rectangle is closed-form; the other shapes
/// walk `nj+1` rows and allocate nothing. `ni`/`nj` must already be bounded by
/// [`bifourier_max_count`], which also bounds the sum.
fn bifourier_count(kind: u8, ni: usize, nj: usize) -> Result<usize, FieldglassError> {
    check_truncation_type(kind, &BIFOURIER_TRUNCATION, Tables::KNOWN)?;
    if kind == TRUNC_RECTANGLE {
        return Ok(4 * (ni + 1) * (nj + 1));
    }
    Ok((0..=nj)
        .map(|j| 4 * (bifourier_limit(kind, ni, nj, j) + 1).max(0) as usize)
        .sum())
}

/// Decode a `bifourier_complex` (template 5.53) data section into coefficients.
///
/// The limited-area analog of spherical-harmonic complex packing (5.51):
/// coefficients inside the unpacked sub-truncation `(sub_i, sub_j)` are raw
/// IEEE 32-bit floats, and the rest are simple-packed after division by the
/// bi-Fourier Laplacian operator `(i²+j²)^P` (with `P` = `laplacianScalingFactor`
/// / 10⁶) — the packed value is `((X · 2^E + R) · 10^-D) / (i²+j²)^P`. A faithful
/// port of eccodes' `DataG2BifourierPacking::unpack_double`; the `laplam`
/// least-squares regression there is encode-only and plays no part in decode.
///
/// `ds_payload` is §7 with its header stripped; `gds` supplies the full
/// truncation `(bif_i, bif_j)` and its shape; `number_of_values` is §5's
/// declared count, cross-checked against the reconstructed `size_bif`.
pub(crate) fn decode_bifourier(
    ds_payload: &[u8],
    t: &BiFourierPackingTemplate,
    gds: &BiFourierTemplate,
    number_of_values: usize,
    tables: Tables,
) -> Result<BiFourierCoefficients, FieldglassError> {
    // The unpacked subset is raw big-endian IEEE floats: precision 1 = 32-bit
    // (4 bytes), 2 = 64-bit (8 bytes). ECMWF/ALADIN bi-Fourier fields use 64-bit
    // for coefficient precision. IEEE 128-bit (3) is valid and not read here;
    // any other value of Code Table 5.7 is reserved or missing, damage (#1061).
    let unpacked_float_bytes: usize = match t.unpacked_subset_precision {
        1 => 4,
        2 => 8,
        3 => {
            return Err(FieldglassError::UnsupportedSection(
                "bifourier_complex: unpackedSubsetPrecision 3, IEEE 128-bit (Code Table 5.7), \
                 is not read; only 1, IEEE 32-bit, and 2, IEEE 64-bit, are"
                    .to_string(),
            ));
        }
        other => {
            return Err(PRECISION.refuse(
                "bifourier_complex",
                Some("unpackedSubsetPrecision"),
                other,
                tables,
            ));
        }
    };
    // The shapes are classed against the message's tables edition first, so
    // one the tables do not define is refused as they say whatever the
    // truncation, and the counting below only ever meets one of the three
    // they define.
    check_truncation_type(gds.truncation_type, &BIFOURIER_TRUNCATION, tables)?;
    check_truncation_type(t.sub_truncation_type, &BIFOURIER_SUB_TRUNCATION, tables)?;
    // Bound the attacker-controlled full truncation before allocating any
    // geometry array or the coefficient buffer, once damage the sections
    // show without the layout is refused (#2607).
    if let Err(limit) = bifourier_max_count(gds.bif_i, gds.bif_j) {
        bifourier_sections_hold(
            t,
            gds,
            number_of_values,
            unpacked_float_bytes,
            ds_payload.len(),
        )?;
        return Err(limit);
    }

    let bif_i = gds.bif_i as usize;
    let bif_j = gds.bif_j as usize;
    let sub_i = t.sub_i as usize;
    let sub_j = t.sub_j as usize;
    // Any nonzero packing-mode-for-axes means "keep the axes in the unpacked
    // subset" — eccodes tests `if (bt->keepaxes)` on the raw value (1 is the only
    // operational set value; 0 = axes packed), so match its truthiness exactly.
    let keepaxes = t.packing_mode_for_axes != 0;

    // size_bif must match §5. Count it before building any layout: a 145-byte
    // message can declare a truncation whose layout is 134 MB (#849).
    let size_bif = bifourier_count(gds.truncation_type, bif_i, bif_j)?;
    if size_bif != number_of_values {
        return Err(FieldglassError::Parse(format!(
            "bifourier_complex: truncation reconstructs {} but §5 declares {number_of_values}",
            counted(size_bif, "coefficient")
        )));
    }

    // The sub-truncation needs both limit arrays for `insub`; its axes are
    // `u16`, so they are small whatever the message says.
    let (itrunc_sub, jtrunc_sub) = bifourier_truncation(t.sub_truncation_type, sub_i, sub_j)?;

    // Whether coefficient (i, j) lives in the unpacked subset. Preserve eccodes'
    // short-circuit order so the sub arrays are only indexed within their
    // `1+sub_j` / `1+sub_i` bounds. `keepaxes` forces the axes into the subset.
    // `i` and `j` index the truncation rectangle, bounded the same way, so the
    // widenings here and the `as usize` narrowings below are all exact.
    let insub = |i: usize, j: usize| -> bool {
        let mut r = i <= sub_i && j <= sub_j;
        if r {
            r = (i as i64) <= itrunc_sub[j] && (j as i64) <= jtrunc_sub[i];
        }
        if keepaxes { r || i == 0 || j == 0 } else { r }
    };

    // Reconstruct size_sub from the geometry, row by row and without building
    // the full limit array, so §7's length can refuse a message before that
    // array is allocated (#849). A `-1` diamond limit contributes zero. Past
    // the sub-truncation `insub` is only `keepaxes` on an axis, so each row
    // tests at most `sub_i+1` pairs and counts the rest in one step.
    let mut size_sub = 0usize;
    for j in 0..=bif_j {
        // A truncation limit clamped to `>= 0` and bounded by `ni`, which
        // `bifourier_max_count` already capped, so this fits `usize` anywhere.
        let icount = (bifourier_limit(gds.truncation_type, bif_i, bif_j, j) + 1).max(0) as usize;
        if j > sub_j {
            // Only (0, j) can be in the subset, and only by `keepaxes`.
            if keepaxes && icount > 0 {
                size_sub += 4;
            }
            continue;
        }
        let tested = icount.min(sub_i + 1);
        size_sub += 4 * (0..tested).filter(|&i| insub(i, j)).count();
        // Every i past `sub_i` is outside the sub-truncation (and not 0), so it
        // is in the subset only on the j = 0 axis under `keepaxes`.
        if keepaxes && j == 0 {
            size_sub += 4 * (icount - tested);
        }
    }

    // §7 layout: `size_sub` unpacked IEEE coefficients (`unpacked_float_bytes`
    // each), then `size_bif - size_sub` simple-packed coefficients
    // (`bits_per_value` bits each).
    let packed_coeffs = size_bif - size_sub;
    // Ahead of §7's length, which a wide field would fail first (#2155), and
    // only when a coefficient is packed: a fully unpacked field never reads
    // bits per value, as eccodes does not.
    if packed_coeffs > 0 && t.bits_per_value > 32 {
        return Err(FieldglassError::packed_width(
            "bifourier_complex: bits_per_value",
            t.bits_per_value.into(),
        ));
    }
    let unpacked_bytes = size_sub.checked_mul(unpacked_float_bytes).ok_or_else(|| {
        FieldglassError::Parse("bifourier_complex: unpacked block byte count overflows".into())
    })?;
    let available_bits = ds_payload.len().saturating_mul(8);
    let required_bits = unpacked_bytes
        .saturating_mul(8)
        .saturating_add(packed_coeffs.saturating_mul(t.bits_per_value as usize));
    if required_bits > available_bits {
        return Err(FieldglassError::Parse(format!(
            "bifourier_complex: needs {} but §7 holds only {available_bits}",
            counted(required_bits, "bit")
        ))
        .citing(&crate::rules::DATA_VALUES));
    }
    // A packed coefficient needs a Laplacian exponent; the unset sentinel there
    // is a malformed message (a fully-unpacked field never reads P).
    if packed_coeffs > 0 && t.laplacian_scaling_factor == LAPLACIAN_UNSET {
        return Err(FieldglassError::Parse(
            "bifourier_complex: laplacianScalingFactor is unset but packed coefficients require it"
                .into(),
        ));
    }

    // Only `itrunc[j]` is needed for the `for_ij` bounds. §7 holds every
    // coefficient by now, so this is no longer than the buffer it fills.
    let itrunc_bif: Vec<i64> = (0..=bif_j)
        .map(|j| bifourier_limit(gds.truncation_type, bif_i, bif_j, j))
        .collect();

    let scaling = packing_scaling(
        t.reference_value,
        t.binary_scale_factor,
        t.decimal_scale_factor,
    );
    let p = t.laplacian_scaling_factor as f64 / 1e6;

    // Two cursors: `hpos` walks the unpacked IEEE block at the payload start;
    // `packed` walks the simple-packed remainder that follows it.
    let mut hpos = 0usize;
    let mut packed = BitReader::new(&ds_payload[unpacked_bytes..]);
    let mut out = Vec::with_capacity(size_bif);

    for (j, &itr_j) in itrunc_bif.iter().enumerate() {
        // Same clamped, capped limit the size pass walked.
        let icount = (itr_j + 1).max(0) as usize;
        for i in 0..icount {
            if insub(i, j) {
                for _ in 0..4 {
                    let v = if unpacked_float_bytes == 4 {
                        read_f32_be(ds_payload, &mut hpos)?
                    } else {
                        read_f64_be(ds_payload, &mut hpos)?
                    };
                    out.push(v);
                }
            } else {
                // `i` and `j` reach the truncation's `N` and `M`, which the
                // coefficient cap leaves at up to about 16.7 M, so the squares
                // are taken in `u64`: `usize` is 32 bits on wasm32, where
                // `i * i` overflowed at 65,536 (#889). The sum stays far below
                // 2^53, so it converts to `f64` exactly, as on a 64-bit target.
                let (iu, ju) = (i as u64, j as u64);
                let scale = ((iu * iu + ju * ju) as f64).powf(p);
                if scale == 0.0 {
                    // (0,0) is normally always in the unpacked subset; a packed
                    // (0,0) with P > 0 would divide by zero.
                    return Err(FieldglassError::Parse(
                        "bifourier_complex: Laplacian operator is zero for a packed coefficient \
                         (i = j = 0); cannot divide"
                            .into(),
                    ));
                }
                for _ in 0..4 {
                    let dec = packed.read_bits(t.bits_per_value)? as f64;
                    out.push(scaling.apply(dec) / scale);
                }
            }
        }
    }

    Ok(BiFourierCoefficients {
        bif_i: gds.bif_i,
        bif_j: gds.bif_j,
        truncation_type: gds.truncation_type,
        coefficients: out,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// [`super::decode_spectral_complex`] in the tables edition this build
    /// knows.
    fn decode_spectral_complex(
        ds_payload: &[u8],
        t: &SpectralComplexPackingTemplate,
        j: u32,
        k: u32,
        m: u32,
    ) -> Result<SpectralCoefficients, FieldglassError> {
        super::decode_spectral_complex(ds_payload, t, j, k, m, Tables::KNOWN)
    }

    /// [`super::decode_bifourier`] in the tables edition this build knows.
    fn decode_bifourier(
        ds_payload: &[u8],
        t: &BiFourierPackingTemplate,
        gds: &BiFourierTemplate,
        number_of_values: usize,
    ) -> Result<BiFourierCoefficients, FieldglassError> {
        super::decode_bifourier(ds_payload, t, gds, number_of_values, Tables::KNOWN)
    }

    fn template(r: f32, e: i16, d: i16, bits: u8, real00: f32) -> SpectralSimplePackingTemplate {
        SpectralSimplePackingTemplate {
            reference_value: r,
            binary_scale_factor: e,
            decimal_scale_factor: d,
            bits_per_value: bits,
            real_part_of_00: real00,
        }
    }

    /// MSB-first bit-pack `values`, each `bits` wide.
    fn pack_bits(values: &[u32], bits: u8) -> Vec<u8> {
        let mut out = vec![0u8; (values.len() * bits as usize).div_ceil(8)];
        let mut bit = 0usize;
        for &v in values {
            for i in (0..bits).rev() {
                out[bit / 8] |= (((v >> i) & 1) as u8) << (7 - (bit % 8));
                bit += 1;
            }
        }
        out
    }

    #[test]
    fn decodes_triangular_truncation() {
        // J=1 → (1+1)(1+2) = 6 values: real00 out of band + 5 simple-packed.
        // R=0, E=0, D=0 → value = X. real00 copied unscaled.
        let t = template(0.0, 0, 0, 8, 42.0);
        let packed = pack_bits(&[1, 2, 3, 4, 5], 8);
        let c = decode_spectral_simple(&packed, &t, 1, 1, 1).expect("decode");
        assert_eq!((c.j, c.k, c.m), (1, 1, 1));
        assert_eq!(c.coefficients, vec![42.0, 1.0, 2.0, 3.0, 4.0, 5.0]);
        assert_eq!(c.len(), 3); // 3 complex coefficients
        assert!(!c.is_empty());
    }

    #[test]
    fn applies_reference_and_scale() {
        // R=10, E=1, D=1 → value = (10 + X·2)·10^-1.
        let t = template(10.0, 1, 1, 8, 5.0);
        // J=0 → (0+1)(0+2) = 2 values: real00 + 1 packed, so one coded value.
        let packed = pack_bits(&[5], 8);
        let c = decode_spectral_simple(&packed, &t, 0, 0, 0).expect("decode");
        assert_eq!(c.coefficients.len(), 2);
        assert!((c.coefficients[0] - 5.0).abs() < 1e-9); // real00 unscaled
        assert!((c.coefficients[1] - 2.0).abs() < 1e-9); // (10 + 5·2)·0.1 = 2.0
    }

    #[test]
    fn constant_field_when_bits_zero() {
        // bits==0 → every packed value equals R·10^-D; real00 still leads.
        let t = template(3.0, 0, 0, 0, 9.0);
        let c = decode_spectral_simple(&[], &t, 1, 1, 1).expect("decode");
        assert_eq!(c.coefficients, vec![9.0, 3.0, 3.0, 3.0, 3.0, 3.0]);
    }

    #[test]
    fn rejects_non_triangular_truncation() {
        let t = template(0.0, 0, 0, 8, 0.0);
        assert!(decode_spectral_simple(&[0u8; 8], &t, 63, 63, 62).is_err());
        assert!(decode_spectral_simple(&[0u8; 8], &t, 63, 62, 63).is_err());
    }

    #[test]
    fn rejects_bits_over_32() {
        let t = template(0.0, 0, 0, 33, 0.0);
        assert!(decode_spectral_simple(&[0u8; 64], &t, 1, 1, 1).is_err());
    }

    #[test]
    fn rejects_short_data_section() {
        // J=2 → (3)(4)=12 values, 11 packed × 8 bits = 88 bits = 11 bytes,
        // but only 4 bytes provided.
        let t = template(0.0, 0, 0, 8, 0.0);
        assert!(decode_spectral_simple(&[0u8; 4], &t, 2, 2, 2).is_err());
    }

    #[test]
    fn rejects_hostile_truncation_without_allocating() {
        // A huge J must be rejected before allocating — both the overflow-prone
        // multiply (J near u32::MAX) and a constant-field (bits == 0) blow-up
        // that carries no §7 bit budget to bound it.
        let big = template(0.0, 0, 0, 8, 0.0);
        assert!(decode_spectral_simple(&[0u8; 8], &big, u32::MAX, u32::MAX, u32::MAX).is_err());

        let constant = template(3.0, 0, 0, 0, 9.0); // bits == 0
        assert!(decode_spectral_simple(&[], &constant, 500_000, 500_000, 500_000).is_err());
    }

    fn complex_template(
        r: f32,
        e: i16,
        d: i16,
        bits: u8,
        laplacian: i32,
        ks: u16,
    ) -> SpectralComplexPackingTemplate {
        SpectralComplexPackingTemplate {
            reference_value: r,
            binary_scale_factor: e,
            decimal_scale_factor: d,
            bits_per_value: bits,
            laplacian_scaling_factor: laplacian,
            js: ks,
            ks,
            ms: ks,
            ts: (ks as u32 + 1) * (ks as u32 + 2),
            unpacked_subset_precision: 1,
        }
    }

    /// Big-endian IEEE-f32 bytes for a slice of values.
    fn f32_be(values: &[f32]) -> Vec<u8> {
        values.iter().flat_map(|v| v.to_be_bytes()).collect()
    }

    #[test]
    fn complex_fully_unpacked_edge_case() {
        // J == KS: the whole field is the unpacked IEEE block, scaled by 10^-D.
        // J=1 → (1+1)(1+2) = 6 values.
        let t = complex_template(0.0, 0, 1, 16, 2_000_000, 1); // D=1 → ×0.1
        let block = f32_be(&[10.0, 20.0, 30.0, 40.0, 50.0, 60.0]);
        let c = decode_spectral_complex(&block, &t, 1, 1, 1).expect("decode");
        assert_eq!(c.coefficients.len(), 6);
        for (got, want) in c.coefficients.iter().zip([1.0, 2.0, 3.0, 4.0, 5.0, 6.0]) {
            assert!((got - want).abs() < 1e-5, "{got} vs {want}");
        }
    }

    #[test]
    fn complex_rejects_non_triangular_and_out_of_range() {
        let t = complex_template(0.0, 0, 0, 16, 2_000_000, 4);
        // Non-triangular main truncation.
        assert!(decode_spectral_complex(&[0u8; 64], &t, 5, 5, 4).is_err());
        // KS > J.
        let big_ks = complex_template(0.0, 0, 0, 16, 2_000_000, 10);
        assert!(decode_spectral_complex(&[0u8; 64], &big_ks, 3, 3, 3).is_err());
        // bits > 32.
        let wide = complex_template(0.0, 0, 0, 33, 2_000_000, 1);
        assert!(decode_spectral_complex(&[0u8; 64], &wide, 3, 3, 3).is_err());
        // Non-triangular sub-truncation.
        let mut bad_sub = complex_template(0.0, 0, 0, 16, 2_000_000, 2);
        bad_sub.ms = 3;
        assert!(decode_spectral_complex(&[0u8; 64], &bad_sub, 5, 5, 5).is_err());
    }

    #[test]
    fn complex_rejects_short_section() {
        // J=4, KS=1: needs the unpacked block plus packed pairs; give nothing.
        let t = complex_template(0.0, 0, 0, 16, 2_000_000, 1);
        assert!(decode_spectral_complex(&[0u8; 4], &t, 4, 4, 4).is_err());
    }

    #[test]
    fn complex_rejects_unsupported_unpacked_precision() {
        // Only IEEE 32-bit (precision 1) unpacked floats are read; a message
        // declaring 64-bit must fail loudly rather than misread the block.
        // 64- and 128-bit are in Code Table 5.7, so the file is valid and
        // not read here (#1061).
        for precision in [2, 3] {
            let mut t = complex_template(0.0, 0, 0, 16, 2_000_000, 1);
            t.unpacked_subset_precision = precision;
            let err = decode_spectral_complex(&[0u8; 64], &t, 3, 3, 3).expect_err("must reject");
            assert!(
                matches!(&err, FieldglassError::UnsupportedSection(m)
                    if m.contains("unpackedSubsetPrecision")),
                "precision {precision}: {err:?}"
            );
        }
    }

    /// A precision Code Table 5.7 reserves (0, 4 to 254), or one coded
    /// missing, is damage (#1061).
    #[test]
    fn complex_refuses_an_undefined_unpacked_precision_as_damaged() {
        for (precision, needle) in [
            (0, "reserved"),
            (4, "reserved"),
            (255, "coded missing (255"),
        ] {
            let mut t = complex_template(0.0, 0, 0, 16, 2_000_000, 1);
            t.unpacked_subset_precision = precision;
            let err = decode_spectral_complex(&[0u8; 64], &t, 3, 3, 3).expect_err("must reject");
            assert!(
                matches!(err.kind(), FieldglassError::Parse(m)
                    if m.contains("unpackedSubsetPrecision") && m.contains(needle)),
                "precision {precision}: {err:?}"
            );
        }
    }

    fn bf_template(
        sub_trunc: u8,
        keepaxes: u8,
        laplacian: i32,
        sub: u16,
        precision: u8,
    ) -> BiFourierPackingTemplate {
        BiFourierPackingTemplate {
            reference_value: 0.0,
            binary_scale_factor: 0,
            decimal_scale_factor: 0,
            bits_per_value: 12,
            sub_truncation_type: sub_trunc,
            packing_mode_for_axes: keepaxes,
            laplacian_scaling_factor: laplacian,
            sub_i: sub,
            sub_j: sub,
            total_values_in_unpacked_subset: 0,
            unpacked_subset_precision: precision,
        }
    }

    fn bf_gds(bif_i: u32, bif_j: u32, truncation_type: u8) -> BiFourierTemplate {
        BiFourierTemplate {
            spectral_type: 2,
            bif_i,
            bif_j,
            truncation_type,
        }
    }

    #[test]
    fn bifourier_rectangle_shape_counts() {
        // Rectangle: itrunc[j] = ni for every j, so size_bif = 4·(ni+1)·(nj+1).
        let (it, jt) = bifourier_truncation(TRUNC_RECTANGLE, 3, 4).unwrap();
        assert_eq!(it, vec![3, 3, 3, 3, 3]);
        assert_eq!(jt, vec![4, 4, 4, 4]);
    }

    #[test]
    fn bifourier_ellipse_and_diamond_limits() {
        // Ellipse 4×3: itrunc[j] = ⌊4/3·√(9−j²) + ε⌋ inside, ni at j=0, 0 at j=nj.
        let (it, jt) = bifourier_truncation(TRUNC_ELLIPSE, 4, 3).unwrap();
        assert_eq!(it, vec![4, 3, 2, 0]);
        assert_eq!(jt, vec![3, 2, 2, 1, 0]);
        // Diamond 4×2: itrunc[j] = ni − ⌊j·ni/nj⌋; a zero axis gives −1.
        let (it, jt) = bifourier_truncation(TRUNC_DIAMOND, 4, 2).unwrap();
        assert_eq!(it, vec![4, 2, 0]);
        assert_eq!(jt, vec![2, 2, 1, 1, 0]);
        let (it, jt) = bifourier_truncation(TRUNC_DIAMOND, 3, 0).unwrap();
        assert_eq!(it, vec![-1]);
        assert_eq!(jt, vec![0, 0, 0, 0]);
    }

    #[test]
    fn bifourier_count_matches_the_limit_arrays() {
        // The array-free count is the sum the decoder walks, Σ 4·max(it[j]+1, 0),
        // for every shape over a spread of axes including the zero ones.
        for kind in [TRUNC_RECTANGLE, TRUNC_ELLIPSE, TRUNC_DIAMOND] {
            for ni in 0..12 {
                for nj in 0..12 {
                    let (it, _) = bifourier_truncation(kind, ni, nj).unwrap();
                    let walked: usize = it.iter().map(|&l| 4 * (l + 1).max(0) as usize).sum();
                    assert_eq!(
                        bifourier_count(kind, ni, nj).unwrap(),
                        walked,
                        "kind {kind} ni {ni} nj {nj}"
                    );
                }
            }
        }
        assert!(bifourier_count(42, 2, 2).is_err());
    }

    #[test]
    fn bifourier_refuses_a_wide_ellipse_by_count() {
        // The committed fuzz seed's shape (#849): N = 16,783,359, M = 0, an
        // ellipse, with §5 declaring 80. Its layout is 4·(N+1) coefficients and
        // a 134 MB limit array, but the count alone refuses it. The allocation
        // bound itself is pinned by `tests/bifourier_hostile.rs`.
        let t = bf_template(TRUNC_RECTANGLE, 1, 0, 2, 1);
        let g = bf_gds(16_783_359, 0, TRUNC_ELLIPSE);
        let err = decode_bifourier(&[], &t, &g, 80).expect_err("reject");
        assert!(
            format!("{err:?}").contains("reconstructs 67133440"),
            "{err:?}"
        );
    }

    /// The Laplacian operator `(i² + j²)^P` for a coefficient past `i = 65,536`
    /// (#889): on a 32-bit target `i * i` in `usize` overflowed there, a panic
    /// in a debug build and, in release, a square that wrapped to exactly 0 and
    /// refused the layout. The `wasm32-wasip1` CI run is the one that bites.
    #[test]
    fn bifourier_laplacian_does_not_overflow_a_32_bit_usize() {
        let mut t = bf_template(TRUNC_RECTANGLE, 0, 1_000_000, 0, 1); // P = 1, sub 0×0
        t.bits_per_value = 0;
        t.reference_value = 1.0;
        let g = bf_gds(70_000, 0, TRUNC_RECTANGLE);
        let c = decode_bifourier(&[0u8; 16], &t, &g, 4 * 70_001).expect("decodes");
        assert_eq!(c.coefficients.len(), 4 * 70_001);
        // The last pair is (70,000, 0); at 65,536 the old square wrapped to 0.
        assert_eq!(
            *c.coefficients.last().unwrap(),
            1.0 / (70_000f64 * 70_000f64)
        );
        let at = |i: usize| c.coefficients[4 * i];
        assert_eq!(at(65_536), 1.0 / (65_536f64 * 65_536f64));
    }

    #[test]
    fn bifourier_rejects_hostile_truncation_without_allocating() {
        // A u32::MAX truncation must be refused before the overflow-prone
        // (bif_i+1)·(bif_j+1)·4 or any geometry allocation.
        let t = bf_template(TRUNC_RECTANGLE, 1, 0, 2, 1);
        let g = bf_gds(u32::MAX, u32::MAX, TRUNC_RECTANGLE);
        assert!(decode_bifourier(&[0u8; 8], &t, &g, 0).is_err());
    }

    /// Code Table 5.7: 128-bit (3) is valid and not read here; 0 and 4 to 254
    /// are reserved, and 255 is missing, both damage (#1061).
    #[test]
    fn bifourier_rejects_unsupported_precision() {
        let g = bf_gds(2, 2, TRUNC_RECTANGLE);
        let refuse = |precision: u8| {
            let t = bf_template(TRUNC_RECTANGLE, 1, 0, 2, precision);
            decode_bifourier(&[0u8; 512], &t, &g, 36).expect_err("reject")
        };
        let err = refuse(3);
        assert!(
            matches!(&err, FieldglassError::UnsupportedSection(m)
                if m.contains("unpackedSubsetPrecision")),
            "{err:?}"
        );
        for (precision, needle) in [
            (0, "reserved"),
            (4, "reserved"),
            (255, "coded missing (255"),
        ] {
            let err = refuse(precision);
            assert!(
                matches!(err.kind(), FieldglassError::Parse(m)
                    if m.contains("unpackedSubsetPrecision") && m.contains(needle)),
                "precision {precision}: {err:?}"
            );
        }
    }

    /// The §5 sub-truncation type is Code Table 5.25, which has no local-use
    /// range: every value but 77, 88 and 99 is reserved or missing, damage
    /// (#1061).
    #[test]
    fn bifourier_rejects_unknown_truncation_type() {
        let g = bf_gds(2, 2, TRUNC_RECTANGLE);
        for (kind, needle) in [
            (42, "reserved"),
            (200, "reserved"),
            (255, "coded missing (255"),
        ] {
            let t = bf_template(kind, 1, 0, 2, 1);
            let err = decode_bifourier(&[0u8; 512], &t, &g, 36).expect_err("reject");
            assert!(
                matches!(err.kind(), FieldglassError::Parse(m)
                    if m.contains("Code Table 5.25") && m.contains(needle)),
                "type {kind}: {err:?}"
            );
        }
    }

    /// A truncation type (Code Table 3.25 in §3, 5.25 in §5) reserved in
    /// version 37 is not read here in a message that follows a newer edition
    /// (#1061, #2156).
    #[test]
    fn bifourier_reserved_types_are_unread_in_a_newer_edition() {
        let newer = Tables::of(38);
        let unread = |r: Result<BiFourierCoefficients, FieldglassError>| matches!(r, Err(FieldglassError::UnsupportedSection(m)) if m.contains("version 38"));
        let t = bf_template(TRUNC_RECTANGLE, 1, 0, 2, 1);
        let grid = bf_gds(2, 2, 42);
        assert!(unread(super::decode_bifourier(
            &[0u8; 512],
            &t,
            &grid,
            36,
            newer
        )));
        let sub = bf_template(42, 1, 0, 2, 1);
        let grid = bf_gds(2, 2, TRUNC_RECTANGLE);
        assert!(unread(super::decode_bifourier(
            &[0u8; 512],
            &sub,
            &grid,
            36,
            newer
        )));
        // Missing is damage whatever the edition.
        let missing = bf_template(255, 1, 0, 2, 1);
        assert!(matches!(
            super::decode_bifourier(&[0u8; 512], &missing, &grid, 36, newer)
                .as_ref()
                .map_err(FieldglassError::kind),
            Err(FieldglassError::Parse(_))
        ));
    }

    /// §5.51's `unpackedSubsetPrecision` reserved in version 37 is not read
    /// here under a newer edition, and damage under version 37.
    #[test]
    fn complex_reserved_precision_follows_the_edition() {
        let mut t = complex_template(0.0, 0, 0, 16, 2_000_000, 1);
        t.unpacked_subset_precision = 0;
        let decode = |tables| super::decode_spectral_complex(&[0u8; 64], &t, 3, 3, 3, tables);
        assert!(matches!(
            decode(Tables::of(38)),
            Err(FieldglassError::UnsupportedSection(_))
        ));
        assert!(matches!(
            decode(Tables::of(37))
                .as_ref()
                .map_err(FieldglassError::kind),
            Err(FieldglassError::Parse(_))
        ));
    }

    /// The §3 truncation type is Code Table 3.25: reserved values and missing
    /// are damage, and 192 to 254 are for local use, valid and not read here
    /// (#1061).
    #[test]
    fn bifourier_classes_each_undefined_grid_truncation_type() {
        let t = bf_template(TRUNC_RECTANGLE, 1, 0, 2, 1);
        let refuse = |kind: u8| decode_bifourier(&[0u8; 512], &t, &bf_gds(2, 2, kind), 36);
        for (kind, needle) in [
            (42, "reserved"),
            (100, "reserved"),
            (255, "coded missing (255"),
        ] {
            let err = refuse(kind).expect_err("reject");
            assert!(
                matches!(err.kind(), FieldglassError::Parse(m)
                    if m.contains("Code Table 3.25") && m.contains(needle)),
                "type {kind}: {err:?}"
            );
        }
        for kind in [192, 254] {
            let err = refuse(kind).expect_err("reject");
            assert!(
                matches!(&err, FieldglassError::UnsupportedSection(m)
                    if m.contains("Code Table 3.25") && m.contains("local use")),
                "type {kind}: {err:?}"
            );
        }
    }

    #[test]
    fn bifourier_rejects_size_mismatch_with_declared_count() {
        // Rectangle 2×2 → size_bif = 4·3·3 = 36; declaring anything else fails.
        let t = bf_template(TRUNC_RECTANGLE, 1, 0, 2, 1);
        let g = bf_gds(2, 2, TRUNC_RECTANGLE);
        let err = decode_bifourier(&[0u8; 512], &t, &g, 99).expect_err("reject");
        assert!(format!("{err:?}").contains("reconstructs 36"));
    }

    /// A field with no packed coefficient never reads bits per value, so a
    /// wide one decodes, as eccodes does not check it; with a packed
    /// coefficient the same width is refused, ahead of §7's length (#2155).
    #[test]
    fn a_wide_bits_per_value_is_refused_only_where_a_value_is_packed() {
        let assert_unsupported = |err: FieldglassError| {
            assert!(
                matches!(&err, FieldglassError::UnsupportedSection(m) if m.contains("of 40 bits")),
                "{err:?}"
            );
        };
        // Spectral complex, J = 1: KS = 1 is the whole field, KS = 0 is not.
        let block = f32_be(&[10.0, 20.0, 30.0, 40.0, 50.0, 60.0]);
        let whole = complex_template(0.0, 0, 0, 40, 2_000_000, 1);
        let c = decode_spectral_complex(&block, &whole, 1, 1, 1).expect("fully unpacked");
        assert_eq!(c.coefficients, [10.0, 20.0, 30.0, 40.0, 50.0, 60.0]);
        let part = complex_template(0.0, 0, 0, 40, 2_000_000, 0);
        assert_unsupported(decode_spectral_complex(&block, &part, 1, 1, 1).expect_err("packed"));
        // Bi-Fourier, a 2 × 2 rectangle: a sub-truncation of 2 is the whole
        // field, 1 is not. §7 is the 36 unpacked coefficients only.
        let g = bf_gds(2, 2, TRUNC_RECTANGLE);
        let ds = f32_be(&[1.5; 36]);
        let mut whole = bf_template(TRUNC_RECTANGLE, 0, 0, 2, 1);
        whole.bits_per_value = 40;
        let c = decode_bifourier(&ds, &whole, &g, 36).expect("fully unpacked");
        assert_eq!(c.coefficients, [1.5; 36]);
        let mut part = bf_template(TRUNC_RECTANGLE, 0, 0, 1, 1);
        part.bits_per_value = 40;
        assert_unsupported(decode_bifourier(&ds, &part, &g, 36).expect_err("packed"));
    }

    /// The rule a refusal cites, and whether it is damage (`Parse`) rather
    /// than a limit of this reader.
    fn refusal(err: &FieldglassError) -> (Option<&'static str>, bool) {
        (
            err.rule().map(fieldglass_core::Rule::id),
            matches!(err.kind(), FieldglassError::Parse(_)),
        )
    }

    const TRUNCATION_LIMIT: (Option<&str>, bool) =
        (Some("fieldglass.grib2.truncation-limit"), false);
    const BIFOURIER_LIMIT: (Option<&str>, bool) = (Some("fieldglass.grib2.bifourier-limit"), false);
    const SHORT: (Option<&str>, bool) = (Some("grib2.data.values"), true);

    /// Past T8192, a spherical-harmonic field whose §7 holds the values its
    /// truncation states is the reader's limit, citing its rule, and one
    /// whose §7 does not is damage, found first (#2607). T10000 states
    /// 100,030,002 values; packed one bit each after the (0, 0) real part,
    /// they take 100,030,001 bits, 12,503,751 octets.
    #[test]
    fn a_simple_truncation_past_the_cap_is_a_limit_unless_section_7_is_short() {
        let held = 100_030_001_usize.div_ceil(8);
        let one_bit = template(0.0, 0, 0, 1, 0.0);
        let constant = template(0.0, 0, 0, 0, 0.0);
        let wide = template(0.0, 0, 0, 8, 0.0);
        let t = 10_000;
        for (case, got, want) in [
            (
                "constant, no §7",
                decode_spectral_simple(&[], &constant, t, t, t),
                TRUNCATION_LIMIT,
            ),
            (
                "one bit each, held",
                decode_spectral_simple(&vec![0; held], &one_bit, t, t, t),
                TRUNCATION_LIMIT,
            ),
            (
                "one bit each, an octet short",
                decode_spectral_simple(&vec![0; held - 1], &one_bit, t, t, t),
                SHORT,
            ),
            (
                "the largest J, short",
                decode_spectral_simple(&[0; 8], &wide, u32::MAX, u32::MAX, u32::MAX),
                SHORT,
            ),
        ] {
            let err = got.unwrap_err();
            assert_eq!(refusal(&err), want, "{case}: {err:?}");
        }
        let err = decode_spectral_simple(&[], &constant, t, t, t).unwrap_err();
        assert!(
            matches!(err.kind(), FieldglassError::UnsupportedSection(m)
                if m == "spectral truncation T10000 has 100030002 coefficient values, more \
                         than the 67133442 of T8192, the finest this reader decodes. The \
                         file may be fine, or it may be damaged."),
            "{err:?}"
        );
        // Counted in full past `u64`, not saturated.
        let err = decode_spectral_simple(&[0; 8], &wide, u32::MAX, u32::MAX, u32::MAX)
            .unwrap_err()
            .to_string();
        let n = (u128::from(u32::MAX) + 1) * (u128::from(u32::MAX) + 2);
        assert!(
            err.contains(&format!("needs {} bits", (n - 1) * 8)),
            "{err}"
        );
    }

    /// The same for 5.51, whose §7 starts with the unpacked sub-truncation
    /// block (#2607): T10000 with KS = 0 needs its two unpacked values, 8
    /// octets, and no packed bits at width 0. A sub-truncation that is the
    /// whole field needs its whole block, and KS past J is damage at any J.
    #[test]
    fn a_complex_truncation_past_the_cap_is_a_limit_unless_section_7_is_short() {
        let t = 10_000;
        let sub0 = complex_template(0.0, 0, 0, 0, 0, 0);
        let whole = complex_template(0.0, 0, 0, 0, 0, 10_000);
        for (case, got, want) in [
            (
                "unpacked block held",
                decode_spectral_complex(&[0; 8], &sub0, t, t, t),
                TRUNCATION_LIMIT,
            ),
            (
                "unpacked block an octet short",
                decode_spectral_complex(&[0; 7], &sub0, t, t, t),
                SHORT,
            ),
            (
                "packed bits short",
                decode_spectral_complex(&[0; 8], &complex_template(0.0, 0, 0, 1, 0, 0), t, t, t),
                SHORT,
            ),
            (
                "the whole field unpacked, short",
                decode_spectral_complex(&[0; 8], &whole, t, t, t),
                SHORT,
            ),
        ] {
            let err = got.unwrap_err();
            assert_eq!(refusal(&err), want, "{case}: {err:?}");
        }
        let err = decode_spectral_complex(&[0; 8], &whole, t, t, t).unwrap_err();
        assert!(
            err.to_string()
                .contains("§7 holds 8 bytes but the unpacked block needs 400120008"),
            "{err}"
        );
        let err = decode_spectral_complex(&[0; 8], &complex_template(0.0, 0, 0, 0, 0, 9), 8, 8, 8)
            .unwrap_err();
        assert!(
            matches!(err.kind(), FieldglassError::Parse(m) if m.contains("KS=9 exceeds")),
            "{err:?}"
        );
    }

    /// The truncation cap is inclusive: T8192 passes it, and a constant
    /// field decodes all 67,133,442 values (537 MB); T8193 is refused as
    /// the limit, before anything is allocated.
    #[test]
    fn the_truncation_cap_is_inclusive() {
        let constant = template(0.0, 0, 0, 0, 0.0);
        let max = fieldglass_core::sht::MAX_TRUNCATION;
        let got = decode_spectral_simple(&[], &constant, max, max, max).expect("at the cap");
        assert_eq!(
            got.coefficients.len(),
            fieldglass_core::sht::MAX_COEFFICIENTS
        );
        drop(got);
        let err = decode_spectral_simple(&[], &constant, max + 1, max + 1, max + 1).unwrap_err();
        assert_eq!(refusal(&err), TRUNCATION_LIMIT, "{err:?}");
    }

    /// The bi-Fourier cap is on the rectangle, `4(N+1)(M+1)`, and inclusive:
    /// `N = 0, M = 16,783,359` is 67,133,440 coefficients, two under it, and
    /// `M = 16,783,360` is 67,133,444, two past it. (No rectangle is exactly
    /// 67,133,442, which is not a multiple of four.)
    #[test]
    fn the_bifourier_cap_is_inclusive() {
        assert_eq!(
            bifourier_max_count(0, 16_783_359).expect("under"),
            67_133_440
        );
        let err = bifourier_max_count(0, 16_783_360).unwrap_err();
        assert_eq!(refusal(&err), BIFOURIER_LIMIT, "{err:?}");
        assert_eq!(
            err.to_string(),
            "unsupported: bi-Fourier truncation N=0 M=16783360 spans 67133444 coefficients, \
             4(N+1)(M+1), more than the 67133442 this reader decodes in one field. The file \
             may be fine, or it may be damaged."
        );
        // Counted in full past `u64`.
        let err = bifourier_max_count(u32::MAX, u32::MAX)
            .unwrap_err()
            .to_string();
        assert!(
            err.contains(&format!("spans {} coefficients", 1_u128 << 66)),
            "{err}"
        );
    }

    /// Past the cap, a bi-Fourier field whose sections hold what they state
    /// is the reader's limit, and one whose sections can't is damage, found
    /// first (#2607): a §5 count the truncation can't hold (a rectangle's
    /// exactly, an ellipse's or diamond's outside its bounds), a §7 too short
    /// for §5's count at the narrower of the packed and the unpacked width,
    /// or a truncation type its code table reserves.
    #[test]
    fn a_bifourier_field_past_the_cap_is_a_limit_unless_its_sections_are_short() {
        let rect = 4 * 4097 * 4097; // N = M = 4096, 67,141,636
        let big = bf_gds(4096, 4096, TRUNC_RECTANGLE);
        let with = |precision: u8, bits: u8| {
            let mut t = bf_template(TRUNC_RECTANGLE, 1, 0, 2, precision);
            t.bits_per_value = bits;
            t
        };
        let constant = with(1, 0);
        // 12 bits a packed value, 32 an unpacked one: at least 12 each.
        let packed = with(1, 12);
        // N = M = 5000: a rectangle of 100,040,004, past the cap. An
        // ellipse or diamond holds at least 4(N+M+1) = 40,004 of them.
        let (least, most) = (40_004, 4 * 5001 * 5001);
        let ellipse = bf_gds(5000, 5000, TRUNC_ELLIPSE);
        let diamond = bf_gds(5000, 5000, TRUNC_DIAMOND);
        // M = 0: a diamond of one row whose limit is -1, so no coefficient,
        // past the cap by its rectangle, 4(N+1) = 67,133,444.
        let flat = bf_gds(16_783_360, 0, TRUNC_DIAMOND);
        for (case, got, want) in [
            (
                "rectangle, constant",
                decode_bifourier(&[], &constant, &big, rect),
                BIFOURIER_LIMIT,
            ),
            (
                "rectangle, §5 disagrees",
                decode_bifourier(&[], &constant, &big, rect - 4),
                (None, true),
            ),
            (
                "ellipse, the fewest held",
                decode_bifourier(&vec![0; 60_006], &packed, &ellipse, least),
                BIFOURIER_LIMIT,
            ),
            (
                "ellipse, the fewest an octet short",
                decode_bifourier(&vec![0; 60_005], &packed, &ellipse, least),
                SHORT,
            ),
            (
                "ellipse, fewer than its rows",
                decode_bifourier(&vec![0; 60_006], &packed, &ellipse, least - 4),
                (None, true),
            ),
            (
                "ellipse, the whole rectangle",
                decode_bifourier(&[], &constant, &ellipse, most),
                BIFOURIER_LIMIT,
            ),
            (
                "ellipse, past the rectangle",
                decode_bifourier(&[], &constant, &ellipse, most + 4),
                (None, true),
            ),
            (
                "the largest ellipse, 100 coefficients",
                decode_bifourier(
                    &[0; 150],
                    &packed,
                    &bf_gds(u32::MAX, u32::MAX, TRUNC_ELLIPSE),
                    100,
                ),
                (None, true),
            ),
            (
                "diamond, the fewest held",
                decode_bifourier(&[], &constant, &diamond, least),
                BIFOURIER_LIMIT,
            ),
            (
                "diamond, fewer than its rows",
                decode_bifourier(&[], &constant, &diamond, least - 4),
                (None, true),
            ),
            (
                "flat diamond, none",
                decode_bifourier(&[], &packed, &flat, 0),
                BIFOURIER_LIMIT,
            ),
            (
                "flat diamond, some",
                decode_bifourier(&[0; 8], &packed, &flat, 4),
                (None, true),
            ),
            (
                "8-bit packing under 64-bit unpacked, held",
                decode_bifourier(&vec![0; 40_004], &with(2, 8), &ellipse, least),
                BIFOURIER_LIMIT,
            ),
            (
                "24-bit packing under 32-bit unpacked, an octet short",
                decode_bifourier(&vec![0; 120_011], &with(1, 24), &ellipse, least),
                SHORT,
            ),
            (
                "40-bit packing over 32-bit unpacked, held at 32",
                decode_bifourier(&vec![0; 160_016], &with(1, 40), &ellipse, least),
                BIFOURIER_LIMIT,
            ),
            (
                "40-bit packing over 32-bit unpacked, an octet short",
                decode_bifourier(&vec![0; 160_015], &with(1, 40), &ellipse, least),
                SHORT,
            ),
            (
                "a reserved sub-truncation type",
                decode_bifourier(&[], &bf_template(42, 1, 0, 2, 1), &big, rect),
                (Some("grib2.code-table.value"), true),
            ),
            (
                "a reserved truncation type",
                decode_bifourier(&[], &constant, &bf_gds(4096, 4096, 42), rect),
                (Some("grib2.code-table.value"), true),
            ),
        ] {
            let err = got.unwrap_err();
            assert_eq!(refusal(&err), want, "{case}: {err:?}");
        }
        let err = decode_bifourier(&vec![0; 60_005], &packed, &ellipse, least).unwrap_err();
        assert!(
            err.to_string().contains(
                "§5 declares 40004 coefficients of at least 12 bits each, but §7 holds only \
                 480040"
            ),
            "{err}"
        );
        let err = decode_bifourier(&[], &constant, &big, rect - 4).unwrap_err();
        assert!(
            err.to_string()
                .contains("truncation reconstructs 67141636 coefficients but §5 declares 67141632"),
            "{err}"
        );
        let err = decode_bifourier(&[], &constant, &ellipse, most + 4).unwrap_err();
        assert!(
            err.to_string().contains(
                "truncation reconstructs 40004 to 100040004 coefficients but §5 declares \
                 100040008"
            ),
            "{err}"
        );
    }
}

//! GRIB2 Data Section (§7) — decoders for every supported §5 packing.
//!
//! §7 is a thin wrapper around the packed bytes: 5 bytes of section header
//! (length + section number = 7) followed by the packed payload. All
//! decoding rules live in the [`DataRepresentationSection`](crate::drs::DataRepresentationSection)
//! (§5); this module turns the payload into one `Option<f64>` per grid point.
//!
//! Spec reference: WMO Manual on Codes Vol I.2 (FM 92 GRIB Edition 2),
//! Section 7 + Template 5.0 decoding formula.

use crate::code_table::{
    GROUP_SPLITTING, MISSING_VALUE_MANAGEMENT, PRECISION, SPATIAL_DIFFERENCING_ORDER, Tables,
};
use crate::drs::{
    CcsdsPackingTemplate, ComplexPackingTemplate, ComplexSpatialDiffTemplate,
    DataRepresentationTemplate, IeeePackingTemplate, Jpeg2000PackingTemplate,
    LogPreprocessingPackingTemplate, PngPackingTemplate, RunLengthPackingTemplate,
    SecondOrderPackingTemplate, SimplePackingTemplate, packing_scaling,
};
use crate::section::{SECTION_HEADER_LEN, SectionHeader};
use fieldglass_core::bitmap::count_present;
use fieldglass_core::error::counted;
use fieldglass_core::unpacking::{Scaling, decimal_factor, unpack_simple};
use fieldglass_core::{
    FieldglassError, StoredRuns,
    bits::{BitReader, bits_to_bytes, sign_magnitude_to_i64},
    output_limits,
    packing_groups::{
        ComplexGroupLayout, expand_complex_groups, expand_groups_into, read_group_widths,
    },
    spatial_differencing::{apply_spd_inverse, apply_spd_inverse_skipping_missing},
};

/// Section number for the Data Section.
pub(crate) const DS_SECTION_NUMBER: u8 = 7;

/// Validate the §7 header and return the byte slice that holds the packed
/// values. Errors if the slice doesn't start with a §7 header, or if the
/// declared section length exceeds `bytes.len()`.
pub(crate) fn parse_data_section_body(
    bytes: &[u8],
    header: SectionHeader,
) -> Result<&[u8], FieldglassError> {
    if header.number != DS_SECTION_NUMBER {
        return Err(FieldglassError::Parse(format!(
            "expected DS (section {DS_SECTION_NUMBER}), got section {}",
            header.number
        ))
        .citing(&crate::rules::SECTION_ORDER));
    }
    let len = header.length as usize;
    if len < SECTION_HEADER_LEN {
        return Err(FieldglassError::Parse(format!(
            "DS section length {len} is below the {SECTION_HEADER_LEN}-byte header minimum"
        ))
        .citing(&crate::rules::SECTION_LENGTH));
    }
    if bytes.len() < len {
        return Err(FieldglassError::Parse(format!(
            "DS declares length {len} but only {} available",
            counted(bytes.len(), "byte")
        ))
        .citing(&crate::rules::SECTION_LENGTH));
    }
    Ok(&bytes[SECTION_HEADER_LEN..len])
}

/// Whether `template` describes a constant field: one that
/// [`decode_values`] fills with one value at every point the bit map sets,
/// read from §5 alone, without reading §7 or expanding anything §7 states.
///
/// Those are the templates whose decode takes that branch: 0 bits a value in
/// simple packing (5.0), in matrix packing without matrix bit maps (5.1,
/// which decodes as 5.0), in simple packing with logarithmic pre-processing
/// (5.61), in JPEG 2000 (5.40), in PNG (5.41) and in CCSDS (5.42); and no
/// groups in complex packing (5.2, 5.3), as eccodes decodes it (ECC-2095), and
/// in second-order packing (5.50001, 5.50002). A complex field of one group 0
/// bits wide is not one: its values come from expanding the groups §7 states,
/// whatever they turn out to be.
pub(crate) fn is_constant_field(template: &DataRepresentationTemplate) -> bool {
    match template {
        DataRepresentationTemplate::Simple(t) => t.bits_per_value == 0,
        DataRepresentationTemplate::MatrixSimple(t) => {
            t.matrix_bitmaps_present == 0 && t.bits_per_value == 0
        }
        DataRepresentationTemplate::LogPreprocessing(t) => t.bits_per_value == 0,
        DataRepresentationTemplate::Jpeg2000(t) => t.bits_per_value == 0,
        DataRepresentationTemplate::Png(t) => t.bits_per_value == 0,
        DataRepresentationTemplate::Ccsds(t) => t.bits_per_value == 0,
        DataRepresentationTemplate::Complex(t) => t.num_groups == 0,
        DataRepresentationTemplate::ComplexSpatialDiff(t) => t.complex.num_groups == 0,
        DataRepresentationTemplate::SecondOrder(t) => t.num_groups == 0,
        DataRepresentationTemplate::Ieee(_)
        | DataRepresentationTemplate::RunLength(_)
        | DataRepresentationTemplate::SpectralSimple(_)
        | DataRepresentationTemplate::SpectralComplex(_)
        | DataRepresentationTemplate::BiFourier(_)
        | DataRepresentationTemplate::Unsupported(_) => false,
    }
}

/// A flat template 5.1 field's number of coded values counts the values §7
/// carries: the points the bit map sets, as WMO defines it, or every point,
/// as eccodes writes it (#2611). A count that is neither was misread or is
/// damaged, and is not passed over. The decode and the reader's checks of a
/// constant field, which skip the decode, both call this. Any other template,
/// and the matrix form, pass.
pub(crate) fn matrix_count_holds(
    template: &DataRepresentationTemplate,
    bitmap: Option<&[bool]>,
    expected_count: usize,
) -> Result<(), FieldglassError> {
    match template {
        DataRepresentationTemplate::MatrixSimple(t) if t.matrix_bitmaps_present == 0 => {
            flat_matrix_count_holds(t, bitmap, expected_count)
        }
        _ => Ok(()),
    }
}

fn flat_matrix_count_holds(
    t: &crate::drs::MatrixSimplePackingTemplate,
    bitmap: Option<&[bool]>,
    expected_count: usize,
) -> Result<(), FieldglassError> {
    let present = bitmap.map_or(expected_count, count_present);
    let coded = t.number_of_coded_values as usize;
    if coded == present || coded == expected_count {
        return Ok(());
    }
    // WMO's octets 23-26; eccodes' layout, without octet 21, has them at 22-25.
    let octets = if t.original_field_type.is_some() {
        "23-26"
    } else {
        "22-25"
    };
    Err(FieldglassError::Parse(format!(
        "template 5.1 octets {octets}, its number of coded values, state {coded}, where \
         Section 7 carries {present} of {expected_count} points"
    ))
    .citing(&crate::rules::DATA_COUNT))
}

/// Decode the §7 packed bytes for a message using the dispatch already
/// captured in the §5 DRS. Returns one entry per grid point in scan order:
/// `Some(value)` for present points, `None` for points masked out by the
/// §6 bitmap.
///
/// `expected_count` is the grid-point count from §3 GDS — the output is
/// always that length. `bitmap` is the decoded §6 bitmap when present;
/// pass `None` when §6 indicator was 255 (no bitmap). `tables` is the edition
/// §1 says the message follows, which decides whether a reserved code-table
/// value is damage ([`Tables::reserved`]).
pub(crate) fn decode_values(
    ds_payload: &[u8],
    template: DataRepresentationTemplate,
    bitmap: Option<&[bool]>,
    expected_count: usize,
    tables: Tables,
) -> Result<Vec<Option<f64>>, FieldglassError> {
    // Each template's own loops check again as they go (#1527); this stops a
    // canceled read before it unpacks anything.
    fieldglass_core::cancel::check()?;
    match template {
        DataRepresentationTemplate::Simple(t) => {
            decode_simple_packing(ds_payload, &t, bitmap, expected_count)
        }
        DataRepresentationTemplate::MatrixSimple(t) => {
            if t.matrix_bitmaps_present != 0 {
                // A genuine per-point NR×NC matrix delimited by secondary
                // bitmaps is not one value per grid point, so it cannot satisfy
                // this scalar contract — decode it with
                // `Grib2Reader::decode_matrix_message`.
                return Err(FieldglassError::UnsupportedSection(format!(
                    "§7 is a grid_simple_matrix field with matrixBitmapsPresent=1 (NR={}, NC={}): \
                     a per-grid-point {}×{} matrix is not a single 2-D field — decode it via \
                     `Grib2Reader::decode_matrix_message`.",
                    t.nr, t.nc, t.nr, t.nc
                )));
            }
            // matrixBitmapsPresent = 0: §7 is plain simple packing, one value
            // per grid point (NR/NC are descriptive metadata) — decode it
            // exactly like template 5.0.
            flat_matrix_count_holds(&t, bitmap, expected_count)?;
            let simple = SimplePackingTemplate {
                reference_value: t.reference_value,
                binary_scale_factor: t.binary_scale_factor,
                decimal_scale_factor: t.decimal_scale_factor,
                bits_per_value: t.bits_per_value,
                original_field_type: 0,
            };
            decode_simple_packing(ds_payload, &simple, bitmap, expected_count)
        }
        DataRepresentationTemplate::Complex(t) => {
            decode_complex_packing(ds_payload, &t, bitmap, expected_count, tables)
        }
        DataRepresentationTemplate::ComplexSpatialDiff(t) => {
            decode_complex_spatial_diff(ds_payload, &t, bitmap, expected_count, tables)
        }
        DataRepresentationTemplate::Ieee(t) => {
            decode_ieee_packing(ds_payload, &t, bitmap, expected_count, tables)
        }
        DataRepresentationTemplate::Png(t) => {
            decode_png_packing(ds_payload, &t, bitmap, expected_count)
        }
        DataRepresentationTemplate::Ccsds(t) => {
            decode_ccsds_packing(ds_payload, &t, bitmap, expected_count)
        }
        DataRepresentationTemplate::Jpeg2000(t) => {
            decode_jpeg2000_packing(ds_payload, &t, bitmap, expected_count)
        }
        DataRepresentationTemplate::RunLength(t) => {
            decode_run_length_packing(ds_payload, &t, bitmap, expected_count)
        }
        DataRepresentationTemplate::LogPreprocessing(t) => {
            decode_log_preprocessing(ds_payload, &t, bitmap, expected_count)
        }
        DataRepresentationTemplate::SecondOrder(t) => {
            decode_second_order(ds_payload, &t, bitmap, expected_count)
        }
        DataRepresentationTemplate::SpectralSimple(_)
        | DataRepresentationTemplate::SpectralComplex(_) => {
            Err(FieldglassError::UnsupportedSection(
                "§7 holds spherical-harmonic coefficients (template 5.50 / 5.51), which are not \
                 values on a grid — decode them with `Grib2Reader::decode_spectral_message`, \
                 or `Grib2Reader::synthesize_spectral_global` to run the inverse \
                 spherical-harmonic transform and get a lat/lon field."
                    .to_string(),
            ))
        }
        DataRepresentationTemplate::BiFourier(_) => Err(FieldglassError::UnsupportedSection(
            "§7 holds bi-Fourier spectral coefficients (template 5.53), which are not values \
             on a grid — decode them with `Grib2Reader::decode_bifourier_message`. Rendering \
             one as a 2-D field needs an inverse bi-Fourier transform, which is not \
             implemented yet."
                .to_string(),
        )),
        DataRepresentationTemplate::Unsupported(n) => Err(FieldglassError::UnsupportedSection(
            format!("DRS template 5.{n} decoding is not implemented"),
        )),
    }
}

/// The refusal of a §7 that holds `held` values, each a `noun`, where
/// `required` are: one for each point the bit map sets, or for every point
/// when none applies.
pub(crate) fn values_short(held: u64, noun: &str, required: u64) -> FieldglassError {
    FieldglassError::Parse(format!(
        "DS holds {} but {required} {} required",
        counted(held, noun),
        if required == 1 { "is" } else { "are" }
    ))
    .citing(&crate::rules::DATA_VALUES)
}

/// How many values `payload_len` octets of §7's packed data hold, each a
/// noun as [`values_short`] names it, for a template whose every value takes
/// one width: simple packing (5.0, and 5.1 without matrix bit maps) of 1 to
/// 32 bits a value, and IEEE packing (5.4) of 32 or 64 bits. Their decodes
/// count the values held so, before anything else of §7 is read. `None` for
/// every other template or width.
pub(crate) fn fixed_width_values_held(
    template: &DataRepresentationTemplate,
    payload_len: u64,
) -> Option<(u64, &'static str)> {
    // A simple width of 0 is a constant field, and one past 32 is one this
    // build does not read; neither counts values.
    let simple = |bits: u8| (1..=32).contains(&bits).then_some((bits, "value"));
    let (bits, noun) = match template {
        DataRepresentationTemplate::Simple(t) => simple(t.bits_per_value)?,
        DataRepresentationTemplate::MatrixSimple(t) if t.matrix_bitmaps_present == 0 => {
            simple(t.bits_per_value)?
        }
        DataRepresentationTemplate::Ieee(IeeePackingTemplate { precision: 1 }) => {
            (32, "IEEE value")
        }
        DataRepresentationTemplate::Ieee(IeeePackingTemplate { precision: 2 }) => {
            (64, "IEEE value")
        }
        _ => return None,
    };
    Some((payload_len.saturating_mul(8) / u64::from(bits), noun))
}

/// Decode simple packing (template 5.0). Formula per WMO spec:
/// `value = R + X · 2^E · 10^-D`.
fn decode_simple_packing(
    ds_payload: &[u8],
    t: &SimplePackingTemplate,
    bitmap: Option<&[bool]>,
    expected_count: usize,
) -> Result<Vec<Option<f64>>, FieldglassError> {
    if let Some(b) = bitmap
        && b.len() != expected_count
    {
        return Err(FieldglassError::Parse(format!(
            "bitmap length {} != grid-point count {expected_count}",
            b.len()
        ))
        .citing(&crate::rules::BITMAP_LENGTH));
    }

    let present_count = match bitmap {
        Some(b) => count_present(b),
        None => expected_count,
    };

    let scaling = packing_scaling(
        t.reference_value,
        t.binary_scale_factor,
        t.decimal_scale_factor,
    );

    // Constant field: every present point equals R · 10^-D.
    if t.bits_per_value == 0 {
        let constant = scaling.constant();
        return Ok(materialize_constant(constant, bitmap, expected_count));
    }

    if t.bits_per_value > 32 {
        return Err(FieldglassError::packed_width(
            "simple packing: bits_per_value",
            t.bits_per_value.into(),
        ));
    }

    let total_bits = ds_payload.len().saturating_mul(8);
    let stored_count = total_bits / t.bits_per_value as usize;
    if stored_count < present_count {
        return Err(values_short(
            stored_count as u64,
            "value",
            present_count as u64,
        ));
    }

    let decoded = unpack_simple(ds_payload, t.bits_per_value, &scaling, present_count)?;
    interleave_with_bitmap(decoded, bitmap, expected_count)
}

/// Decode simple packing with logarithmic pre-processing (template 5.61). §7 is
/// an ordinary simple-packing integer stream, so the decode is
/// [`decode_simple_packing`] to recover the log-domain value
/// `X = (R + packed · 2^E) · 10^-D`, followed by the inverse transform
/// `Y = exp(X) - B`, where `B` is the pre-processing parameter. `B == 0`
/// reduces to `Y = exp(X)`; the subtraction is applied unconditionally since
/// subtracting zero is a no-op, matching eccodes'
/// `DataG2SimplePackingWithPreprocessing`. Missing (bitmap) points pass through
/// untouched, the same seam every other decoder uses.
fn decode_log_preprocessing(
    ds_payload: &[u8],
    t: &LogPreprocessingPackingTemplate,
    bitmap: Option<&[bool]>,
    expected_count: usize,
) -> Result<Vec<Option<f64>>, FieldglassError> {
    // The §7 payload is packed exactly like template 5.0, so borrow that
    // decoder for the log-domain values. Template 5.61 has no
    // type-of-original-values octet; simple packing ignores that field anyway,
    // so a placeholder is harmless.
    let simple = SimplePackingTemplate {
        reference_value: t.reference_value,
        binary_scale_factor: t.binary_scale_factor,
        decimal_scale_factor: t.decimal_scale_factor,
        bits_per_value: t.bits_per_value,
        original_field_type: 0,
    };
    let log_domain = decode_simple_packing(ds_payload, &simple, bitmap, expected_count)?;

    let bias = t.pre_processing_parameter as f64;
    Ok(log_domain
        .into_iter()
        .map(|v| v.map(|x| x.exp() - bias))
        .collect())
}

/// Decode complex packing (template 5.2). The field is split into NG groups
/// of consecutive points; §7 carries, as one continuous MSB-first bitstream,
/// the NG group reference values (at `bits_per_value` bits each), the NG
/// group widths (at `group_width_bits`, offset by `group_width_reference`),
/// the NG group lengths (at `group_length_bits`, offset by
/// `group_length_reference` and scaled by `group_length_increment`, with the
/// last group's length overridden by `group_length_last`), and finally the
/// per-point offsets (each group's points at that group's width). The value
/// at a point in group `g` is `(R + (group_ref[g] + X) · 2^E) · 10^-D`.
///
/// Both splitting methods and inline missing-value management (1: primary
/// substitutes; 2: primary + secondary) are supported — substituted points
/// come back as `None`, the same seam the §6 bitmap uses, so rendering
/// needs no packing-specific handling. See [`decode_complex_groups`].
///
/// `NG == 0` is a constant field — see [`complex_ng0_constant_field`].
fn decode_complex_packing(
    ds_payload: &[u8],
    t: &ComplexPackingTemplate,
    bitmap: Option<&[bool]>,
    expected_count: usize,
    tables: Tables,
) -> Result<Vec<Option<f64>>, FieldglassError> {
    let present_count = check_bitmap_present_count(bitmap, expected_count)?;

    if let Some(constant) = complex_ng0_constant_field(t, bitmap, expected_count) {
        return Ok(constant);
    }

    let mut reader = BitReader::new(ds_payload);
    let scaled = decode_complex_groups(&mut reader, ds_payload, 0, t, present_count, tables)?;

    complex_scaled_to_values(t, scaled, bitmap, expected_count)
}

/// The `NG == 0` constant-field rule shared by 5.2 and 5.3 (eccodes
/// ECC-2095, `DataG22OrderPacking::unpack`): `Some` when the template
/// declares zero groups, with every present point equal to the reference
/// value `R` verbatim — no `2^E · 10^-D` transform, nothing read from §7.
fn complex_ng0_constant_field(
    t: &ComplexPackingTemplate,
    bitmap: Option<&[bool]>,
    expected_count: usize,
) -> Option<Vec<Option<f64>>> {
    (t.num_groups == 0)
        .then(|| materialize_constant(t.reference_value as f64, bitmap, expected_count))
}

/// Shared 5.2 / 5.3 tail: apply the `R`/`E`/`D` transform to the expanded
/// scaled integers (missing points pass through as `None`) and spread the
/// result across the grid per the §6 bitmap.
fn complex_scaled_to_values(
    t: &ComplexPackingTemplate,
    scaled: Vec<Option<i64>>,
    bitmap: Option<&[bool]>,
    expected_count: usize,
) -> Result<Vec<Option<f64>>, FieldglassError> {
    let scaling = packing_scaling(
        t.reference_value,
        t.binary_scale_factor,
        t.decimal_scale_factor,
    );
    let decoded = scaled
        .into_iter()
        .map(|s| s.map(|s| scaling.apply(s as f64)))
        .collect();
    interleave_optional(decoded, bitmap, expected_count)
}

/// Decode complex packing with spatial differencing (template 5.3). The packed
/// integers are 1st- or 2nd-order spatial *differences* of the scaled field,
/// reduced by their overall minimum so they group as non-negative values
/// (mirroring the GRIB1 SPD orders). §7 opens with the spatial-differencing
/// *extra descriptors* — the first `order` original scaled values, then the
/// (sign-magnitude) overall minimum difference, each in
/// `extra_descriptor_octets` octets — ahead of the normal complex-packing
/// blocks decoded by [`decode_complex_groups`].
///
/// After group expansion yields the reduced differences `d`, the original
/// scaled integers are recovered by reversing the differencing
/// (`bias` = overall minimum):
/// - order 1: `g[0] = ival1`; `g[i] = d[i] + g[i-1] + bias`.
/// - order 2: `g[0] = ival1`, `g[1] = ival2`;
///   `g[i] = d[i] + 2·g[i-1] − g[i-2] + bias`.
///
/// Points marked missing by inline missing-value management take no part in
/// the recurrence: the seed values fill the first `order` *non-missing*
/// slots, and each later non-missing point recurses on the nearest previous
/// non-missing values (eccodes `DataG22OrderPacking` post-process). A field
/// with fewer non-missing points than the differencing order simply seeds
/// what exists, as eccodes does.
///
/// The `R`/`E`/`D` transform then applies as in simple/complex packing.
/// Missing-value handling is shared with 5.2 via [`decode_complex_groups`].
///
/// `NG == 0` is a constant field — see [`complex_ng0_constant_field`].
/// eccodes detects it before validating the differencing order and reads
/// nothing from §7, not even the extra descriptors, so the check sits ahead
/// of both here too.
fn decode_complex_spatial_diff(
    ds_payload: &[u8],
    t: &ComplexSpatialDiffTemplate,
    bitmap: Option<&[bool]>,
    expected_count: usize,
    tables: Tables,
) -> Result<Vec<Option<f64>>, FieldglassError> {
    let present_count = check_bitmap_present_count(bitmap, expected_count)?;

    if let Some(constant) = complex_ng0_constant_field(&t.complex, bitmap, expected_count) {
        return Ok(constant);
    }

    let mut reader = BitReader::new(ds_payload);
    let descriptors = read_spd_descriptors(&mut reader, t, tables)?;
    let mut vals = decode_complex_groups(
        &mut reader,
        ds_payload,
        descriptors.groups_at,
        &t.complex,
        present_count,
        tables,
    )?;

    // Reverse the differencing. Missing slots take no part: the seeds land on
    // the first `order` present slots and each later present value recurses on
    // the nearest present values before it, mirroring eccodes' post-process. A
    // field with fewer present points than `order` just seeds what exists. The
    // arithmetic wraps, as eccodes' does, so a malformed descriptor cannot
    // overflow and panic.
    let order = usize::from(descriptors.order);
    apply_spd_inverse_skipping_missing(&mut vals, &descriptors.seeds[..order], descriptors.bias)?;

    complex_scaled_to_values(&t.complex, vals, bitmap, expected_count)
}

/// The spatial-differencing extra descriptors of a 5.3 §7, which come ahead
/// of its group blocks: the first `order` original scaled values, the overall
/// minimum difference, and the byte of §7 where the group references start.
struct SpdDescriptors {
    /// Code Table 5.6: 1 or 2.
    order: u8,
    /// The first `order` original scaled values; the second is 0 at order 1.
    seeds: [i64; 2],
    /// The overall minimum difference, added back at every step.
    bias: i64,
    /// The byte of §7 the group references start at.
    groups_at: usize,
}

/// Check a 5.3 §5's three code-table fields and its descriptor width, and
/// read §7's extra descriptors with `reader`, which stands at the start of
/// §7 and is left at the start of the group references.
fn read_spd_descriptors(
    reader: &mut BitReader,
    t: &ComplexSpatialDiffTemplate,
    tables: Tables,
) -> Result<SpdDescriptors, FieldglassError> {
    // Code Table 5.6 defines first (1) and second (2) order, both decoded.
    // Anything else is reserved or missing, which is damage, or local use,
    // which is not read here (#1061). The order is checked with the two
    // fields 5.3 shares with 5.2, so damage in any of them wins.
    let order = t.spatial_diff_order;
    check_complex_code_tables(&t.complex, Some(order), tables)?;
    // Each extra descriptor is read whole via `BitReader::read_bits`, capped at
    // 32 bits. Zero octets leave the signed minimum no magnitude bit, which is
    // damage; more than 4 is a width this build does not read (#2155).
    let octets = t.extra_descriptor_octets;
    if octets == 0 {
        return Err(FieldglassError::Parse(
            "complex packing: spatial-differencing extra descriptors of 0 octets leave \
             the overall minimum no magnitude bit"
                .into(),
        ));
    }
    if octets > 4 {
        return Err(FieldglassError::packed_width(
            "complex packing: a spatial-differencing extra descriptor",
            u64::from(octets) * 8,
        ));
    }
    let descriptor_bits = octets * 8;

    // Spatial-differencing extra descriptors, ahead of the group blocks: the
    // first `order` original scaled values (unsigned), then the overall
    // minimum difference (sign-magnitude). Each occupies `descriptor_bits`,
    // a whole number of octets, so the group-reference block stays aligned.
    let ival1 = reader.read_bits(descriptor_bits)? as i64;
    let ival2 = if order == 2 {
        reader.read_bits(descriptor_bits)? as i64
    } else {
        0
    };
    let bias = sign_magnitude_to_i64(reader.read_bits(descriptor_bits)?, descriptor_bits);

    // The group blocks start after the `order + 1` whole-octet descriptors.
    let groups_at = (usize::from(order) + 1) * usize::from(octets);
    Ok(SpdDescriptors {
        order,
        seeds: [ival1, ival2],
        bias,
        groups_at,
    })
}

/// Check the code-table fields of a complex-packed §5: group splitting
/// (Code Table 5.4), missing-value management (5.5) and, for 5.3, the
/// spatial-differencing `order` (5.6). Every field is classed before any is
/// refused, and a damaged one ([`FieldglassError::Parse`]) wins over one in a
/// local-use range ([`FieldglassError::UnsupportedSection`]), so a section
/// with both is reported as damaged (#1061). Whether a reserved value is
/// damage depends on `tables` ([`Tables::reserved`]).
fn check_complex_code_tables(
    t: &ComplexPackingTemplate,
    order: Option<u8>,
    tables: Tables,
) -> Result<(), FieldglassError> {
    let packing = "DRS complex packing";
    let refusals = [
        order
            .filter(|o| !matches!(o, 1 | 2))
            .map(|o| SPATIAL_DIFFERENCING_ORDER.refuse("DRS template 5.3", None, o, tables)),
        (!matches!(t.group_splitting_method, 0 | 1 | 255))
            .then(|| GROUP_SPLITTING.refuse(packing, None, t.group_splitting_method, tables)),
        (t.missing_value_management > 2).then(|| {
            MISSING_VALUE_MANAGEMENT.refuse(packing, None, t.missing_value_management, tables)
        }),
    ];
    let mut refusals = refusals.into_iter().flatten();
    let Some(first) = refusals.next() else {
        return Ok(());
    };
    if matches!(first.kind(), FieldglassError::Parse(_)) {
        return Err(first);
    }
    Err(refusals
        .find(|e| matches!(e.kind(), FieldglassError::Parse(_)))
        .unwrap_or(first))
}

/// Validate the §6 bitmap against the grid-point count and return the number
/// of present points the §7 payload must carry (the whole grid when there is
/// no bitmap). Shared by every packing decoder.
fn check_bitmap_present_count(
    bitmap: Option<&[bool]>,
    expected_count: usize,
) -> Result<usize, FieldglassError> {
    match bitmap {
        Some(b) if b.len() != expected_count => Err(FieldglassError::Parse(format!(
            "bitmap length {} != grid-point count {expected_count}",
            b.len()
        ))
        .citing(&crate::rules::BITMAP_LENGTH)),
        Some(b) => Ok(count_present(b)),
        None => Ok(expected_count),
    }
}

/// Expand the complex-packing §7 group structure into one scaled integer
/// (`group_ref[g] + X`) per present point — `None` for points marked missing
/// by inline missing-value management. `reader`'s bit cursor must sit at
/// the start of the group-reference block — at the very front of §7 for plain
/// complex packing (5.2), or just past the spatial-differencing extra
/// descriptors for 5.3. Shared by both decoders; the caller applies the
/// `R`/`E`/`D` transform (and, for 5.3, the inverse differencing).
///
/// Missing points are flagged by all-ones sentinels, not by the template's
/// substitute values (eccodes `DataG22OrderPacking::unpack`): in a zero-width
/// group, the group *reference* equal to `2^bits_per_value − 1` marks the
/// whole group missing; in a wider group, a per-point offset equal to
/// `2^width − 1` marks that point missing. Management 2 additionally treats
/// sentinel − 1 (the secondary substitute) as missing; primary and secondary
/// both decode to `None`. Splitting method (Code Table 5.4) does not affect
/// decoding — the group structure is self-describing whether the encoder
/// split row by row (0) or generally (1) — so both decode on this one path,
/// as in eccodes, and so does a method coded missing (255), which leaves it
/// unstated and changes nothing the decode reads. Any other value of either
/// field is refused as `CodeTable::refuse` classes it: reserved, or a
/// missing management, is damage; local use is not read here (#1061).
/// Callers must intercept `NG == 0` (the ECC-2095 constant-field case) before
/// calling; it is an error here.
///
/// The expansion itself is [`expand_complex_groups`], a Verus-proved kernel in
/// `fieldglass-core`: on success the group lengths sum to `present_count`,
/// every group is at most 32 bits wide, and each point is its group's
/// reference plus its own offset. This wrapper rejects the Code Table values
/// the kernel does not interpret, and runs [`check_complex_groups`] first so
/// the kernel allocates nothing §7 cannot fill. `groups_at` is the byte of
/// `ds_payload` where `reader` stands, the start of the group-reference block.
fn decode_complex_groups(
    reader: &mut BitReader,
    ds_payload: &[u8],
    groups_at: usize,
    t: &ComplexPackingTemplate,
    present_count: usize,
    tables: Tables,
) -> Result<Vec<Option<i64>>, FieldglassError> {
    check_complex_code_tables(t, None, tables)?;
    let layout = complex_group_layout(t);
    check_complex_groups(ds_payload, groups_at, &layout, present_count)?;
    expand_complex_groups(reader, &layout, present_count)
}

/// The group table a complex-packed §5 describes.
fn complex_group_layout(t: &ComplexPackingTemplate) -> ComplexGroupLayout {
    ComplexGroupLayout {
        num_groups: t.num_groups,
        reference_bits: t.bits_per_value,
        width_bits: t.group_width_bits,
        width_reference: t.group_width_reference,
        length_bits: t.group_length_bits,
        length_reference: t.group_length_reference,
        length_increment: t.group_length_increment,
        length_last: t.group_length_last,
        missing_value_management: t.missing_value_management,
    }
}

/// Refuse a complex-packing §7 that cannot fill what its §5 states, before
/// anything sized by the group count or the point count is allocated (#1001).
///
/// [`expand_complex_groups`] reads the three group tables into vectors of `NG`
/// entries and then reserves the output, but a table whose field width is 0
/// takes no bytes, so a §7 of a few bytes could state millions of groups and
/// have them stored before the lengths were summed. This reads the width and
/// length blocks in place, storing nothing, and refuses the section unless
/// §7 holds all three blocks, the lengths sum to the present points, and §7
/// holds every group's offsets after them. Then the tables hold no more
/// entries than the output has points, and every point that is not in a
/// zero-width group, which legitimately repeats its reference, has its bits
/// in §7. The descriptor blocks are always checked; the pass over them only
/// when the tables and output are more than §7 could fill
/// ([`output_limits::section_can_fill`]), since otherwise §7's size already holds
/// them.
///
/// Conditions the kernel refuses before it allocates (a field over 32 bits,
/// `NG` of 0 or above the present count) are left to it, so their errors are
/// unchanged. The width and length rules are the kernel's: each block starts
/// on an octet, a width is the stored value plus the width reference, a length
/// the stored value times the increment plus the length reference, and the
/// last group's length is `length_last`.
fn check_complex_groups(
    ds_payload: &[u8],
    groups_at: usize,
    layout: &ComplexGroupLayout,
    present_count: usize,
) -> Result<(), FieldglassError> {
    let num_groups = layout.num_groups as usize;
    if layout.reference_bits > 32
        || layout.width_bits > 32
        || layout.length_bits > 32
        || num_groups == 0
        || num_groups > present_count
    {
        return Ok(());
    }
    // `NG` is at most the present count, itself under the field cap, and every
    // width at most 32, so these neither overflow nor saturate in practice.
    let block = |bits: u8| bits_to_bytes(num_groups, usize::from(bits)).unwrap_or(usize::MAX);
    let widths_at = groups_at.saturating_add(block(layout.reference_bits));
    let lengths_at = widths_at.saturating_add(block(layout.width_bits));
    let data_at = lengths_at.saturating_add(block(layout.length_bits));
    let (Some(width_block), Some(length_block), Some(data)) = (
        ds_payload.get(widths_at..lengths_at),
        ds_payload.get(lengths_at..data_at),
        ds_payload.get(data_at..),
    ) else {
        return Err(FieldglassError::Parse(format!(
            "complex packing: §7 holds {counted_a}, but the descriptors of {groups} end at \
             byte {data_at}",
            counted_a = counted(ds_payload.len(), "byte"),
            groups = counted(num_groups, "group")
        ))
        .citing(&crate::rules::DATA_VALUES));
    };

    // The kernel's three tables (`u32` references, `u64` widths, `usize`
    // lengths) and its output; when §7 could fill them, nothing more is needed.
    let ahead = num_groups
        .saturating_mul(size_of::<u32>() + size_of::<u64>() + size_of::<usize>())
        .saturating_add(present_count.saturating_mul(size_of::<Option<i64>>()));
    if output_limits::section_can_fill(ahead, ds_payload.len()) {
        return Ok(());
    }

    let mut widths = BitReader::new(width_block);
    let mut lengths = BitReader::new(length_block);
    let needs = output_limits::group_needs(num_groups, |g| {
        let width =
            u64::from(layout.width_reference) + u64::from(widths.read_bits(layout.width_bits)?);
        if width > 32 {
            return Err(FieldglassError::packed_width(
                &format!("complex packing: group {g}"),
                width,
            ));
        }
        let stored = u64::from(lengths.read_bits(layout.length_bits)?);
        let length = if g + 1 == num_groups {
            u64::from(layout.length_last)
        } else {
            stored * u64::from(layout.length_increment) + u64::from(layout.length_reference)
        };
        Ok((width, length))
    })?;
    if needs.points != present_count as u64 {
        return Err(FieldglassError::Parse(format!(
            "complex packing: group lengths sum to {} but {} {} required",
            needs.points,
            counted(present_count, "value"),
            if present_count == 1 { "is" } else { "are" }
        ))
        .citing(&crate::rules::DATA_VALUES));
    }
    let held = (data.len() as u64).saturating_mul(8);
    if needs.offset_bits > held {
        return Err(FieldglassError::Parse(format!(
            "complex packing: the groups' offsets need {} but §7 holds {held} after \
             the group descriptors",
            counted(needs.offset_bits, "bit")
        ))
        .citing(&crate::rules::DATA_VALUES));
    }
    Ok(())
}

/// Whether [`decode_values`] decodes a field packed by complex packing
/// (template 5.2) or complex packing with spatial differencing (5.3), found
/// without expanding its groups: `Ok(true)` exactly when that decode returns
/// its values, and `Ok(false)` when it refuses them, or for any other
/// template.
///
/// What [`Grib2Reader::validate`](crate::Grib2Reader::validate) checks a
/// complex field by (#2314). Every condition those decoders refuse is in the
/// field's §5 and the group structure §7 states: the bit map against the
/// point count, the three code tables (5.4, 5.5, 5.6), 5.3's extra
/// descriptors, and then what [`check_complex_groups`] and
/// [`expand_complex_groups`] refuse, which [`complex_groups_expand`] checks
/// in one pass over the group widths and lengths (the first refuses
/// nothing the second does not). Nothing after the groups
/// can refuse: the inverse spatial differencing refuses only an order above
/// 3, which Code Table 5.6 has already ruled out, and its arithmetic wraps,
/// as eccodes' does, so no value it rebuilds is checked; the expanded values
/// are as many as the present points, as the bit map needs. So the work is
/// one step for each group, and none for each point.
///
/// Checks for cancellation as the decode does, once at the start, and then
/// every [`STRIDE`](fieldglass_core::cancel::STRIDE) groups.
///
/// # Errors
///
/// [`FieldglassError::Canceled`], and nothing else.
pub(crate) fn complex_structure_holds(
    ds_payload: &[u8],
    template: &DataRepresentationTemplate,
    bitmap: Option<&[bool]>,
    expected_count: usize,
    tables: Tables,
) -> Result<bool, FieldglassError> {
    let (t, spd) = match template {
        DataRepresentationTemplate::Complex(t) => (t, None),
        DataRepresentationTemplate::ComplexSpatialDiff(t) => (&t.complex, Some(t)),
        _ => return Ok(false),
    };
    fieldglass_core::cancel::check()?;
    let Ok(present_count) = check_bitmap_present_count(bitmap, expected_count) else {
        return Ok(false);
    };
    // The constant field of no groups, which both decoders take before any
    // other check.
    if t.num_groups == 0 {
        return Ok(true);
    }
    let groups_at = match spd {
        None => 0,
        Some(spd) => match read_spd_descriptors(&mut BitReader::new(ds_payload), spd, tables) {
            Ok(descriptors) => descriptors.groups_at,
            Err(_) => return Ok(false),
        },
    };
    if check_complex_code_tables(t, None, tables).is_err() {
        return Ok(false);
    }
    complex_groups_expand(
        ds_payload,
        groups_at,
        &complex_group_layout(t),
        present_count,
    )
}

/// Whether [`expand_complex_groups`] expands `layout`'s groups from
/// `ds_payload` to `present_count` values, with its reader at byte
/// `groups_at`: each condition it refuses, checked without storing a table
/// or reading an offset.
///
/// Those are: a field over 32 bits; no groups, or more than the present
/// points; a reference, width or length block that runs past §7; a group
/// length that overflows `usize`, or lengths whose sum overflows it or is
/// not `present_count`; a group wider than 32 bits; and offsets that run past
/// §7. One pass over the width and length blocks, which checks for
/// cancellation every [`STRIDE`](fieldglass_core::cancel::STRIDE) groups.
fn complex_groups_expand(
    ds_payload: &[u8],
    groups_at: usize,
    layout: &ComplexGroupLayout,
    present_count: usize,
) -> Result<bool, FieldglassError> {
    let (reference_bits, width_bits, length_bits) =
        (layout.reference_bits, layout.width_bits, layout.length_bits);
    if reference_bits > 32 || width_bits > 32 || length_bits > 32 {
        return Ok(false);
    }
    let num_groups = layout.num_groups as usize;
    if num_groups == 0 || num_groups > present_count {
        return Ok(false);
    }
    let held = (ds_payload.len() as u64).saturating_mul(8);
    // The blocks in the order the kernel reads them, each from the octet
    // after the last. Each starts where the one before it ends or later, so
    // §7 holds every one of them exactly when it holds the end of the
    // offsets, the last.
    let span = |bits: u8| (num_groups as u64).saturating_mul(u64::from(bits));
    let octet = |bit: u64| bit.div_ceil(8).saturating_mul(8);
    let widths_at = octet(
        (groups_at as u64)
            .saturating_mul(8)
            .saturating_add(span(reference_bits)),
    );
    let lengths_at = octet(widths_at.saturating_add(span(width_bits)));
    let mut offsets_end = octet(lengths_at.saturating_add(span(length_bits)));
    // A block of 0-bit fields reads no byte, so it may start past §7.
    let from = |bit: u64| {
        usize::try_from(bit / 8)
            .ok()
            .and_then(|at| ds_payload.get(at..))
            .unwrap_or(&[])
    };
    let mut widths = BitReader::new(from(widths_at));
    let mut lengths = BitReader::new(from(lengths_at));
    // A field of 0 bits is 0 without a call, which is most of the work in a
    // table that takes no bytes.
    let read = |reader: &mut BitReader, bits: u8| {
        if bits == 0 {
            Ok(0)
        } else {
            reader.read_bits(bits)
        }
    };
    let mut sum = Some(0usize);
    let mut too_wide = false;
    for g in 0..num_groups {
        if g > 0 {
            fieldglass_core::cancel::check_every(g)?;
        }
        let (Ok(width), Ok(stored)) = (
            read(&mut widths, width_bits),
            read(&mut lengths, length_bits),
        ) else {
            return Ok(false);
        };
        let width = u64::from(layout.width_reference) + u64::from(width);
        // Every stored length is scaled, the last one's too, before the last
        // group's is replaced by its true length.
        let Some(length) = (stored as usize)
            .checked_mul(usize::from(layout.length_increment))
            .and_then(|scaled| scaled.checked_add(layout.length_reference as usize))
        else {
            return Ok(false);
        };
        let length = if g + 1 == num_groups {
            layout.length_last as usize
        } else {
            length
        };
        sum = sum.and_then(|sum| sum.checked_add(length));
        // A group 0 bits wide stores no offsets, whatever its length.
        too_wide |= width > 32;
        offsets_end = offsets_end.saturating_add((length as u64).saturating_mul(width));
    }
    Ok(!too_wide && sum == Some(present_count) && offsets_end <= held)
}

/// Decode IEEE floating-point packing (template 5.4). Each present grid point
/// is stored verbatim as a big-endian IEEE float — precision `1` = 32-bit,
/// `2` = 64-bit — with no reference / scale transform. Mirrors GRIB1
/// `grid_ieee`; precision `3` (128-bit) is unimplemented in eccodes too and
/// surfaces as [`FieldglassError::UnsupportedSection`].
fn decode_ieee_packing(
    ds_payload: &[u8],
    t: &IeeePackingTemplate,
    bitmap: Option<&[bool]>,
    expected_count: usize,
    tables: Tables,
) -> Result<Vec<Option<f64>>, FieldglassError> {
    if let Some(b) = bitmap
        && b.len() != expected_count
    {
        return Err(FieldglassError::Parse(format!(
            "bitmap length {} != grid-point count {expected_count}",
            b.len()
        ))
        .citing(&crate::rules::BITMAP_LENGTH));
    }

    let width = match t.precision {
        1 => 4, // IEEE 32-bit
        2 => 8, // IEEE 64-bit
        3 => {
            return Err(FieldglassError::UnsupportedSection(
                "DRS template 5.4 uses precision 3, IEEE 128-bit (Code Table 5.7); only \
                 32-bit (1) and 64-bit (2) are read, and eccodes does not read 128-bit \
                 either"
                    .to_string(),
            ));
        }
        other => return Err(PRECISION.refuse("DRS template 5.4", None, other, tables)),
    };

    let present_count = match bitmap {
        Some(b) => count_present(b),
        None => expected_count,
    };

    let stored_count = ds_payload.len() / width;
    if stored_count < present_count {
        return Err(values_short(
            stored_count as u64,
            "IEEE value",
            present_count as u64,
        ));
    }

    let mut decoded = Vec::with_capacity(present_count);
    // Checked once a block of `STRIDE` values, outside the per-value loop.
    for block in ds_payload[..present_count * width].chunks(width * fieldglass_core::cancel::STRIDE)
    {
        fieldglass_core::cancel::check()?;
        for chunk in block.chunks_exact(width) {
            let value = match width {
                4 => f32::from_be_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]) as f64,
                _ => f64::from_be_bytes([
                    chunk[0], chunk[1], chunk[2], chunk[3], chunk[4], chunk[5], chunk[6], chunk[7],
                ]),
            };
            decoded.push(value);
        }
    }

    interleave_with_bitmap(decoded, bitmap, expected_count)
}

/// Decode PNG packing (template 5.41). §7 carries a complete PNG image whose
/// pixels are the packed integers `X`; after the image is decoded, the value
/// transform is the simple-packing formula `value = (R + X · 2^E) · 10^-D`.
///
/// eccodes (`grid_png`) selects the PNG sample layout from `bits_per_value` —
/// 8-bit grayscale (≤8), 16-bit grayscale (≤16), 8-bit RGB (≤24), or 8-bit
/// RGBA (≤32) — and writes one value per pixel in raster order, with the
/// value's bytes laid out most-significant-first across the pixel's
/// samples/channels. So reading the decoded buffer as `ceil(bits/8)`-byte
/// big-endian groups recovers `X` regardless of color type, mirroring
/// eccodes' own unpack. The image carries exactly `present_count` pixels.
fn decode_png_packing(
    ds_payload: &[u8],
    t: &PngPackingTemplate,
    bitmap: Option<&[bool]>,
    expected_count: usize,
) -> Result<Vec<Option<f64>>, FieldglassError> {
    let present_count = check_bitmap_present_count(bitmap, expected_count)?;

    let scaling = packing_scaling(
        t.reference_value,
        t.binary_scale_factor,
        t.decimal_scale_factor,
    );

    // Constant field: no PNG stream is written; every present point is R·10^-D.
    if t.bits_per_value == 0 {
        let constant = scaling.constant();
        return Ok(materialize_constant(constant, bitmap, expected_count));
    }
    if t.bits_per_value > 32 {
        return Err(FieldglassError::packed_width(
            "PNG packing: bits_per_value",
            t.bits_per_value.into(),
        ));
    }
    let bytes_per_value = t.bits_per_value.div_ceil(8) as usize;

    // Parse only the PNG header first; this lets us reject an image whose pixel
    // count disagrees with the field before allocating the output buffer, so a
    // crafted IHDR on an untrusted file can't drive a huge allocation.
    // png 0.18's `Decoder` needs `BufRead + Seek`; a `Cursor` over the §7
    // bytes provides both without copying.
    let mut reader = png::Decoder::new(std::io::Cursor::new(ds_payload))
        .read_info()
        .map_err(|e| FieldglassError::Parse(format!("PNG packing: invalid PNG stream: {e}")))?;
    let info = reader.info();
    let pixels = (info.width as u64)
        .checked_mul(info.height as u64)
        .ok_or_else(|| FieldglassError::Parse("PNG packing: image dimensions overflow".into()))?;
    if pixels != present_count as u64 {
        return Err(FieldglassError::Parse(format!(
            "PNG packing: image holds {} but {} {} required",
            counted(pixels, "pixel"),
            counted(present_count, "value"),
            if present_count == 1 { "is" } else { "are" }
        ))
        .citing(&crate::rules::DATA_VALUES));
    }

    let buf_size = reader.output_buffer_size().ok_or_else(|| {
        FieldglassError::Parse("PNG packing: decoded image size overflows usize".into())
    })?;
    // IHDR states the image, not the bytes behind it (#1001): an image with
    // only a few bytes of IDAT can state 64 Mi pixels, and the buffer was
    // zeroed before IDAT was read. With no transformations the buffer is
    // each image row's pixel bits rounded up to a byte, so it is at most the
    // image's pixel bits in bytes plus one per row. IDAT is one zlib stream of
    // scanlines (PNG specification, sections 7.3 and 8.2), and it carries
    // every pixel bit plus one filter-type byte per scanline: one per image
    // row, or under Adam7 at least that many, since every image row is a
    // scanline of some pass. So the stream inflates to at least the buffer,
    // and an image whose buffer is past what the whole of §7 can inflate to
    // (`output_limits::inflate_bound`) is refused before the buffer is allocated.
    // So is one larger than the values it must hold (#2804): a buffer past
    // `present_count * bytes_per_value` is an image of wider pixels than
    // `bits_per_value` writes, which the check after the decode refuses, and
    // an RGBA image of 16-bit channels is eight bytes a pixel, twice the most
    // any value takes.
    check_png_buffer(buf_size, ds_payload.len(), present_count * bytes_per_value)?;
    let mut buf = vec![0u8; buf_size];
    let out = reader
        .next_frame(&mut buf)
        .map_err(|e| FieldglassError::Parse(format!("PNG packing: decode failed: {e}")))?;
    let data = &buf[..out.buffer_size()];

    // Each value occupies `bytes_per_value` bytes, so the decoded buffer must
    // hold exactly that many bytes per pixel. A mismatch means the PNG used an
    // unexpected color type / sample depth (e.g. a palette image), which we
    // reject rather than misread. (`present_count * bytes_per_value` can't
    // overflow: present_count is capped upstream and bytes_per_value ≤ 4.)
    if data.len() != present_count * bytes_per_value {
        return Err(FieldglassError::Parse(format!(
            "PNG packing: decoded {counted_a} for {values} at {counted_b} each",
            counted_a = counted(data.len(), "byte"),
            values = counted(present_count, "value"),
            counted_b = counted(bytes_per_value, "byte")
        ))
        .citing(&crate::rules::DATA_VALUES));
    }

    // The inflate above ran to its end; a cancel during it stops here.
    fieldglass_core::cancel::check()?;
    let mut decoded = Vec::with_capacity(present_count);
    // Checked once a block of `STRIDE` values, outside the per-value loop.
    for block in data.chunks(bytes_per_value * fieldglass_core::cancel::STRIDE) {
        fieldglass_core::cancel::check()?;
        for chunk in block.chunks_exact(bytes_per_value) {
            let mut x: u64 = 0;
            for &b in chunk {
                x = (x << 8) | b as u64;
            }
            decoded.push(scaling.apply(x as f64));
        }
    }

    interleave_with_bitmap(decoded, bitmap, expected_count)
}

/// Refuse a PNG output buffer of `buf_size` bytes that a §7 of `ds_len`
/// bytes cannot inflate to, or that is larger than the `wanted` bytes its
/// values take; see the comment at the call.
///
/// Out of line on purpose. Written into the decoder, the check changed how
/// the compiler optimized the decoder's own code: callgrind put the extra
/// cost inside `decode_values`, not in the check or in the PNG crate, and it
/// came to about 11% more instructions per decode on the perf corpus's PNG
/// fields, which fails the perf gate. Kept apart, the decode is within a few
/// hundred instructions of what it was without the check.
#[inline(never)]
fn check_png_buffer(buf_size: usize, ds_len: usize, wanted: usize) -> Result<(), FieldglassError> {
    let most = output_limits::inflate_bound(ds_len);
    if buf_size > most {
        return Err(FieldglassError::Parse(format!(
            "PNG packing: the image needs {buf_size} decoded bytes but §7 holds {counted_a}, \
             which {verb_a} at most {most}",
            counted_a = counted(ds_len, "byte"),
            verb_a = if ds_len == 1 {
                "inflates to"
            } else {
                "inflate to"
            }
        ))
        .citing(&crate::rules::DATA_VALUES));
    }
    if buf_size > wanted {
        return Err(FieldglassError::Parse(format!(
            "PNG packing: the image's pixels take {buf_size} decoded bytes, more than the \
             {wanted} its values take"
        ))
        .citing(&crate::rules::DATA_VALUES));
    }
    Ok(())
}

/// Decode CCSDS / AEC packing (template 5.42). §7 carries a CCSDS-121.0-B
/// adaptive-entropy-coding (libaec-compatible) bitstream whose decoded samples
/// are the packed integers `X`; after decompression the value transform is the
/// simple-packing formula `value = (R + X · 2^E) · 10^-D`.
///
/// The AEC codec is this workspace's own [`fieldglass_aec`] (pure Rust, so the
/// six-target `.vsix` cross-compile is preserved); see ADR-0012. Samples go
/// from the decoder straight into the output values through [`ScaleSink`],
/// with no intermediate byte buffer. Any decoder error (a malformed or
/// truncated stream, or a parameter set the codec refuses) is surfaced as
/// [`FieldglassError::Parse`] so an untrusted file degrades gracefully (the
/// message is reported undecodable) rather than crashing the addon. It was
/// `UnsupportedSection` before #1061, which told a host the file was valid.
///
/// The `ccsdsFlags` octet is libaec's flag byte, and two of its bits are read
/// by GRIB2's rules rather than libaec's (ADR-0012 decision 5), because that is
/// what eccodes' encoder wrote: it hands libaec the unsigned `X` as an n-bit
/// pattern, and libaec's default build never writes RSI padding.
///
/// - **`SIGNED`:** a sample is taken as its n-bit pattern, `X = sample &
///   mask(n)` (decision Q5). With `PREPROCESS` the codec sign-extends the
///   sample and the mask undoes it; without it the codec already hands over the
///   pattern and the mask changes nothing.
/// - **`PAD_RSI`:** cleared before decoding (decision D1), so flag-36 and
///   flag-46 files decode to the field eccodes encoded. eccodes' own decode of
///   them is wrong, and fails outright on flag 46; `tests/decode_ccsds.rs` pins
///   both against the source field.
///
/// `MSB` and `3BYTE` choose libaec's output byte layout, which a sink never
/// sees, so they need no handling here.
fn decode_ccsds_packing(
    ds_payload: &[u8],
    t: &CcsdsPackingTemplate,
    bitmap: Option<&[bool]>,
    expected_count: usize,
) -> Result<Vec<Option<f64>>, FieldglassError> {
    let present_count = check_bitmap_present_count(bitmap, expected_count)?;

    let scaling = packing_scaling(
        t.reference_value,
        t.binary_scale_factor,
        t.decimal_scale_factor,
    );

    // Constant field: bitsPerValue == 0 means §7 is empty and every present
    // point equals the reference value verbatim. This matches eccodes'
    // `grid_ccsds` unpack, which returns `R` directly (without the 10^-D
    // factor that simple/PNG packing apply) because its encoder stores the
    // already-scaled physical value in `R`. The two agree whenever D == 0,
    // which is the case for essentially every constant field.
    if t.bits_per_value == 0 {
        return Ok(materialize_constant(
            scaling.reference,
            bitmap,
            expected_count,
        ));
    }
    // Not `packed_width`: CCSDS 121.0-B allows at most 32 bits a sample, so
    // a wider 5.42 field is damage, not a width this build does not read.
    if t.bits_per_value > 32 {
        return Err(FieldglassError::Parse(format!(
            "CCSDS packing: bits_per_value {} exceeds the 32 bits a CCSDS sample holds",
            t.bits_per_value
        )));
    }
    // Every codec error here is a stream or a parameter no valid 5.42 message
    // holds: a truncated or invalid code, or a block size, interval or width
    // CCSDS 121.0-B-3 does not define. So it is damage, not a feature this
    // build lacks (#1061).
    let aec_error = |e: fieldglass_aec::AecError| match e {
        // The sink asked to stop: a cancel, not damage (#1527).
        fieldglass_aec::AecError::Stopped { .. } => FieldglassError::Canceled,
        e => FieldglassError::Parse(format!("CCSDS packing: AEC decode failed: {e}")),
    };
    let flags = fieldglass_aec::Flags::from_bits_truncate(t.ccsds_flags)
        .difference(fieldglass_aec::Flags::PAD_RSI);
    let params = fieldglass_aec::Params::new(
        t.bits_per_value,
        u16::from(t.block_size),
        t.reference_sample_interval,
        flags,
    )
    .map_err(aec_error)?;

    // The count comes from the grid, not the stream, and no stream codes
    // more samples than its length allows (CCSDS 121.0-B-3 Tables 3-2 and
    // 5-1). So a §7 too short for the grid is refused here, before the
    // output is reserved for a field it cannot fill (#975). The codec would
    // refuse it too, as a truncated stream, but only after the reservation.
    let most = params.max_samples(ds_payload.len());
    if present_count > most {
        return Err(FieldglassError::Parse(format!(
            "CCSDS packing: §7 holds {counted_a}, {verb_a} most {values}, \
             but {present_count} {are} present",
            values = counted(most, "value"),
            are = if present_count == 1 { "is" } else { "are" },
            counted_a = counted(ds_payload.len(), "byte"),
            verb_a = if ds_payload.len() == 1 {
                "which codes at"
            } else {
                "which code at"
            }
        ))
        .citing(&crate::rules::DATA_VALUES));
    }

    // `present_count` is capped upstream (`MAX_FIELD_POINTS`), so this
    // allocation is bounded by the grid, not by anything §7 says.
    let mut sink = ScaleSink {
        out: Vec::with_capacity(present_count),
        room: present_count,
        mask: sample_mask(t.bits_per_value),
        scaling,
    };
    fieldglass_aec::decode(ds_payload, &params, present_count, &mut sink).map_err(aec_error)?;
    // The codec delivers exactly the requested count on success. Check rather
    // than trust it, so a contract change is a clean error, not a short field.
    if sink.out.len() != present_count {
        return Err(FieldglassError::Parse(format!(
            "CCSDS packing: decoded {} of {}",
            sink.out.len(),
            counted(present_count, "value")
        ))
        .citing(&crate::rules::DATA_VALUES));
    }

    interleave_with_bitmap(sink.out, bitmap, expected_count)
}

/// The low `bits` bits set, `mask(n)` in ADR-0012 decision 5, for `bits` from 1
/// to 32 (the caller has already refused anything wider).
fn sample_mask(bits: u8) -> u32 {
    u32::MAX >> (32 - u32::from(bits.clamp(1, 32)))
}

/// Scales decoded AEC samples straight into the output values: the GRIB2 half
/// of [`decode_ccsds_packing`], which the codec calls once per block or run.
#[derive(Debug)]
struct ScaleSink {
    out: Vec<f64>,
    /// Values still wanted. The codec never sends more than it was asked for;
    /// this makes that hold even if it did, so a run can never grow the output
    /// past the grid.
    room: usize,
    /// `mask(n)`: takes a SIGNED sample as its n-bit pattern (ADR-0012
    /// decision 5). Unsigned samples are already below `2^n`, where the codec
    /// refuses anything wider, so it leaves them alone.
    mask: u32,
    scaling: Scaling,
}

impl fieldglass_aec::Sink for ScaleSink {
    /// A canceled read stops at the next reference sample interval (#1527).
    fn stopped(&self) -> bool {
        fieldglass_core::cancel::is_canceled()
    }

    fn samples(&mut self, block: &[u32]) {
        let take = block.len().min(self.room);
        let (mask, scaling) = (self.mask, self.scaling);
        self.out.extend(
            block[..take]
                .iter()
                .map(|&s| scaling.apply(f64::from(s & mask))),
        );
        self.room -= take;
    }

    fn repeat(&mut self, value: u32, count: usize) {
        let take = count.min(self.room);
        let v = self.scaling.apply(f64::from(value & self.mask));
        self.out.extend(std::iter::repeat_n(v, take));
        self.room -= take;
    }
}

/// What a JPEG 2000 codestream's SIZ marker segment states about its image,
/// read before any of it is decoded (#848).
///
/// A codestream states its own image, independent of the field around it: a
/// 300-byte message on a 1 × 1 grid can carry one whose SIZ states 8192 ×
/// 8192, about 14 s of wavelet transform before a sample count could refuse
/// it. Reading SIZ first lets the decoders refuse on the stated image instead.
struct SizImage {
    /// `Csiz`, the number of components.
    components: u16,
    /// Whether component 0 is signed (bit 7 of its `Ssiz`).
    signed: bool,
    /// `XOsiz` and `YOsiz`, the image's origin on the reference grid.
    origin: (u64, u64),
    /// Component 0's width at the requested resolution reduction.
    width: u64,
    /// Component 0's height at the requested resolution reduction.
    height: u64,
    /// The image area at the requested resolution reduction, `Xsiz − XOsiz`
    /// by `Ysiz − YOsiz` with each bound rounded as B.5 rounds it, before
    /// sub-sampling: what the codec holds to its sample limit first.
    area: u64,
}

/// Refuse a §7 that is not a raw JPEG 2000 codestream, before anything reads
/// it as one (#1801).
///
/// Template 5.40 carries a codestream (ISO/IEC 15444-1 Annex A), which opens
/// with the SOC marker `FF 4F`. `rust_j2k` decodes a JP2 file too (since 0.4), which
/// opens with its signature box, and [`read_siz`] reads only a codestream, so
/// without this a JP2-wrapped §7 would skip the SIZ check and be decoded at
/// whatever size it states. eccodes refuses the same input ("openjpeg: Expected
/// a SOC marker"). The `Err` is the refusal's text; each decoder files it.
fn check_starts_with_soc(ds_payload: &[u8]) -> Result<(), String> {
    if ds_payload.starts_with(&[0xFF, 0x4F]) {
        return Ok(());
    }
    let head: Vec<String> = ds_payload
        .iter()
        .take(4)
        .map(|b| format!("{b:02X}"))
        .collect();
    Err(format!(
        "JPEG 2000 packing: §7 does not start with a JPEG 2000 codestream's SOC marker \
         (FF 4F) but with [{}]; a JP2 file or other wrapper is not a template 5.40 codestream",
        head.join(" ")
    ))
}

/// `Pcap` bit 15 counted from the MSB, `2^(32 − 15)`: the codestream uses
/// capabilities of ISO/IEC 15444-15, HTJ2K (ISO/IEC 15444-1 A.5.2, 15444-15
/// A.3.1).
const PCAP_PART15: u32 = 1 << (32 - 15);

/// Code-block style bit 6 of a COD or COC: the tile-component's code-blocks
/// are HT code-blocks, alone or, with bit 7, mixed with Part 1 ones (ISO/IEC
/// 15444-15 A.4).
const CODE_BLOCK_STYLE_HT: u8 = 0x40;

/// Refuse an HTJ2K codestream (ISO/IEC 15444-15) before the codec reads it
/// (#1879).
///
/// Template 5.40 carries a JPEG 2000 Part 1 codestream. rust-j2k 0.5 decodes
/// HTJ2K, which 0.4 and earlier refused as unsupported, and fieldglass 0.6.1
/// refused it with them; this keeps that refusal in fieldglass rather than
/// leave it to which codec version is linked. Two things signal HTJ2K:
///
/// - a `CAP` marker (`FF 50`) in the main header whose `Pcap` sets the Part 15
///   bit, which 15444-15 requires of every HTJ2K codestream;
/// - a COD (`FF 52`) or COC (`FF 53`), in the main header or in a tile-part
///   header, whose code-block style sets bit 6 ([`CODE_BLOCK_STYLE_HT`]). The
///   style is what the codec decodes by, so a codestream that omits `CAP` is
///   caught by this.
///
/// A COD's style is at offset 8 of its body: `Scod`, `SGcod` (4), then
/// `SPcod`'s decomposition levels and two code-block exponents (A.6.1). A
/// COC's follows `Ccoc` (one byte, two from 257 components) and `Scoc`, then
/// the same three (A.6.2).
///
/// Every tile-part header the bytes hold is read, by `Psot` from each `SOT`
/// (A.4.2), since a tile-part COD or COC sets the style for its own tile. The
/// walk stops, refusing nothing, where the bytes end, a segment does not
/// frame, or a tile-part runs to the end (`Psot` 0): what it did not read is
/// either not there to decode or the codec's to refuse as damaged. The `Err`
/// is the refusal's text; each decoder files it as it files the codec's own
/// refusals.
fn check_not_htj2k(codestream: &[u8]) -> Result<(), String> {
    let refuse = |what: &str, header: &str| {
        Err(format!(
            "JPEG 2000 packing: {what} in the {header} signals an HTJ2K (ISO/IEC 15444-15) \
             codestream, and template 5.40 carries a JPEG 2000 Part 1 codestream"
        ))
    };
    let Some(&[c0, c1]) = codestream.get(40..42) else {
        return Ok(());
    };
    // Where the code-block style sits in a COD's or COC's body.
    let style_at = |marker: u16| match marker {
        0xFF52 => Some((8, "COD's code-block style")),
        0xFF53 if u16::from_be_bytes([c0, c1]) >= 257 => Some((6, "COC's code-block style")),
        0xFF53 => Some((5, "COC's code-block style")),
        _ => None,
    };
    let sets_ht = |marker: u16, body: &[u8]| {
        style_at(marker)
            .filter(|&(at, _)| body.get(at).is_some_and(|s| s & CODE_BLOCK_STYLE_HT != 0))
            .map(|(_, what)| what)
    };

    // SOC (2), then segments of `marker (2) | Lseg (2) | body (Lseg - 2)`, up
    // to the first SOT.
    let mut at = 2usize;
    loop {
        let Some((marker, body, end)) = marker_segment(codestream, at) else {
            return Ok(());
        };
        if marker == 0xFF90 {
            break;
        }
        if marker == 0xFF50
            && let Some(&[p0, p1, p2, p3]) = body.get(..4)
            && u32::from_be_bytes([p0, p1, p2, p3]) & PCAP_PART15 != 0
        {
            return refuse("the CAP marker", "main header");
        }
        if let Some(what) = sets_ht(marker, body) {
            return refuse(what, "main header");
        }
        at = end;
    }

    // Each tile-part: SOT (`Isot` (2), `Psot` (4), `TPsot`, `TNsot`, A.4.2),
    // its header's segments up to SOD, and the next SOT `Psot` bytes on from
    // this one.
    while let Some((0xFF90, sot, mut seg)) = marker_segment(codestream, at) {
        let Some(&[i0, i1, p0, p1, p2, p3]) = sot.get(..6) else {
            return Ok(());
        };
        let tile = u16::from_be_bytes([i0, i1]);
        while codestream.get(seg..seg + 2) != Some(&[0xFF, 0x93]) {
            let Some((marker, body, end)) = marker_segment(codestream, seg) else {
                return Ok(());
            };
            if let Some(what) = sets_ht(marker, body) {
                return refuse(what, &format!("header of a tile-part of tile {tile}"));
            }
            seg = end;
        }
        // `Psot` 0 runs to the end of the codestream, and one that does not
        // reach past its own header is the codec's to refuse.
        match at.checked_add(u32::from_be_bytes([p0, p1, p2, p3]) as usize) {
            Some(next) if next > seg => at = next,
            _ => return Ok(()),
        }
    }
    Ok(())
}

/// The marker segment at `at`: its marker, its body, and where the next one
/// starts. `None` when the bytes end before it does, or its `Lseg` is under 2.
fn marker_segment(codestream: &[u8], at: usize) -> Option<(u16, &[u8], usize)> {
    let &[m0, m1, l0, l1] = codestream.get(at..at.checked_add(4)?)? else {
        return None;
    };
    let len = usize::from(u16::from_be_bytes([l0, l1]));
    let end = (at + 2).checked_add(len).filter(|_| len >= 2)?;
    Some((
        u16::from_be_bytes([m0, m1]),
        codestream.get(at + 4..end)?,
        end,
    ))
}

/// The most samples a JPEG 2000 decode in this reader may hold: 2^28, 1 GiB as
/// the codec's `i32` samples (#1879).
///
/// rust-j2k 0.4 refused a larger image by default. 0.5 raised its default to
/// 2^29, and 0.6 to the larger of 2^29 and 8 samples per byte of input, so
/// the reader holds SIZ to this bound itself before every decode, and a 5.40
/// field takes no more memory than it did. On a whole message the component
/// is also held to the §3 grid, under `MAX_FIELD_POINTS`, but the codec counts
/// the image area too, and a sub-sampled component leaves the area unbounded
/// by the grid: a 4000 × 4000 grid whose SIZ states 20000 × 20000 at
/// `XRsiz = YRsiz = 5` asks for 4 × 10^8 samples, over this limit and under
/// rust-j2k's. A prefix is probed before its level is chosen, so there SIZ
/// meets no grid at all.
const J2K_SAMPLE_LIMIT: u64 = 1 << 28;

/// Refuse a codestream whose SIZ asks a decode at `siz`'s resolution reduction
/// for more than [`J2K_SAMPLE_LIMIT`] samples, counted as the codec counts
/// them: the image area, then the components' own extents. [`check_siz_kind`]
/// runs first, so there is one component and its extent is `siz`'s. The `Err`
/// is the refusal's text; each decoder files it as it filed the codec's.
fn check_sample_limit(siz: &SizImage, reduction: u8) -> Result<(), String> {
    let samples = siz.area.max(siz.width.saturating_mul(siz.height));
    if samples > J2K_SAMPLE_LIMIT {
        return Err(format!(
            "JPEG 2000 packing: codestream's SIZ asks for {samples} samples at resolution \
             reduction {reduction}, over the JPEG 2000 sample limit of {J2K_SAMPLE_LIMIT}"
        ));
    }
    Ok(())
}

/// Read the SIZ marker segment at the head of `codestream`, sizing component 0
/// at `reduction` discarded resolution levels.
///
/// ISO/IEC 15444-1 A.5.1 puts SIZ immediately after SOC, so its fields sit at
/// fixed offsets: `Xsiz` at 8, `Ysiz` 12, `XOsiz` 16, `YOsiz` 20, `Csiz` 40,
/// then component 0's `Ssiz`, `XRsiz`, `YRsiz` at 42, 43, 44. Component 0's
/// extent is `ceil(ceil(Xsiz / XRsiz) / 2^r) − ceil(ceil(XOsiz / XRsiz) / 2^r)`
/// (B.2 and B.5, bounds rounded before the difference), the rule `rust_j2k`
/// sizes its output by. A shift past 32 levels changes nothing for 32-bit
/// bounds, so it is clamped there.
///
/// `None` when the codestream does not open with a well-formed SOC and SIZ;
/// the decoder then refuses it with its own, more specific error, at no cost
/// beyond parsing those bytes.
fn read_siz(codestream: &[u8], reduction: u8) -> Option<SizImage> {
    let head = codestream.get(..45)?;
    if head[0..4] != [0xFF, 0x4F, 0xFF, 0x51] {
        return None;
    }
    let word = |at: usize| {
        u64::from(u32::from_be_bytes([
            head[at],
            head[at + 1],
            head[at + 2],
            head[at + 3],
        ]))
    };
    let (x_size, y_size, x_offset, y_offset) = (word(8), word(12), word(16), word(20));
    let (x_sampling, y_sampling) = (u64::from(head[43]), u64::from(head[44]));
    if x_offset >= x_size || y_offset >= y_size || x_sampling == 0 || y_sampling == 0 {
        return None;
    }
    let scale = 1u64 << reduction.min(32);
    let extent = |size: u64, offset: u64, sampling: u64| {
        size.div_ceil(sampling).div_ceil(scale) - offset.div_ceil(sampling).div_ceil(scale)
    };
    Some(SizImage {
        components: u16::from_be_bytes([head[40], head[41]]),
        signed: head[42] & 0x80 != 0,
        origin: (x_offset, y_offset),
        width: extent(x_size, x_offset, x_sampling),
        height: extent(y_size, y_offset, y_sampling),
        area: extent(x_size, x_offset, 1).saturating_mul(extent(y_size, y_offset, 1)),
    })
}

/// The number of wavelet decomposition levels component 0 carries, read from
/// the main header's COD, or COC for component 0 where one overrides it
/// (ISO/IEC 15444-1 A.6.1 and A.6.2, Tables A-12 to A-15). A codestream of `NL`
/// levels has `NL + 1` resolutions, and `rust_j2k` refuses a reduction of more
/// than `NL` as `InvalidOptions`.
///
/// This is how a reduction past the main header's pyramid is told from one a
/// tile-part COD or COC refuses, which the codec reports the same way, so the
/// level refusal stays the one the reader documents (#1182). It reads the two
/// markers itself, walking marker segments from SIZ to the first tile part and
/// reading nothing it does not need.
///
/// `None` when the main header has no readable COD. A tile-part header can
/// override the count for its own tile (a tile COD or COC); this does not read
/// those, so a codestream that does is told apart on its main header's word.
fn read_decomposition_levels(codestream: &[u8]) -> Option<u8> {
    let components = u16::from_be_bytes([*codestream.get(40)?, *codestream.get(41)?]);
    // SOC (2), then segments of `marker (2) | Lseg (2) | body (Lseg - 2)`.
    let mut at = 2usize;
    let (mut cod, mut coc) = (None, None);
    while let Some(head) = codestream.get(at..at + 4) {
        let marker = u16::from_be_bytes([head[0], head[1]]);
        // The first tile part (SOT) or its data (SOD) ends the main header.
        if marker == 0xFF90 || marker == 0xFF93 {
            break;
        }
        let len = usize::from(u16::from_be_bytes([head[2], head[3]]));
        let body = codestream.get(at + 4..(at + 2).checked_add(len)?)?;
        match marker {
            // Scod (1), SGcod (4), then SPcod: NL first.
            0xFF52 => cod = body.get(5).copied(),
            // Ccoc (1 byte, or 2 from 257 components), Scoc (1), SPcoc: NL first.
            0xFF53 => {
                let (component, rest) = if components < 257 {
                    (u16::from(*body.first()?), body.get(1..)?)
                } else {
                    (
                        u16::from_be_bytes([*body.first()?, *body.get(1)?]),
                        body.get(2..)?,
                    )
                };
                if component == 0 {
                    coc = rest.get(1).copied();
                }
            }
            _ => {}
        }
        at = (at + 2).checked_add(len)?;
    }
    // COC outranks COD for its component (A.6.2).
    coc.or(cod)
}

/// A `rust_j2k` error as the reader's, with `detail` as its text, the same at
/// every level (#1061).
///
/// The codec's `Unsupported` is a valid feature it does not decode (an
/// unsigned 32-bit component, which ISO/IEC 15444-1 allows up to 38 bits, or
/// a tile COD with a wavelet per component), and its `Limit` is a resource
/// guard a valid file may pass. Both are
/// [`FieldglassError::UnsupportedSection`]. Every other error is a codestream
/// that is broken: [`FieldglassError::Parse`]. The reader's own checks of
/// what 5.40 carries (SOC, HTJ2K, one unsigned component) are `Parse` and
/// are made before the codec runs.
fn j2k_codec_error(detail: String, e: &rust_j2k::Error) -> FieldglassError {
    match e {
        rust_j2k::Error::Unsupported(_) | rust_j2k::Error::Limit(_) => {
            FieldglassError::UnsupportedSection(detail)
        }
        _ => FieldglassError::Parse(detail),
    }
}

/// Refuse a codestream that is not one unsigned scalar grid. The same two
/// rules each decoder applies to the decoded image, applied to SIZ so a
/// codestream that breaks them is refused before it is decoded.
///
/// Both are [`FieldglassError::Parse`]: template 5.40 codes the packed
/// integers `X` of one field, which are unsigned, so such a codestream is not
/// one a valid message holds, at any level (#1061, #1082).
fn check_siz_kind(siz: &SizImage) -> Result<(), FieldglassError> {
    if siz.components != 1 {
        return Err(FieldglassError::Parse(format!(
            "JPEG 2000 packing: codestream holds {} components but grid_jpeg is single-component",
            siz.components
        )));
    }
    if siz.signed {
        return Err(signed_component());
    }
    Ok(())
}

/// The refusal of a signed JPEG 2000 component, which is damage (#1082): a
/// 5.40 sample is `X`, an unsigned offset from `R`, and eccodes asserts the
/// component unsigned (`grib_openjpeg_encoding.cc`) rather than read one.
fn signed_component() -> FieldglassError {
    FieldglassError::Parse(
        "JPEG 2000 packing: the component is signed, but a grid_jpeg sample is an \
         unsigned offset from the reference value"
            .into(),
    )
}

/// Decode JPEG 2000 packing (template 5.40). §7 carries a JPEG 2000 codestream
/// (ISO/IEC 15444-1 Annex A, no JP2 boxes) whose decoded single-component
/// samples are the packed integers `X`; after decompression the value transform
/// is the simple-packing formula `value = (R + X · 2^E) · 10^-D`, identical to
/// PNG (5.41) / CCSDS (5.42).
///
/// The codec is the pure-Rust [`rust_j2k`] crate (no C dependency, so the
/// six-target `.vsix` cross-compile is preserved); see ADR-0001. A decoder
/// error is an error, never a panic, so an untrusted file degrades gracefully
/// (the message is reported undecodable). A codestream past one of the
/// codec's resource limits, or the reader's sample limit, is
/// [`FieldglassError::UnsupportedSection`]: the file may be valid. Anything
/// else, a §7 that is not a Part 1 codestream of one unsigned component or a
/// codestream that is malformed, is [`FieldglassError::Parse`] (#1061).
///
/// `rust_j2k` returns samples already DC-level-shifted into the unsigned range
/// `[0, 2^bits-1]`, matching eccodes' `grid_jpeg`, which reads them as unsigned
/// offsets from `R`. The reversible 5/3 (lossless) and irreversible 9/7 (lossy)
/// wavelet paths are selected by the codestream itself, so the decode does not
/// branch on the template's `type_of_compression_used`.
fn decode_jpeg2000_packing(
    ds_payload: &[u8],
    t: &Jpeg2000PackingTemplate,
    bitmap: Option<&[bool]>,
    expected_count: usize,
) -> Result<Vec<Option<f64>>, FieldglassError> {
    let present_count = check_bitmap_present_count(bitmap, expected_count)?;

    let scaling = packing_scaling(
        t.reference_value,
        t.binary_scale_factor,
        t.decimal_scale_factor,
    );

    // Constant field: bitsPerValue == 0 means §7 is empty and every present
    // point equals the reference value verbatim, matching eccodes' `grid_jpeg`
    // unpack (which returns `R` directly, without the 10^-D factor).
    if t.bits_per_value == 0 {
        return Ok(materialize_constant(
            scaling.reference,
            bitmap,
            expected_count,
        ));
    }
    if t.bits_per_value > 32 {
        return Err(FieldglassError::packed_width(
            "JPEG 2000 packing: bits_per_value",
            t.bits_per_value.into(),
        ));
    }

    // A JP2 file would go around the SIZ check below (#1801). It is not the
    // codestream template 5.40 carries, so it is damage, as on the reduced
    // path (#1061).
    check_starts_with_soc(ds_payload).map_err(FieldglassError::Parse)?;
    // The codec's `Unsupported` before rust-j2k 0.5, and still refused
    // (#1879). Template 5.40 carries a Part 1 codestream, and HTJ2K is Part
    // 15, so this too is not a codestream a valid message holds.
    check_not_htj2k(ds_payload).map_err(FieldglassError::Parse)?;

    // Hold the image SIZ states to the field before decoding any of it (#848).
    // The same count the decoded samples are held to below, and for the same
    // reasons; that check stays as the decoder's own word on what it produced.
    if let Some(siz) = read_siz(ds_payload, 0) {
        check_siz_kind(&siz)?;
        let samples = siz.width.saturating_mul(siz.height);
        if samples != present_count as u64 {
            return Err(FieldglassError::Parse(format!(
                "JPEG 2000 packing: codestream's SIZ states a {}×{} image ({}) \
                 but {} {} required",
                siz.width,
                siz.height,
                counted(samples, "sample"),
                counted(present_count, "value"),
                if present_count == 1 { "is" } else { "are" }
            ))
            .citing(&crate::rules::DATA_VALUES));
        }
        check_sample_limit(&siz, 0).map_err(FieldglassError::UnsupportedSection)?;
    }

    // `rust_j2k` sizes its image from SIZ before it reads any tile data, and
    // offers no way to bound that by the codestream's length. The SIZ check
    // above holds it to the present count, under the field cap (#1001), and so
    // under the reader's sample limit, which rust-j2k's default no longer is
    // (#1879).
    let image = rust_j2k::decode(ds_payload)
        .map_err(|e| j2k_codec_error(format!("JPEG 2000 packing: decode failed: {e}"), &e))?;

    // `grid_jpeg` stores one scalar grid, so the codestream carries exactly one
    // component. A multi-component codestream is a different kind of image
    // (color, say); silently reading the first plane would misreport it as the
    // field, so reject it rather than guess which plane was meant.
    if image.components.len() != 1 {
        return Err(FieldglassError::Parse(format!(
            "JPEG 2000 packing: codestream holds {} components but grid_jpeg is single-component",
            image.components.len()
        )));
    }
    let component = image.component(0).expect("length checked to be 1");

    // Operational `grid_jpeg` always stores an unsigned component, and eccodes
    // reads the samples as unsigned offsets from `R`. A signed component would
    // make `rust_j2k` return negative samples, which the unsigned-offset
    // transform below would silently misread — so reject it rather than guess.
    if component.signed {
        return Err(signed_component());
    }

    // The codestream must hold exactly one sample per present point; a mismatch
    // means the §7 geometry disagrees with the field, which we reject rather
    // than misread.
    //
    // A *count*, deliberately, where the reduced path beneath checks width and
    // height. Two reasons, and they are the reason the two differ rather than an
    // oversight: with a §6 bitmap the codestream carries only the present points
    // and its image is not the grid at all, so there is no `ni × nj` to compare
    // against; and eccodes' own `grid_jpeg` unpack reads `width · height`
    // samples in raster order without consulting `Ni`, so a shape check here
    // would refuse a file eccodes decodes, on a published crate, with no fixture
    // to say which of us is right. The reduced path can be stricter because it
    // *derives the raster's geometry* from the shape rather than pouring samples
    // into one the caller already has.
    if component.samples.len() != present_count {
        return Err(FieldglassError::Parse(format!(
            "JPEG 2000 packing: codestream holds {} but {} {} required",
            counted(component.samples.len(), "sample"),
            counted(present_count, "value"),
            if present_count == 1 { "is" } else { "are" }
        ))
        .citing(&crate::rules::DATA_VALUES));
    }

    // Samples are non-negative unsigned offsets `X` (the encoder stores an
    // unsigned component, and `rust_j2k` level-shifts unsigned components back
    // into `[0, 2^bits-1]`). Read them as such, mirroring eccodes.
    // The codestream decode above ran to its end; a cancel during it stops
    // here.
    fieldglass_core::cancel::check()?;
    let mut decoded = Vec::with_capacity(present_count);
    // Checked once a block of `STRIDE` values, outside the per-value loop.
    for block in component.samples.chunks(fieldglass_core::cancel::STRIDE) {
        fieldglass_core::cancel::check()?;
        decoded.extend(block.iter().map(|&x| scaling.apply(x as f64)));
    }

    interleave_with_bitmap(decoded, bitmap, expected_count)
}

/// Decode JPEG 2000 packing (template 5.40) at level `reduction` of the
/// codestream's own wavelet pyramid: an `expected_ni × expected_nj` raster of
/// the field's low-pass, which is `2^reduction` times coarser on each axis than
/// the message (#463).
///
/// Not a resample of [`decode_jpeg2000_packing`]'s output — the coefficients
/// for the discarded levels are never entropy-decoded, which is where the time
/// goes. `rust_j2k` refuses a reduction that would consume a component's whole
/// pyramid, and that refusal is surfaced rather than clamped: a caller asking
/// for a level the codestream does not carry has asked for a field that does
/// not exist.
///
/// **Errors.** [`FieldglassError::UnsupportedSection`] for a level this
/// codestream has no resolution for, which a lower level would serve: a
/// `reduction` above the decomposition levels its COD states, or a SIZ image
/// origin that is not zero above `reduction` 0 (a reduced level of such an
/// image is not the coarse raster of the full field, and reduction 0 decodes
/// it). [`FieldglassError::UnsupportedSection`] too for a valid codestream no
/// level decodes here, as at reduction 0 (#1061): a feature the codec does
/// not decode (its `Unsupported`), and a codestream past the codec's resource
/// guards (`Limit`) or the reader's sample limit. A codestream that is
/// broken, or is not the single unsigned component `grid_jpeg` writes, or
/// does not match the §3 grid, is [`FieldglassError::Parse`]: no level would
/// decode it (#1082).
///
/// The caller ([`crate::Grib2Reader::decode_message_raster_with`]) owns every
/// precondition this relies on — no bitmap, a regular raster, plain scan order
/// — so the only checks here are the ones about the codestream itself. The
/// expected dimensions come from the §3 grid, not from the codestream, so a
/// codestream disagreeing with the section is refused rather than reshaped.
pub(crate) fn decode_jpeg2000_reduced(
    ds_payload: &[u8],
    t: &Jpeg2000PackingTemplate,
    reduction: u8,
    expected_ni: u32,
    expected_nj: u32,
) -> Result<Vec<Option<f64>>, FieldglassError> {
    decode_jpeg2000_level(ds_payload, t, reduction, expected_ni, expected_nj, true)
}

/// The level of a 5.40 codestream that a **prefix** of §7 can serve, for a
/// caller that asked for `requested` (#1785).
///
/// `requested` when the bytes hold every packet of that level, and otherwise
/// the finest level they do hold in full, which is coarser. The answer is the
/// codec's own count: a decode with `strict` off at the deepest level reads
/// every packet header the prefix carries and reports the smallest reduction
/// at which nothing is missing ([`rust_j2k::DecodeReport::complete_reduction`]).
/// That decode is the cheap one, since it entropy-decodes only the coarsest
/// resolution.
///
/// A `requested` level past the pyramid is handed back unchanged, so that the
/// decode at it refuses it exactly as [`decode_jpeg2000_reduced`] does for a
/// whole message.
///
/// **Errors.** [`FieldglassError::UnsupportedSection`] when the prefix serves
/// no level yet: it ends inside the codestream's main header, or before every
/// packet of the coarsest resolution. More bytes are the answer to both.
/// [`FieldglassError::Parse`] for a §7 that does not start with a codestream,
/// an HTJ2K one, one whose main header or coarsest level the codec refuses as
/// damaged, or one whose SIZ is not one unsigned component, as the reduced
/// path does. A feature the codec does not decode, or a codestream past its
/// resource guards or the reader's sample limit, is
/// [`FieldglassError::UnsupportedSection`], as at every level (#1061).
pub(crate) fn jpeg2000_prefix_level(
    ds_prefix: &[u8],
    t: &Jpeg2000PackingTemplate,
    requested: u8,
) -> Result<u8, FieldglassError> {
    // A constant field carries no codestream, and every level of it is `R`.
    if t.bits_per_value == 0 {
        return Ok(requested);
    }
    let too_short = |what: &str| {
        FieldglassError::UnsupportedSection(format!(
            "JPEG 2000 packing: the {counted_a} of §7 present {what}, so no resolution can be \
             decoded from {them} yet",
            counted_a = counted(ds_prefix.len(), "byte"),
            them = if ds_prefix.len() == 1 { "it" } else { "them" }
        ))
    };
    if ds_prefix.len() < 2 {
        // Of the three, only this one can be said of 1 byte.
        let reach = if ds_prefix.len() == 1 {
            "does not reach"
        } else {
            "do not reach"
        };
        return Err(too_short(&format!("{reach} the codestream's SOC marker")));
    }
    check_starts_with_soc(ds_prefix).map_err(FieldglassError::Parse)?;
    check_not_htj2k(ds_prefix).map_err(FieldglassError::Parse)?;
    // rust-j2k 0.5 tells a main header the bytes have not reached yet from a
    // damaged one, which no more bytes will mend.
    let header = rust_j2k::read_header(ds_prefix).map_err(|e| match e {
        rust_j2k::Error::Incomplete(_) => too_short("end inside the codestream's main header"),
        other => j2k_codec_error(
            format!(
                "JPEG 2000 packing: the partial codestream's main header does not read: {other}"
            ),
            &other,
        ),
    })?;
    if requested > header.max_reduction {
        return Ok(requested);
    }
    // The probe decodes the coarsest level before the §3 grid is held to SIZ,
    // so the codestream is held to the reader's sample limit here (#1879), and
    // to the one unsigned component every level needs.
    if let Some(siz) = read_siz(ds_prefix, header.max_reduction) {
        check_siz_kind(&siz)?;
        check_sample_limit(&siz, header.max_reduction)
            .map_err(FieldglassError::UnsupportedSection)?;
    }
    let options = rust_j2k::DecodeOptions::default()
        .with_strict(false)
        .with_resolution_reduction(header.max_reduction);
    let probe = rust_j2k::decode_with(ds_prefix, &options).map_err(|e| {
        j2k_codec_error(
            format!("JPEG 2000 packing: the partial codestream does not decode: {e}"),
            &e,
        )
    })?;
    match probe.report.complete_reduction {
        Some(complete) => Ok(requested.max(complete)),
        None => Err(too_short(&format!(
            "do not hold every packet of the coarsest resolution, reduction {}",
            header.max_reduction
        ))),
    }
}

/// [`decode_jpeg2000_reduced`], and with `strict` off its decode of a prefix
/// of §7 at a level [`jpeg2000_prefix_level`] chose (#1785).
///
/// Not strict, the codec decodes what the bytes hold. The level was chosen so
/// that they hold all of it, and that is checked again here on the codec's own
/// report: samples from a level with a packet missing would be a different
/// picture under the same reduction, so they are refused rather than drawn.
pub(crate) fn decode_jpeg2000_level(
    ds_payload: &[u8],
    t: &Jpeg2000PackingTemplate,
    reduction: u8,
    expected_ni: u32,
    expected_nj: u32,
    strict: bool,
) -> Result<Vec<Option<f64>>, FieldglassError> {
    // The caller derived these from `ni`/`nj`, both of which it has already
    // multiplied under `MAX_GRID_POINTS`, so this product is smaller than one
    // that fits — but this is a separate `pub(crate)` entry point and its only
    // protection would be that sentence, so it checks. `usize` is 32 bits on
    // `wasm32`.
    let expected_count = (expected_ni as usize)
        .checked_mul(expected_nj as usize)
        .ok_or_else(|| {
            FieldglassError::Parse(format!(
                "JPEG 2000 packing: reduced raster {expected_ni}×{expected_nj} overflows usize"
            ))
        })?;

    let scaling = packing_scaling(
        t.reference_value,
        t.binary_scale_factor,
        t.decimal_scale_factor,
    );

    // A constant field carries no codestream at all, at any resolution: every
    // point is the reference value, so the coarse raster is too. The value is
    // `R` verbatim, matching the full-resolution path above and eccodes.
    if t.bits_per_value == 0 {
        return Ok(materialize_constant(
            scaling.reference,
            None,
            expected_count,
        ));
    }
    if t.bits_per_value > 32 {
        return Err(FieldglassError::packed_width(
            "JPEG 2000 packing: bits_per_value",
            t.bits_per_value.into(),
        ));
    }

    // Not a codestream at any level, so a decode failure (#1801), as is HTJ2K,
    // which every level refuses (#1879).
    check_starts_with_soc(ds_payload).map_err(FieldglassError::Parse)?;
    check_not_htj2k(ds_payload).map_err(FieldglassError::Parse)?;

    // The shape SIZ states at this level must be the shape the §3 grid reduces
    // to, checked before anything is decoded (#848): a 1 × 1 grid's codestream
    // can state 8192 × 8192. Same rounding as the decoded-shape check below,
    // which stays as the decoder's own word.
    if let Some(siz) = read_siz(ds_payload, reduction) {
        // A codestream that is not one `grid_jpeg` writes fails at every
        // resolution, so it is a decode failure here and not a refusal: see the
        // note on errors above.
        check_siz_kind(&siz)?;
        // A non-zero origin makes a reduced level ceil(x1 / 2^r) - ceil(x0 / 2^r),
        // which is not the coarse raster of the full field: some origins give a
        // different width, others the same width over the odd columns. The
        // full-resolution decode is unaffected, so a lower level serves (#1182).
        if reduction > 0 && siz.origin != (0, 0) {
            return Err(FieldglassError::UnsupportedSection(format!(
                "JPEG 2000 packing: codestream's image origin is {}, {} and has no coarse \
                 raster at resolution reduction {reduction}",
                siz.origin.0, siz.origin.1
            )));
        }
        if siz.width != u64::from(expected_ni) || siz.height != u64::from(expected_nj) {
            return Err(FieldglassError::Parse(format!(
                "JPEG 2000 packing: codestream's SIZ gives a {}×{} image at resolution \
                 reduction {reduction}, but the §3 grid reduces to {expected_ni}×{expected_nj}",
                siz.width, siz.height
            )));
        }
        // Past the limit at this level is a valid codestream too large to
        // read here, as at reduction 0 (#1061).
        check_sample_limit(&siz, reduction).map_err(FieldglassError::UnsupportedSection)?;
    }

    let image = rust_j2k::decode_with(
        ds_payload,
        &rust_j2k::DecodeOptions::default()
            .with_resolution_reduction(reduction)
            .with_strict(strict),
    )
    .map_err(|e| {
        let detail =
            format!("JPEG 2000 packing: decode at resolution reduction {reduction} failed: {e}");
        // The codec refuses a reduction past a component's decomposition levels
        // as `InvalidOptions` (it was `Unsupported` before rust-j2k 0.4, #1801),
        // which is "not at this level" only when the main header's COD says
        // the pyramid stops short of it (#1182). Its `Unsupported` and `Limit`
        // are a valid codestream this build does not read, the same at every
        // level (#1061), and the rest is broken.
        match e {
            rust_j2k::Error::InvalidOptions(_)
                if read_decomposition_levels(ds_payload).is_some_and(|nl| reduction > nl) =>
            {
                FieldglassError::UnsupportedSection(detail)
            }
            other => j2k_codec_error(detail, &other),
        }
    })?;

    // A strict decode's report is always complete, so this reads only a
    // decode of a prefix.
    if !image.report.is_complete() {
        return Err(FieldglassError::Parse(format!(
            "JPEG 2000 packing: the partial codestream is not complete at resolution \
             reduction {reduction}"
        )));
    }
    if image.components.len() != 1 {
        return Err(FieldglassError::Parse(format!(
            "JPEG 2000 packing: codestream holds {} components but grid_jpeg is single-component",
            image.components.len()
        )));
    }
    let component = image.component(0).expect("length checked to be 1");
    if component.signed {
        return Err(signed_component());
    }

    // The pyramid level must be the shape the §3 grid says it is: this catches
    // a codestream that is not the raster at all — transposed, or sized to some
    // other field — before its samples are read row-major into one.
    //
    // A non-zero image origin would pass this when the widths happen to agree
    // (`x0 = 1, x1 = 453` gives 226 at `r = 1`, over the *odd* columns), so the
    // SIZ origin is refused above, before the decode, above reduction 0.
    if component.width != expected_ni || component.height != expected_nj {
        return Err(FieldglassError::Parse(format!(
            "JPEG 2000 packing: resolution reduction {reduction} gives a {}×{} image, but the \
             §3 grid reduces to {expected_ni}×{expected_nj}",
            component.width, component.height
        )));
    }
    if component.samples.len() != expected_count {
        return Err(FieldglassError::Parse(format!(
            "JPEG 2000 packing: reduced codestream holds {} but {} {} required",
            counted(component.samples.len(), "sample"),
            counted(expected_count, "value"),
            if expected_count == 1 { "is" } else { "are" }
        ))
        .citing(&crate::rules::DATA_VALUES));
    }

    // The same unsigned-offset transform the full-resolution path applies. The
    // wavelet low-pass is not an integer sample of the field, so these are
    // averages the message never stored — which is why the raster they build is
    // display-only.
    Ok(component
        .samples
        .iter()
        .map(|&x| Some(scaling.apply(x as f64)))
        .collect())
}

/// Decode run-length packing (template 5.200). §7 is a stream of
/// `bits_per_value`-wide MSB-first codes. A code `v <= max_level_value` opens
/// a run of level `v` (level `0` = missing); any immediately following codes
/// greater than `max_level_value` are base-`range` run-length digits
/// (least-significant first) that extend that run, where
/// `range = 2^bits_per_value - 1 - max_level_value`. A level `v >= 1` resolves
/// through the level-value table to `level_values[v - 1] · 10^-D`; level `0`
/// and bitmap-masked points come back as `None` — the same missing seam every
/// other decoder uses. There is no `R`/`E` transform.
///
/// This mirrors eccodes' `DataRunLengthPacking::unpack_double`, including its
/// treatment of a zero max level or an empty code stream as a wholly-missing
/// field.
fn decode_run_length_packing(
    ds_payload: &[u8],
    t: &RunLengthPackingTemplate,
    bitmap: Option<&[bool]>,
    expected_count: usize,
) -> Result<Vec<Option<f64>>, FieldglassError> {
    let present_count = check_bitmap_present_count(bitmap, expected_count)?;

    let bits = t.bits_per_value;
    // A zero max level, or a §7 with no whole code in it, is a wholly-missing
    // field. eccodes short-circuits both of these *before* validating the
    // template, so a degenerate template (bad range / level count / bit width)
    // with an empty code stream still decodes to all-missing rather than
    // erroring — we match that ordering. The `bits == 0` guard comes first so
    // the code-count division below can't divide by zero.
    if bits == 0 || t.max_level_value == 0 {
        return Ok(vec![None; expected_count]);
    }
    let num_codes = (ds_payload.len() * 8) / bits as usize;
    if num_codes == 0 {
        return Ok(vec![None; expected_count]);
    }

    // From here the stream carries at least one code, so the template must be
    // valid. These checks only run in that case, mirroring eccodes.
    if bits > 32 {
        return Err(FieldglassError::packed_width(
            "run-length packing: bits_per_value",
            bits.into(),
        ));
    }
    if t.max_level_value > t.number_of_level_values {
        return Err(FieldglassError::Parse(format!(
            "run-length packing: max_level_value {} exceeds number_of_level_values {}",
            t.max_level_value, t.number_of_level_values
        )));
    }

    let max = t.max_level_value as u64;
    // `range` (the base for run-length digits) must be positive, i.e. the
    // largest code `2^bits - 1` must exceed `max_level_value`. eccodes computes
    // this as a signed value and rejects `range <= 0`; guard the `max >= span`
    // case first so the unsigned subtraction below can't underflow.
    let span = (1u64 << bits) - 1;
    if max >= span {
        return Err(FieldglassError::Parse(format!(
            "run-length packing: max_level_value {max} leaves no room for run digits below 2^{bits} - 1 = {span}"
        )));
    }
    let range = span - max;

    // levels[0] = missing; levels[v] = table[v - 1] · 10^-D for v in 1..=MVL.
    let scale = decimal_factor(t.decimal_scale_factor);
    let mut levels: Vec<Option<f64>> = Vec::with_capacity(t.level_values.len() + 1);
    levels.push(None);
    levels.extend(t.level_values.iter().map(|&lv| Some(lv as f64 * scale)));

    let mut reader = BitReader::new(ds_payload);
    let mut codes = Vec::with_capacity(num_codes);
    for start in (0..num_codes).step_by(fieldglass_core::cancel::STRIDE) {
        fieldglass_core::cancel::check()?;
        for _ in start
            ..start
                .saturating_add(fieldglass_core::cancel::STRIDE)
                .min(num_codes)
        {
            codes.push(reader.read_bits(bits)? as u64);
        }
    }

    // Count the runs' points before the output is reserved (#1001). The
    // output is sized by the grid, but the points are in the runs: a §7 of a
    // few codes can state 64 Mi of them or far fewer, and only a stream whose
    // runs cover exactly the present points is handed a buffer for them. The
    // codes are walked twice, once to count and once to fill, so the count
    // stores nothing.
    let mut total = 0usize;
    let mut i = 0;
    while i < codes.len() {
        let (_, run, next) = next_run(&codes, i, max, range)?;
        // A run that takes the total past the present points is refused here,
        // so `total` and every run stay within `present_count`, a `usize`.
        if run > (present_count - total) as u64 {
            return Err(FieldglassError::Parse(format!(
                "run-length packing: decoded run overflows the {}",
                counted(present_count, "expected value")
            ))
            .citing(&crate::rules::DATA_VALUES));
        }
        total += run as usize;
        i = next;
    }
    if total != present_count {
        return Err(FieldglassError::Parse(format!(
            "run-length packing: decoded {} but {present_count} {} expected",
            counted(total, "value"),
            if present_count == 1 { "was" } else { "were" }
        ))
        .citing(&crate::rules::DATA_VALUES));
    }

    let mut decoded: Vec<Option<f64>> = Vec::with_capacity(present_count);
    let mut i = 0;
    let mut runs = 0usize;
    while i < codes.len() {
        fieldglass_core::cancel::check_every(runs)?;
        runs += 1;
        let (v, run, next) = next_run(&codes, i, max, range)?;
        // `v <= max <= number_of_level_values == levels.len() - 1`, so this
        // index is always in range — and bounded by an in-memory length, so it
        // fits `usize` on a 32-bit target too. `get` keeps it total regardless.
        let level = *levels.get(v as usize).ok_or_else(|| {
            FieldglassError::Parse(format!(
                "run-length packing: level index {v} has no table entry"
            ))
        })?;
        // The count above held every run within `present_count`.
        decoded.extend(std::iter::repeat_n(level, run as usize));
        i = next;
    }

    interleave_optional(decoded, bitmap, expected_count)
}

/// The run-length run that opens at code `i`: its level `v`, its length, and
/// the index of the code after it. A code `v <= max` opens the run; the codes
/// above `max` that follow are base-`range` digits of its length past 1,
/// least significant first. Saturating arithmetic keeps a hostile stream from
/// panicking; the caller refuses an over-long run.
fn next_run(
    codes: &[u64],
    mut i: usize,
    max: u64,
    range: u64,
) -> Result<(u64, u64, usize), FieldglassError> {
    let v = codes[i];
    if v > max {
        // A run-length digit with no open run: malformed stream.
        return Err(FieldglassError::Parse(format!(
            "run-length packing: code {v} at position {i} exceeds max_level_value {max} with no open run"
        )));
    }
    i += 1;
    let mut run = 1u64;
    let mut factor = 1u64;
    while i < codes.len() && codes[i] > max {
        run = run.saturating_add(factor.saturating_mul(codes[i] - max - 1));
        factor = factor.saturating_mul(range);
        i += 1;
    }
    Ok((v, run, i))
}

/// Decode second-order (general-extended) packing (templates 5.50001 and
/// 5.50002) — the GRIB1 `grid_second_order` codec carried into GRIB2.
///
/// §5 (the [`SecondOrderPackingTemplate`]) carries the `R` / `E` / `D`
/// transform, the group-descriptor bit widths, the group count, and the
/// spatial-predictor-differencing (SPD) seeds. §7 carries, as three
/// byte-aligned blocks, the per-group widths (`num_groups` @ `width_of_widths`
/// bits), per-group lengths (`num_groups` @ `width_of_lengths` bits), and
/// first-order group reference values (`num_groups` @
/// `width_of_first_order_values` bits), followed by the second-order packed
/// per-point offsets (group `g` contributes `group_lengths[g]` values at
/// `group_widths[g]` bits each, starting on a byte boundary). This matches
/// eccodes' `unsigned_bits` accessors (each rounded up to a whole byte) and
/// `DataG1SecondOrderGeneralExtendedPacking::unpack`, which reads the
/// second-order stream from `byte_offset()`.
///
/// Expansion mirrors the GRIB1 decoder: each point starts at its group's
/// first-order reference plus the packed offset, the `order_of_spd` SPD seeds
/// prime the first slots, and [`apply_spd_inverse`] reconstructs the scaled
/// integers before the `(R + X · 2^E) · 10^-D` transform. Boustrophedonic
/// (alternating-row) ordering — 5.50002 only — is undone after the grid width
/// is known; see [`undo_second_order_boustrophedonic`].
fn decode_second_order(
    ds_payload: &[u8],
    t: &SecondOrderPackingTemplate,
    bitmap: Option<&[bool]>,
    expected_count: usize,
) -> Result<Vec<Option<f64>>, FieldglassError> {
    let present_count = check_bitmap_present_count(bitmap, expected_count)?;

    // Constant field: no groups means §7 carries no data, so every present
    // point is the reference value scaled by 10^-D — the same degenerate
    // convention simple packing uses for bits_per_value == 0.
    if t.num_groups == 0 {
        let constant = packing_scaling(
            t.reference_value,
            t.binary_scale_factor,
            t.decimal_scale_factor,
        )
        .constant();
        return Ok(materialize_constant(constant, bitmap, expected_count));
    }

    // Every bit-width field feeds `BitReader::read_bits`, whose contract tops
    // out at 32 bits; a wider field is not read here (#2155). (widthOfSPD is
    // validated at parse time.)
    for (label, bits) in [
        ("widthOfFirstOrderValues", t.width_of_first_order_values),
        ("widthOfWidths", t.width_of_widths),
        ("widthOfLengths", t.width_of_lengths),
    ] {
        if bits > 32 {
            return Err(FieldglassError::packed_width(
                &format!("second-order packing: {label}"),
                bits.into(),
            ));
        }
    }

    let order_of_spd = t.order_of_spd as usize;
    let num_groups = t.num_groups as usize;
    // Every group covers at least one point, so NG can't legitimately exceed
    // the present-point count — this bounds the per-group allocations below.
    if num_groups > present_count {
        return Err(FieldglassError::Parse(format!(
            "second-order packing declares {} but only {} {} present",
            counted(num_groups, "group"),
            counted(present_count, "value"),
            if present_count == 1 { "is" } else { "are" }
        )));
    }
    if t.spd_seeds.len() != order_of_spd {
        return Err(FieldglassError::Parse(format!(
            "second-order packing: {} SPD seeds for orderOfSPD={order_of_spd}",
            t.spd_seeds.len()
        )));
    }

    check_second_order_groups(ds_payload, t, present_count)?;

    // §7 blocks are byte-aligned, so realign after each — eccodes' `unsigned_bits`
    // accessors round every block up to a whole byte, and the second-order data
    // starts on a byte boundary.
    let mut reader = BitReader::new(ds_payload);

    // Block 1: group widths, each checked against the 32-bit ceiling as it is
    // read, so a width_of_widths > 8 can't silently truncate a stored value.
    let group_widths = read_group_widths(&mut reader, num_groups, t.width_of_widths)?;
    reader.align_to_byte();

    // Block 2: group lengths.
    let mut group_lengths: Vec<u32> = Vec::with_capacity(num_groups);
    for start in (0..num_groups).step_by(fieldglass_core::cancel::STRIDE) {
        fieldglass_core::cancel::check()?;
        for _ in start
            ..start
                .saturating_add(fieldglass_core::cancel::STRIDE)
                .min(num_groups)
        {
            group_lengths.push(reader.read_bits(t.width_of_lengths)?);
        }
    }
    reader.align_to_byte();

    // Block 3: first-order (group reference) values.
    let mut first_order: Vec<u32> = Vec::with_capacity(num_groups);
    for _ in 0..num_groups {
        first_order.push(reader.read_bits(t.width_of_first_order_values)?);
    }
    reader.align_to_byte();

    // The group lengths plus the SPD seeds must reconstruct exactly the present
    // points; validate before allocating so a malformed length can't drive a
    // huge allocation.
    let mut total_second = 0usize;
    for &gl in &group_lengths {
        total_second = total_second.checked_add(gl as usize).ok_or_else(|| {
            FieldglassError::Parse("second-order packing: group lengths sum overflows usize".into())
        })?;
    }
    let total_decoded = total_second.checked_add(order_of_spd).ok_or_else(|| {
        FieldglassError::Parse("second-order packing: decoded count overflows usize".into())
    })?;
    if total_decoded != present_count {
        return Err(FieldglassError::Parse(format!(
            "second-order packing: group lengths + SPD reconstruct {} but {present_count} {} required",
            counted(total_decoded, "value"),
            if present_count == 1 { "is" } else { "are" }
        )).citing(&crate::rules::DATA_VALUES));
    }

    // Block 4: second-order packed offsets, group by group, after the SPD
    // seeds: each group's points are its first-order reference plus the
    // packed offset. `expand_groups_into` appends exactly the sum of the group
    // lengths (proved), so `x` ends up `total_decoded` long.
    let mut x: Vec<i64> = Vec::with_capacity(total_decoded);
    x.extend_from_slice(&t.spd_seeds);
    expand_groups_into(
        &mut reader,
        &group_widths,
        &group_lengths,
        &first_order,
        &mut x,
    )?;

    // Reverse the spatial differencing.
    apply_spd_inverse(&mut x, t.order_of_spd, t.spd_bias)?;

    // Apply the R / E / D transform and spread across the grid per the bitmap.
    let scaling = packing_scaling(
        t.reference_value,
        t.binary_scale_factor,
        t.decimal_scale_factor,
    );
    let decoded = x.into_iter().map(|v| scaling.apply(v as f64)).collect();
    interleave_with_bitmap(decoded, bitmap, expected_count)
}

/// Refuse a second-order §7 that cannot fill what its §5 states, before the
/// group tables or the output are allocated (#1001): [`check_complex_groups`]
/// for templates 5.50001 and 5.50002.
///
/// The three tables are read into vectors of `NG` entries, and a table whose
/// field width is 0 takes no bytes. So this reads the width and length blocks
/// in place first and refuses the section unless §7 holds the three blocks,
/// the lengths plus the SPD seeds make the present points, and §7 holds every
/// group's offsets after the blocks. As there, the pass runs only when the
/// tables and output are more than §7 could fill. The caller has already
/// checked the field widths, `NG` against the present count and the seed
/// count.
fn check_second_order_groups(
    ds_payload: &[u8],
    t: &SecondOrderPackingTemplate,
    present_count: usize,
) -> Result<(), FieldglassError> {
    let num_groups = t.num_groups as usize;
    let block = |bits: u8| bits_to_bytes(num_groups, usize::from(bits)).unwrap_or(usize::MAX);
    let lengths_at = block(t.width_of_widths);
    let first_order_at = lengths_at.saturating_add(block(t.width_of_lengths));
    let data_at = first_order_at.saturating_add(block(t.width_of_first_order_values));
    let (Some(width_block), Some(length_block), Some(data)) = (
        ds_payload.get(..lengths_at),
        ds_payload.get(lengths_at..first_order_at),
        ds_payload.get(data_at..),
    ) else {
        return Err(FieldglassError::Parse(format!(
            "second-order packing: §7 holds {counted_a}, but the descriptors of {groups} \
             end at byte {data_at}",
            counted_a = counted(ds_payload.len(), "byte"),
            groups = counted(num_groups, "group")
        )));
    };

    // The three tables (`u8` widths, `u32` lengths and first-order values)
    // and the output; when §7 could fill them, nothing more is needed.
    let ahead = num_groups
        .saturating_mul(size_of::<u8>() + 2 * size_of::<u32>())
        .saturating_add(present_count.saturating_mul(size_of::<i64>()));
    if output_limits::section_can_fill(ahead, ds_payload.len()) {
        return Ok(());
    }

    let mut widths = BitReader::new(width_block);
    let mut lengths = BitReader::new(length_block);
    let needs = output_limits::group_needs(num_groups, |g| {
        let width = widths.read_bits(t.width_of_widths)?;
        if width > 32 {
            return Err(FieldglassError::packed_width(
                &format!("second-order packing: group {g}"),
                width.into(),
            ));
        }
        Ok((
            u64::from(width),
            u64::from(lengths.read_bits(t.width_of_lengths)?),
        ))
    })?;
    let points = needs.points.saturating_add(u64::from(t.order_of_spd));
    if points != present_count as u64 {
        return Err(FieldglassError::Parse(format!(
            "second-order packing: group lengths + SPD reconstruct {} but {present_count} \
             {} required",
            counted(points, "value"),
            if present_count == 1 { "is" } else { "are" }
        ))
        .citing(&crate::rules::DATA_VALUES));
    }
    let held = (data.len() as u64).saturating_mul(8);
    if needs.offset_bits > held {
        return Err(FieldglassError::Parse(format!(
            "second-order packing: the groups' offsets need {} but §7 holds {held} \
             after the group descriptors",
            counted(needs.offset_bits, "bit")
        )));
    }
    Ok(())
}

/// Undo the template-5.50002 boustrophedonic row ordering in place, once the
/// stored run lengths are known. Odd runs (`1, 3, 5, …`) are stored
/// right-to-left, so reversing each restores scan order. A no-op for any other
/// template, and when the boustrophedonic flag is clear.
///
/// `runs` is the grid's own layout: [`StoredRuns::Uniform`] of `Ni` (or `Nj`
/// under `j`-consecutive scanning, where the stored run is a meridian) for a
/// rectangle, and [`StoredRuns::Ragged`] of `PL` for a reduced grid, whose rows
/// differ in width. eccodes branches on exactly that — `numberOfColumns` when
/// the message has no `pl` key and `pl[j]` when it does — and the reduced half
/// used to be skipped here, which left the field of an ECMWF reduced Gaussian
/// message with every second row backwards (#605).
///
/// eccodes applies this as a post-decode wrapper over the second-order accessor
/// (`data_apply_boustrophedonic` in `template.7.50002.def`), so doing it here —
/// after [`decode_values`] returns and the reader supplies the runs — mirrors
/// that layering. Crucially, `template.7.50002.def` applies `data_apply_bitmap`
/// *before* `data_apply_boustrophedonic`, so the reversal is meant to run on the
/// full grid *after* the §6 bitmap has spread the present points into place.
/// `decode_second_order` does exactly that ordering (`interleave_with_bitmap`,
/// then this reversal on the length-`expected_count` output), so the row
/// reversal is correct whether or not a bitmap is present.
pub(crate) fn undo_second_order_boustrophedonic(
    values: &mut [Option<f64>],
    template: &DataRepresentationTemplate,
    runs: StoredRuns<'_>,
) {
    let DataRepresentationTemplate::SecondOrder(t) = template else {
        return;
    };
    if !t.boustrophedonic {
        return;
    }
    fieldglass_core::reverse_alternate_runs(values, runs);
}

/// Spread the decoded values of the present points over the grid: with no §6
/// bitmap every value is `Some`; with one, the `k`-th present point takes the
/// `k`-th value and absent points are `None`
/// (`fieldglass_core::bitmap::interleave_with_bitmap`, which is proved). §7
/// holds one value per present point, which with no bitmap is every one of the
/// `expected_count` points, so any other count is an error.
fn interleave_with_bitmap(
    present: Vec<f64>,
    bitmap: Option<&[bool]>,
    expected_count: usize,
) -> Result<Vec<Option<f64>>, FieldglassError> {
    match bitmap {
        None if present.len() != expected_count => {
            Err(grid_count_mismatch(present.len(), expected_count))
        }
        None => Ok(present.into_iter().map(Some).collect()),
        Some(b) => fieldglass_core::bitmap::interleave_with_bitmap(&present, b)
            .ok_or_else(|| value_count_mismatch(present.len(), b)),
    }
}

/// [`interleave_with_bitmap`] for the decoders whose present points can
/// already be missing: complex packing's inline missing-value management and
/// run-length packing's level 0. Those stay `None`, beside the bitmap's.
fn interleave_optional(
    present: Vec<Option<f64>>,
    bitmap: Option<&[bool]>,
    expected_count: usize,
) -> Result<Vec<Option<f64>>, FieldglassError> {
    match bitmap {
        None if present.len() != expected_count => {
            Err(grid_count_mismatch(present.len(), expected_count))
        }
        None => Ok(present),
        Some(b) => {
            let spread = fieldglass_core::bitmap::interleave_with_bitmap(&present, b)
                .ok_or_else(|| value_count_mismatch(present.len(), b))?;
            Ok(spread.into_iter().map(Option::flatten).collect())
        }
    }
}

fn grid_count_mismatch(values: usize, expected_count: usize) -> FieldglassError {
    FieldglassError::Parse(format!(
        "§7 decoded {} but the grid has {}",
        counted(values, "value"),
        counted(expected_count, "point")
    ))
    .citing(&crate::rules::DATA_VALUES)
}

fn value_count_mismatch(values: usize, bitmap: &[bool]) -> FieldglassError {
    FieldglassError::Parse(format!(
        "§7 decoded {} but the §6 bitmap marks {} present",
        counted(values, "value"),
        counted(count_present(bitmap), "point")
    ))
    .citing(&crate::rules::DATA_VALUES)
}

/// Constant-field special case (`bits_per_value == 0`): every present point
/// equals the same value; absent points are `None`.
fn materialize_constant(
    value: f64,
    bitmap: Option<&[bool]>,
    expected_count: usize,
) -> Vec<Option<f64>> {
    match bitmap {
        None => vec![Some(value); expected_count],
        Some(b) => fieldglass_core::bitmap::fill_present(value, b),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drs::SimplePackingTemplate;
    use crate::section::parse_section_header;

    /// [`super::decode_values`] for a message that follows the tables
    /// edition this build knows.
    fn decode_values(
        ds_payload: &[u8],
        template: DataRepresentationTemplate,
        bitmap: Option<&[bool]>,
        expected_count: usize,
    ) -> Result<Vec<Option<f64>>, FieldglassError> {
        super::decode_values(ds_payload, template, bitmap, expected_count, Tables::KNOWN)
    }

    fn simple_template(r: f32, e: i16, d: i16, bits: u8) -> DataRepresentationTemplate {
        DataRepresentationTemplate::Simple(SimplePackingTemplate {
            reference_value: r,
            binary_scale_factor: e,
            decimal_scale_factor: d,
            bits_per_value: bits,
            original_field_type: 0,
        })
    }

    /// Pack `values` as MSB-first n-bit unsigned ints into a byte vector.
    fn pack_bits(values: &[u32], bits: u8) -> Vec<u8> {
        let total_bits = values.len() * bits as usize;
        let bytes_needed = total_bits.div_ceil(8);
        let mut out = vec![0u8; bytes_needed];
        let mut bit = 0usize;
        for &v in values {
            for i in (0..bits).rev() {
                let b = ((v >> i) & 1) as u8;
                out[bit / 8] |= b << (7 - (bit % 8));
                bit += 1;
            }
        }
        out
    }

    fn matrix_template(matrix_bitmaps: u8, bits: u8) -> DataRepresentationTemplate {
        DataRepresentationTemplate::MatrixSimple(crate::drs::MatrixSimplePackingTemplate {
            reference_value: 300.0,
            binary_scale_factor: 0,
            decimal_scale_factor: 0,
            bits_per_value: bits,
            original_field_type: Some(0),
            matrix_bitmaps_present: matrix_bitmaps,
            number_of_coded_values: 4,
            nr: 2,
            nc: 3,
            first_dim_coordinate_definition: 0,
            second_dim_coordinate_definition: 0,
            first_dim_physical_significance: 0,
            second_dim_physical_significance: 0,
            coefficients_first: vec![],
            coefficients_second: vec![],
        })
    }

    /// The values a §7 of one width a value holds are counted as its decode
    /// counts them, for the checks a grid past the cap is held to (#2556),
    /// and for no other template or width.
    #[test]
    fn values_of_one_width_are_counted_as_their_decodes_count_them() {
        let held = |t: &DataRepresentationTemplate, len: u64| fixed_width_values_held(t, len);
        // 10 octets of 8-bit values hold 10, of 12-bit values 6, and of
        // 32-bit values 2.
        assert_eq!(
            held(&simple_template(0.0, 0, 0, 8), 10),
            Some((10, "value"))
        );
        assert_eq!(
            held(&simple_template(0.0, 0, 0, 12), 10),
            Some((6, "value"))
        );
        assert_eq!(
            held(&simple_template(0.0, 0, 0, 32), 10),
            Some((2, "value"))
        );
        // A constant field, and a width this build does not read.
        assert_eq!(held(&simple_template(0.0, 0, 0, 0), 10), None);
        assert_eq!(held(&simple_template(0.0, 0, 0, 33), 10), None);
        assert_eq!(held(&matrix_template(0, 8), 10), Some((10, "value")));
        assert_eq!(held(&matrix_template(0, 0), 10), None);
        assert_eq!(held(&matrix_template(1, 8), 10), None);
        let ieee = |precision| DataRepresentationTemplate::Ieee(IeeePackingTemplate { precision });
        assert_eq!(held(&ieee(1), 10), Some((2, "IEEE value")));
        assert_eq!(held(&ieee(2), 17), Some((2, "IEEE value")));
        assert_eq!(held(&ieee(3), 32), None);
        assert_eq!(held(&DataRepresentationTemplate::Unsupported(99), 10), None);
        // As the simple decode words its refusal.
        assert_eq!(
            values_short(2, "value", 3).to_string(),
            "parse error: DS holds 2 values but 3 are required"
        );
    }

    #[test]
    fn matrix_simple_flat_decodes_like_simple_packing() {
        // matrixBitmapsPresent = 0 → one value per grid point, decoded as 5.0.
        let packed = pack_bits(&[0, 5, 10, 20], 8);
        let decoded = decode_values(&packed, matrix_template(0, 8), None, 4).expect("decode");
        assert_eq!(
            decoded,
            vec![Some(300.0), Some(305.0), Some(310.0), Some(320.0)]
        );
    }

    /// A flat 5.1 field's number of coded values counts the points §7
    /// carries, the bit map's or every point (eccodes' count), and any other
    /// count is refused (#2611): here 4 coded values.
    #[test]
    fn matrix_simple_flat_holds_its_count_to_section_7() {
        let packed = pack_bits(&[0, 5, 10, 20], 8);
        let err = decode_values(&packed, matrix_template(0, 8), None, 5).expect_err("5 points");
        assert_eq!(
            err.to_string(),
            "parse error: template 5.1 octets 23-26, its number of coded values, state 4, \
             where Section 7 carries 5 of 5 points"
        );
        assert_eq!(err.rule().map(|r| r.id()), Some("grib2.data.count"));
        let four_of_five = [true, true, false, true, true];
        let decoded = decode_values(&packed, matrix_template(0, 8), Some(&four_of_five), 5)
            .expect("the bit map sets 4");
        assert_eq!(decoded[2], None);
        let all = [true; 4];
        decode_values(&packed, matrix_template(0, 8), Some(&all[..]), 4).expect("4 of 4");
        let three_of_four = [true, true, false, true];
        let packed3 = pack_bits(&[0, 5, 10], 8);
        decode_values(&packed3, matrix_template(0, 8), Some(&three_of_four), 4)
            .expect("4 is every point, as eccodes counts");
        let err = decode_values(&[], matrix_template(0, 0), None, 5).expect_err("constant too");
        assert_eq!(err.rule().map(|r| r.id()), Some("grib2.data.count"));
    }

    #[test]
    fn matrix_simple_with_secondary_bitmaps_is_rejected() {
        // matrixBitmapsPresent = 1 is the eccodes-unsupported true-matrix variant.
        let err = decode_values(&[0u8; 8], matrix_template(1, 8), None, 4).expect_err("reject");
        assert!(
            matches!(err, FieldglassError::UnsupportedSection(_))
                && format!("{err:?}").contains("matrixBitmapsPresent=1"),
            "rejects the secondary-bitmap matrix variant, got: {err:?}"
        );
    }

    #[test]
    fn simple_packing_decodes_no_bitmap() {
        // R = 300.0, E = 0, D = 0, 8 bits/value → value = R + X.
        let template = simple_template(300.0, 0, 0, 8);
        let packed = pack_bits(&[0, 5, 10, 20], 8);
        let decoded = decode_values(&packed, template, None, 4).expect("decode");
        assert_eq!(
            decoded,
            vec![Some(300.0), Some(305.0), Some(310.0), Some(320.0)],
        );
    }

    #[test]
    fn simple_packing_applies_decimal_scale() {
        // R = 0.0, E = 0, D = 1 → value = X * 10^-1.
        let template = simple_template(0.0, 0, 1, 8);
        let packed = pack_bits(&[0, 5, 15], 8);
        let decoded = decode_values(&packed, template, None, 3).expect("decode");
        assert!((decoded[0].unwrap() - 0.0).abs() < 1e-9);
        assert!((decoded[1].unwrap() - 0.5).abs() < 1e-9);
        assert!((decoded[2].unwrap() - 1.5).abs() < 1e-9);
    }

    #[test]
    fn simple_packing_applies_binary_scale() {
        // R = 0.0, E = -1, D = 0 → value = X * 2^-1.
        let template = simple_template(0.0, -1, 0, 8);
        let packed = pack_bits(&[0, 2, 6], 8);
        let decoded = decode_values(&packed, template, None, 3).expect("decode");
        assert!((decoded[0].unwrap() - 0.0).abs() < 1e-9);
        assert!((decoded[1].unwrap() - 1.0).abs() < 1e-9);
        assert!((decoded[2].unwrap() - 3.0).abs() < 1e-9);
    }

    #[test]
    fn simple_packing_constant_field() {
        // bits_per_value == 0 → every present point equals R · 10^-D.
        let template = simple_template(7.0, 0, 1, 0);
        let decoded = decode_values(&[], template, None, 5).expect("decode");
        assert_eq!(decoded.len(), 5);
        for v in decoded {
            assert!((v.unwrap() - 0.7).abs() < 1e-9);
        }
    }

    fn run_length_template(
        bits: u8,
        max_level: u16,
        level_values: Vec<u16>,
        d: i16,
    ) -> DataRepresentationTemplate {
        DataRepresentationTemplate::RunLength(RunLengthPackingTemplate {
            bits_per_value: bits,
            max_level_value: max_level,
            number_of_level_values: level_values.len() as u16,
            decimal_scale_factor: d,
            level_values,
        })
    }

    /// Encode `(level, count)` runs into a §7 run-length payload. Asserts the
    /// stream is a whole number of bytes — real encoders never emit a partial
    /// trailing code, and `pack_bits` would zero-pad one into existence.
    fn rle_codes(runs: &[(u16, u32)], bits: u8, max_level: u16) -> Vec<u8> {
        let range = (1u32 << bits) - 1 - max_level as u32;
        let mut codes: Vec<u32> = Vec::new();
        for &(level, count) in runs {
            codes.push(level as u32);
            let mut rem = count - 1;
            while rem > 0 {
                codes.push(rem % range + max_level as u32 + 1);
                rem /= range;
            }
        }
        assert_eq!(
            (codes.len() * bits as usize) % 8,
            0,
            "test runs are not byte-aligned",
        );
        pack_bits(&codes, bits)
    }

    #[test]
    fn run_length_decodes_runs_and_missing() {
        // levels [10,20,30], level 0 = missing. runs: 1×2, missing×3, 3×1.
        let template = run_length_template(8, 3, vec![10, 20, 30], 0);
        let packed = rle_codes(&[(1, 2), (0, 3), (3, 1)], 8, 3);
        let decoded = decode_values(&packed, template, None, 6).expect("decode");
        assert_eq!(
            decoded,
            vec![Some(10.0), Some(10.0), None, None, None, Some(30.0)],
        );
    }

    #[test]
    fn run_length_decodes_multidigit_run() {
        // A run longer than `range` (251 > 250) needs a second base-`range`
        // digit: 251 = 1 + 0·1 + 1·250.
        let template = run_length_template(8, 5, vec![10, 20, 30, 40, 50], 1);
        let packed = rle_codes(&[(2, 251)], 8, 5);
        let decoded = decode_values(&packed, template, None, 251).expect("decode");
        assert_eq!(decoded.len(), 251);
        assert!(decoded.iter().all(|v| (v.unwrap() - 2.0).abs() < 1e-9));
    }

    #[test]
    fn run_length_applies_negative_decimal_scale() {
        // decimalScaleFactor = -1 → value = level_value · 10^1.
        let template = run_length_template(8, 2, vec![3, 4], -1);
        let packed = rle_codes(&[(1, 1), (2, 1)], 8, 2);
        let decoded = decode_values(&packed, template, None, 2).expect("decode");
        assert!((decoded[0].unwrap() - 30.0).abs() < 1e-9);
        assert!((decoded[1].unwrap() - 40.0).abs() < 1e-9);
    }

    #[test]
    fn run_length_interleaves_with_bitmap() {
        // Present points decode to 10, 20; the bitmap spreads them with a gap.
        let template = run_length_template(8, 3, vec![10, 20, 30], 0);
        let packed = rle_codes(&[(1, 1), (2, 1)], 8, 3);
        let bitmap = [true, false, true];
        let decoded = decode_values(&packed, template, Some(&bitmap), 3).expect("decode");
        assert_eq!(decoded, vec![Some(10.0), None, Some(20.0)]);
    }

    /// What `interleave_optional` is for: a §6 bitmap over present points that
    /// can already be missing. Level 0 is run-length packing's missing value,
    /// so the second present point stays `None` beside the bitmap's own.
    #[test]
    fn run_length_missing_level_under_a_bitmap() {
        let template = run_length_template(8, 3, vec![10, 20, 30], 0);
        let packed = rle_codes(&[(1, 1), (0, 1), (2, 1)], 8, 3);
        let bitmap = [true, false, true, true];
        let decoded = decode_values(&packed, template, Some(&bitmap), 4).expect("decode");
        assert_eq!(decoded, vec![Some(10.0), None, None, Some(20.0)]);
    }

    /// One value per present point, or per grid point with no bitmap (FM 92,
    /// §7): any other count is a parse error, never padding or truncation.
    #[test]
    fn interleave_wrappers_refuse_a_wrong_value_count() {
        let bitmap = [true, false, true];
        for result in [
            interleave_with_bitmap(vec![1.0], Some(&bitmap), 3),
            interleave_with_bitmap(vec![1.0, 2.0, 3.0], Some(&bitmap), 3),
            interleave_with_bitmap(vec![1.0, 2.0], None, 3),
            interleave_optional(vec![Some(1.0)], Some(&bitmap), 3),
            interleave_optional(vec![None, Some(1.0), None], Some(&bitmap), 3),
            interleave_optional(vec![Some(1.0), None], None, 3),
        ] {
            assert!(
                matches!(
                    result.as_ref().map_err(FieldglassError::kind),
                    Err(FieldglassError::Parse(_))
                ),
                "got {result:?}"
            );
            let rule = result.as_ref().err().and_then(FieldglassError::rule);
            assert_eq!(rule.map(|r| r.id()), Some("grib2.data.values"));
        }
        assert_eq!(
            interleave_optional(vec![None, Some(2.0)], Some(&bitmap), 3).unwrap(),
            vec![None, None, Some(2.0)]
        );
    }

    /// A run past the points, and runs that stop short of them, cite
    /// `grib2.data.values` (#2004).
    #[test]
    fn run_length_counts_that_miss_the_points_cite_data_values() {
        for (codes, points, says) in [
            (&[1u8, 1][..], 1, "overflows"),
            (&[1u8][..], 4, "decoded 1 value but 4 were expected"),
        ] {
            let template = run_length_template(8, 3, vec![10, 20, 30], 0);
            let err = decode_values(codes, template, None, points).expect_err("refused");
            assert!(err.to_string().contains(says), "{err}");
            assert_eq!(err.rule().map(|r| r.id()), Some("grib2.data.values"));
        }
    }

    #[test]
    fn run_length_all_missing_when_max_level_zero() {
        let template = run_length_template(8, 0, vec![], 0);
        let decoded = decode_values(&[0xFF], template, None, 4).expect("decode");
        assert_eq!(decoded, vec![None; 4]);
    }

    #[test]
    fn run_length_all_missing_when_bits_zero() {
        let template = run_length_template(0, 3, vec![10, 20, 30], 0);
        let decoded = decode_values(&[0xFF], template, None, 4).expect("decode");
        assert_eq!(decoded, vec![None; 4]);
    }

    #[test]
    fn run_length_all_missing_when_no_codes() {
        // Empty §7 → no codes → wholly-missing field, matching eccodes.
        let template = run_length_template(8, 3, vec![10, 20, 30], 0);
        let decoded = decode_values(&[], template, None, 4).expect("decode");
        assert_eq!(decoded, vec![None; 4]);
    }

    #[test]
    fn run_length_rejects_zero_range() {
        // 2^3 - 1 = 7 = max_level → no code values left for run digits.
        let template = run_length_template(3, 7, vec![0; 7], 0);
        assert!(decode_values(&[0xFF], template, None, 4).is_err());
    }

    #[test]
    fn run_length_rejects_max_level_above_code_span() {
        // max_level_value 10 exceeds the largest 3-bit code (7): the range
        // subtraction must reject this rather than underflow.
        let template = run_length_template(3, 10, vec![0; 10], 0);
        assert!(decode_values(&[0xFF], template, None, 4).is_err());
    }

    #[test]
    fn run_length_rejects_max_level_over_levels() {
        // max_level_value 5 > number_of_level_values 3.
        let template = run_length_template(8, 5, vec![10, 20, 30], 0);
        assert!(decode_values(&[0x01], template, None, 4).is_err());
    }

    #[test]
    fn run_length_rejects_bits_over_32() {
        // Needs a payload holding at least one 33-bit code, else the empty-code
        // short-circuit returns all-missing before the width is validated.
        let template = run_length_template(33, 3, vec![10, 20, 30], 0);
        assert!(decode_values(&[0xFF; 8], template, None, 4).is_err());
    }

    #[test]
    fn run_length_empty_stream_is_all_missing_even_for_invalid_template() {
        // eccodes short-circuits the empty-code-stream case to an all-missing
        // field before validating the template, so a degenerate template with
        // no §7 codes decodes to all-missing rather than erroring.
        let template = run_length_template(8, 5, vec![10, 20, 30], 0); // max > levels
        let decoded = decode_values(&[], template, None, 4).expect("decode");
        assert_eq!(decoded, vec![None; 4]);
    }

    #[test]
    fn run_length_rejects_orphan_run_digit() {
        // First code (6) exceeds max_level (3) with no open run.
        let template = run_length_template(8, 3, vec![10, 20, 30], 0);
        let packed = pack_bits(&[6], 8);
        assert!(decode_values(&packed, template, None, 2).is_err());
    }

    #[test]
    fn run_length_rejects_too_few_values() {
        // One code decodes to a single value but the grid expects three.
        let template = run_length_template(8, 3, vec![10, 20, 30], 0);
        let packed = pack_bits(&[1], 8);
        assert!(decode_values(&packed, template, None, 3).is_err());
    }

    #[test]
    fn run_length_rejects_too_many_values() {
        // Three level codes decode to three values but the grid expects two.
        let template = run_length_template(8, 3, vec![10, 20, 30], 0);
        let packed = pack_bits(&[1, 1, 1], 8);
        assert!(decode_values(&packed, template, None, 2).is_err());
    }

    fn log_template(r: f32, e: i16, d: i16, bits: u8, ppp: f32) -> DataRepresentationTemplate {
        DataRepresentationTemplate::LogPreprocessing(LogPreprocessingPackingTemplate {
            reference_value: r,
            binary_scale_factor: e,
            decimal_scale_factor: d,
            bits_per_value: bits,
            pre_processing_parameter: ppp,
        })
    }

    #[test]
    fn log_preprocessing_zero_bias() {
        // R=0, E=0, D=0 → simple value X = packed; ppp=0 → Y = exp(X).
        let template = log_template(0.0, 0, 0, 8, 0.0);
        let packed = pack_bits(&[0, 1, 2], 8);
        let decoded = decode_values(&packed, template, None, 3).expect("decode");
        assert!((decoded[0].unwrap() - 1.0).abs() < 1e-9); // exp(0)
        assert!((decoded[1].unwrap() - 1f64.exp()).abs() < 1e-9);
        assert!((decoded[2].unwrap() - 2f64.exp()).abs() < 1e-9);
    }

    #[test]
    fn log_preprocessing_nonzero_bias() {
        // ppp=1 → Y = exp(X) - 1.
        let template = log_template(0.0, 0, 0, 8, 1.0);
        let packed = pack_bits(&[0, 1, 2], 8);
        let decoded = decode_values(&packed, template, None, 3).expect("decode");
        assert!((decoded[0].unwrap() - 0.0).abs() < 1e-9); // exp(0) - 1
        assert!((decoded[1].unwrap() - (1f64.exp() - 1.0)).abs() < 1e-9);
        assert!((decoded[2].unwrap() - (2f64.exp() - 1.0)).abs() < 1e-9);
    }

    #[test]
    fn log_preprocessing_preserves_bitmap_missing() {
        // A masked point stays missing through the exp transform.
        let template = log_template(0.0, 0, 0, 8, 0.0);
        let packed = pack_bits(&[0, 2], 8);
        let bitmap = [true, false, true];
        let decoded = decode_values(&packed, template, Some(&bitmap), 3).expect("decode");
        assert!((decoded[0].unwrap() - 1.0).abs() < 1e-9);
        assert_eq!(decoded[1], None);
        assert!((decoded[2].unwrap() - 2f64.exp()).abs() < 1e-9);
    }

    #[test]
    fn log_preprocessing_constant_field() {
        // bits_per_value == 0 → simple decode yields the constant R·10^-D, then
        // the exp transform applies. R=1, D=0, ppp=0 → Y = exp(1) everywhere.
        let template = log_template(1.0, 0, 0, 0, 0.0);
        let decoded = decode_values(&[], template, None, 4).expect("decode");
        assert_eq!(decoded.len(), 4);
        for v in decoded {
            assert!((v.unwrap() - 1f64.exp()).abs() < 1e-9);
        }
    }

    #[test]
    fn simple_packing_honors_bitmap() {
        let template = simple_template(0.0, 0, 0, 8);
        // 3 present values packed (X = 1, 2, 3); bitmap flags points 0, 2, 4
        // as present out of 5 total points.
        let packed = pack_bits(&[1, 2, 3], 8);
        let bitmap = [true, false, true, false, true];
        let decoded = decode_values(&packed, template, Some(&bitmap), 5).expect("decode");
        assert_eq!(decoded, vec![Some(1.0), None, Some(2.0), None, Some(3.0)],);
    }

    #[test]
    fn simple_packing_constant_field_honors_bitmap() {
        let template = simple_template(42.0, 0, 0, 0);
        let bitmap = [true, false, true];
        let decoded = decode_values(&[], template, Some(&bitmap), 3).expect("decode");
        assert_eq!(decoded, vec![Some(42.0), None, Some(42.0)]);
    }

    #[test]
    fn rejects_bitmap_length_mismatch() {
        let template = simple_template(0.0, 0, 0, 8);
        let packed = pack_bits(&[1], 8);
        let bitmap = [true]; // says 1 point, but caller asks for 5
        assert!(decode_values(&packed, template, Some(&bitmap), 5).is_err());
    }

    #[test]
    fn rejects_short_payload() {
        let template = simple_template(0.0, 0, 0, 16);
        // Only 1 byte = 8 bits, but we need 16 bits per value × 2 points = 32.
        let packed = [0xFF];
        assert!(decode_values(&packed, template, None, 2).is_err());
    }

    #[test]
    fn rejects_bits_per_value_above_32() {
        let template = simple_template(0.0, 0, 0, 33);
        assert!(decode_values(&[0u8; 64], template, None, 4).is_err());
    }

    // -----------------------------------------------------------------
    // Complex packing (template 5.2)
    // -----------------------------------------------------------------

    /// Pack `(value, width)` fields MSB-first into one continuous bitstream,
    /// padded to a whole number of bytes at the end.
    fn pack_fields(fields: &[(u32, u8)]) -> Vec<u8> {
        let total_bits: usize = fields.iter().map(|(_, w)| *w as usize).sum();
        let mut out = vec![0u8; total_bits.div_ceil(8)];
        let mut bit = 0usize;
        for &(v, w) in fields {
            for i in (0..w).rev() {
                let b = ((v >> i) & 1) as u8;
                out[bit / 8] |= b << (7 - (bit % 8));
                bit += 1;
            }
        }
        out
    }

    /// Pack the §7 complex-packing sub-blocks (group references, widths,
    /// lengths, data) with each block starting on a byte boundary, as the
    /// GRIB2 layout requires. `pack_fields` already pads each block to whole
    /// bytes, so concatenating them yields the octet-aligned stream the
    /// decoder expects.
    fn pack_blocks(blocks: &[&[(u32, u8)]]) -> Vec<u8> {
        blocks.iter().flat_map(|b| pack_fields(b)).collect()
    }

    /// A complex-packing template with the common envelope (general splitting,
    /// no missing values, R/E/D = 0/0/0). Tests override the group descriptors.
    fn complex_template_base() -> ComplexPackingTemplate {
        ComplexPackingTemplate {
            reference_value: 0.0,
            binary_scale_factor: 0,
            decimal_scale_factor: 0,
            bits_per_value: 8,
            original_field_type: 0,
            group_splitting_method: 1,
            missing_value_management: 0,
            primary_missing_value: 0,
            secondary_missing_value: 0,
            num_groups: 0,
            group_width_reference: 0,
            group_width_bits: 4,
            group_length_reference: 0,
            group_length_increment: 1,
            group_length_last: 0,
            group_length_bits: 8,
        }
    }

    #[test]
    fn complex_packing_decodes_two_groups_no_bitmap() {
        // g0: ref 10, width 3, length 2, X = [1, 2] → scaled [11, 12].
        // g1: ref 100, width 4, length 3 (from group_length_last), X =
        //     [0, 5, 15] → scaled [100, 105, 115].
        let t = ComplexPackingTemplate {
            num_groups: 2,
            group_length_last: 3,
            ..complex_template_base()
        };
        let payload = pack_blocks(&[
            &[(10, 8), (100, 8)],                       // group references
            &[(3, 4), (4, 4)],                          // stored group widths (reference 0)
            &[(2, 8), (0, 8)], // stored group lengths — g1's is overridden by last = 3
            &[(1, 3), (2, 3), (0, 4), (5, 4), (15, 4)], // g0 data (2×3b) then g1 data (3×4b)
        ]);
        let decoded = decode_values(&payload, DataRepresentationTemplate::Complex(t), None, 5)
            .expect("decode");
        assert_eq!(
            decoded,
            vec![
                Some(11.0),
                Some(12.0),
                Some(100.0),
                Some(105.0),
                Some(115.0)
            ],
        );
    }

    #[test]
    fn complex_packing_applies_reference_and_scale_factors() {
        // R = 10, E = 1 (×2), D = 1 (×0.1): value = (10 + scaled·2)·0.1.
        // One group, ref 5, width 4, length 4, X = [0, 1, 2, 3] →
        // scaled [5, 6, 7, 8] → values [2.0, 2.2, 2.4, 2.6].
        let t = ComplexPackingTemplate {
            reference_value: 10.0,
            binary_scale_factor: 1,
            decimal_scale_factor: 1,
            num_groups: 1,
            group_length_last: 4,
            ..complex_template_base()
        };
        let payload = pack_blocks(&[
            &[(5, 8)],                         // group reference
            &[(4, 4)],                         // stored group width
            &[(0, 8)],                         // stored group length — overridden by last = 4
            &[(0, 4), (1, 4), (2, 4), (3, 4)], // data
        ]);
        let decoded = decode_values(&payload, DataRepresentationTemplate::Complex(t), None, 4)
            .expect("decode");
        let got: Vec<f64> = decoded.into_iter().map(Option::unwrap).collect();
        for (g, w) in got.iter().zip([2.0, 2.2, 2.4, 2.6]) {
            assert!((g - w).abs() < 1e-9, "got {g}, want {w}");
        }
    }

    #[test]
    fn complex_packing_zero_width_group_is_constant() {
        // g0: ref 42, width 0, length 3 → every point = 42 (no data bits).
        // g1: ref 7, width 2, length 2, X = [1, 3] → [8, 10].
        let t = ComplexPackingTemplate {
            num_groups: 2,
            group_length_last: 2,
            ..complex_template_base()
        };
        let payload = pack_blocks(&[
            &[(42, 8), (7, 8)], // references
            &[(0, 4), (2, 4)],  // widths — g0 is zero-width
            &[(3, 8), (0, 8)],  // lengths — g1 overridden by last = 2
            &[(1, 2), (3, 2)],  // g1 data only (g0 contributes no data bits)
        ]);
        let decoded = decode_values(&payload, DataRepresentationTemplate::Complex(t), None, 5)
            .expect("decode");
        assert_eq!(
            decoded,
            vec![Some(42.0), Some(42.0), Some(42.0), Some(8.0), Some(10.0)],
        );
    }

    #[test]
    fn complex_packing_honors_bitmap() {
        // One group of 3 present values spread across a 5-point grid.
        let t = ComplexPackingTemplate {
            num_groups: 1,
            group_length_last: 3,
            ..complex_template_base()
        };
        let payload = pack_blocks(&[
            &[(0, 8)],                 // reference
            &[(8, 4)],                 // width 8
            &[(0, 8)],                 // length overridden by last = 3
            &[(1, 8), (2, 8), (3, 8)], // data
        ]);
        let bitmap = [true, false, true, false, true];
        let decoded = decode_values(
            &payload,
            DataRepresentationTemplate::Complex(t),
            Some(&bitmap),
            5,
        )
        .expect("decode");
        assert_eq!(decoded, vec![Some(1.0), None, Some(2.0), None, Some(3.0)]);
    }

    /// `err` is the damage variant, `Parse`, and its text holds each of `needles`.
    fn assert_damaged(err: FieldglassError, needles: &[&str]) {
        match err.kind() {
            FieldglassError::Parse(msg) => {
                for needle in needles {
                    assert!(msg.contains(needle), "{needle:?} in {msg:?}");
                }
            }
            other => panic!("expected Parse, got {other:?}"),
        }
    }

    /// `err` is the not-read variant, `UnsupportedSection`, and its text holds
    /// each of `needles`.
    fn assert_unread(err: FieldglassError, needles: &[&str]) {
        match err.kind() {
            FieldglassError::UnsupportedSection(msg) => {
                for needle in needles {
                    assert!(msg.contains(needle), "{needle:?} in {msg:?}");
                }
            }
            other => panic!("expected UnsupportedSection, got {other:?}"),
        }
    }

    /// Code Table 5.5 defines 0, 1 and 2. A reserved value (3 to 191) is
    /// damage, a local-use one (192 to 254) is valid and not read here, and
    /// missing (255) leaves the decoder unable to tell which values mark a
    /// missing point, so it is damage too (#1061).
    #[test]
    fn complex_packing_classes_each_undefined_missing_value_management() {
        let refuse = |mvm: u8| {
            let t = ComplexPackingTemplate {
                num_groups: 1,
                missing_value_management: mvm,
                ..complex_template_base()
            };
            decode_values(&[0u8; 8], DataRepresentationTemplate::Complex(t), None, 1)
                .expect_err("must reject")
        };
        for mvm in [3, 191] {
            assert_damaged(
                refuse(mvm),
                &["missing-value management", "reserved", "Code Table 5.5"],
            );
        }
        for mvm in [192, 254] {
            assert_unread(
                refuse(mvm),
                &["missing-value management", "local use", "Code Table 5.5"],
            );
        }
        assert_damaged(
            refuse(255),
            &["missing-value management", "coded missing (255"],
        );
    }

    /// Code Table 5.4 defines 0 and 1. A reserved value (2 to 191) is damage
    /// and a local-use one (192 to 254) is not read here. Missing (255) only
    /// leaves the method unstated, which the decode does not need: the group
    /// structure is self-describing, so it decodes as 0 and 1 do (#1061).
    #[test]
    fn complex_packing_classes_each_undefined_splitting_method() {
        let refuse = |method: u8| {
            let t = ComplexPackingTemplate {
                num_groups: 1,
                group_splitting_method: method,
                ..complex_template_base()
            };
            decode_values(&[0u8; 8], DataRepresentationTemplate::Complex(t), None, 1)
                .expect_err("must reject")
        };
        for method in [2, 191] {
            assert_damaged(
                refuse(method),
                &["group splitting method", "reserved", "Code Table 5.4"],
            );
        }
        for method in [192, 254] {
            assert_unread(
                refuse(method),
                &["group splitting method", "local use", "Code Table 5.4"],
            );
        }
    }

    #[test]
    fn complex_packing_row_by_row_decodes_like_general() {
        // The §7 group structure is self-describing, so splitting method 0
        // (row by row) decodes on the same path as method 1 — byte-identical
        // results from the same payload, as in eccodes.
        let payload = pack_blocks(&[
            &[(10, 8), (100, 8)],
            &[(3, 4), (4, 4)],
            &[(2, 8), (0, 8)],
            &[(1, 3), (2, 3), (0, 4), (5, 4), (15, 4)],
        ]);
        let decode = |method: u8| {
            let t = ComplexPackingTemplate {
                num_groups: 2,
                group_length_last: 3,
                group_splitting_method: method,
                ..complex_template_base()
            };
            decode_values(&payload, DataRepresentationTemplate::Complex(t), None, 5)
                .expect("decode")
        };
        assert_eq!(decode(0), decode(1));
        assert_eq!(decode(255), decode(1), "a missing method decodes too");
    }

    /// Decode one width-4 group (ref 10, offsets `[1, 15, 3, 14]`) under the
    /// given missing-value management. On this payload 15 is the primary
    /// sentinel (`2^4 − 1`) and 14 the secondary, so the management modes
    /// disagree only on those two points.
    fn decode_width4_sentinel_payload(mvm: u8) -> Vec<Option<f64>> {
        let t = ComplexPackingTemplate {
            num_groups: 1,
            group_length_last: 4,
            missing_value_management: mvm,
            ..complex_template_base()
        };
        let payload = pack_blocks(&[
            &[(10, 8)],
            &[(4, 4)],
            &[(0, 8)],
            &[(1, 4), (15, 4), (3, 4), (14, 4)],
        ]);
        decode_values(&payload, DataRepresentationTemplate::Complex(t), None, 4).expect("decode")
    }

    #[test]
    fn complex_packing_mvm1_marks_sentinel_offsets_missing() {
        // Management 1: the all-ones offset is missing; the would-be
        // secondary (14) is an ordinary value.
        assert_eq!(
            decode_width4_sentinel_payload(1),
            vec![Some(11.0), None, Some(13.0), Some(24.0)],
        );
    }

    #[test]
    fn complex_packing_mvm2_marks_secondary_offsets_missing_too() {
        // Management 2 on the same payload: the secondary sentinel goes
        // missing as well.
        assert_eq!(
            decode_width4_sentinel_payload(2),
            vec![Some(11.0), None, Some(13.0), None],
        );
    }

    #[test]
    fn complex_packing_mvm1_zero_width_group_reference_sentinel_is_missing() {
        // A zero-width group stores no offsets; under management 1 a group
        // reference equal to 2^bits_per_value − 1 (255 here) marks the whole
        // group missing. A second, ordinary group still decodes (its offsets
        // stay below the width-2 sentinel 3).
        let t = ComplexPackingTemplate {
            num_groups: 2,
            group_length_last: 2,
            missing_value_management: 1,
            ..complex_template_base()
        };
        let payload = pack_blocks(&[
            &[(255, 8), (7, 8)],
            &[(0, 4), (2, 4)],
            &[(3, 8), (0, 8)],
            &[(1, 2), (2, 2)],
        ]);
        let decoded = decode_values(&payload, DataRepresentationTemplate::Complex(t), None, 5)
            .expect("decode");
        assert_eq!(decoded, vec![None, None, None, Some(8.0), Some(9.0)]);
    }

    #[test]
    fn complex_packing_rejects_group_length_sum_mismatch() {
        // Group lengths sum to 2 but the caller asks for 5 values.
        let t = ComplexPackingTemplate {
            num_groups: 1,
            group_length_last: 2,
            ..complex_template_base()
        };
        let payload = pack_fields(&[(0, 8), (8, 4), (0, 8), (1, 8), (2, 8)]);
        assert!(decode_values(&payload, DataRepresentationTemplate::Complex(t), None, 5).is_err());
    }

    #[test]
    fn complex_packing_rejects_more_groups_than_points() {
        // NG = 4 but only 2 present points — impossible (each group ≥ 1 point).
        let t = ComplexPackingTemplate {
            num_groups: 4,
            ..complex_template_base()
        };
        assert!(
            decode_values(&[0u8; 16], DataRepresentationTemplate::Complex(t), None, 2).is_err()
        );
    }

    #[test]
    fn complex_packing_zero_groups_is_constant_reference_value() {
        // NG = 0 is a constant field: every point equals R *verbatim* — the
        // non-zero E and D here must not be applied (eccodes ECC-2095 returns
        // reference_value directly). The empty payload proves §7 is not read.
        let t = ComplexPackingTemplate {
            reference_value: 2.5,
            binary_scale_factor: 1,
            decimal_scale_factor: 1,
            ..complex_template_base() // num_groups = 0
        };
        let decoded =
            decode_values(&[], DataRepresentationTemplate::Complex(t), None, 4).expect("decode");
        assert_eq!(decoded, vec![Some(2.5); 4]);
    }

    #[test]
    fn complex_packing_zero_groups_empty_grid_decodes_empty() {
        // NG = 0 with no grid points: still the constant path, yielding an
        // empty field (the behavior the pre-ECC-2095 code also had).
        let t = complex_template_base(); // num_groups = 0
        let decoded =
            decode_values(&[], DataRepresentationTemplate::Complex(t), None, 0).expect("decode");
        assert_eq!(decoded, Vec::<Option<f64>>::new());
    }

    #[test]
    fn complex_packing_zero_groups_respects_bitmap() {
        // NG = 0 with a §6 bitmap: present points are R, absent points None.
        let t = ComplexPackingTemplate {
            reference_value: -7.0,
            ..complex_template_base() // num_groups = 0
        };
        let bitmap = [true, false, true, false];
        let decoded = decode_values(
            &[],
            DataRepresentationTemplate::Complex(t),
            Some(&bitmap),
            4,
        )
        .expect("decode");
        assert_eq!(decoded, vec![Some(-7.0), None, Some(-7.0), None]);
    }

    #[test]
    fn complex_packing_rejects_oversized_group_width_without_panicking() {
        // group_width_bits = 32 with a near-max stored width: the actual width
        // (reference + stored) must be computed in wide arithmetic and rejected
        // cleanly, not overflow-panic on the addition (a fuzz-reachable input).
        let t = ComplexPackingTemplate {
            num_groups: 1,
            bits_per_value: 8,
            group_width_reference: 1,
            group_width_bits: 32,
            group_length_last: 1,
            ..complex_template_base()
        };
        let payload = pack_fields(&[
            (0, 8),            // group reference
            (0xFFFF_FFFF, 32), // stored group width → actual width 0x1_0000_0000
            (0, 8),            // stored group length (overridden by last = 1)
        ]);
        let err = decode_values(&payload, DataRepresentationTemplate::Complex(t), None, 1)
            .expect_err("must reject oversized width");
        assert!(
            matches!(err.kind(), FieldglassError::Parse(_)),
            "got: {err:?}"
        );
        assert!(
            err.to_string().contains("group 0 of 4294967296 bits"),
            "got: {err}"
        );
    }

    // -----------------------------------------------------------------
    // Complex packing + spatial differencing (template 5.3)
    // -----------------------------------------------------------------

    /// Wrap a 5.2 template plus spatial-differencing descriptors as a 5.3
    /// template payload.
    fn spd_template(
        complex: ComplexPackingTemplate,
        order: u8,
        octets: u8,
    ) -> DataRepresentationTemplate {
        DataRepresentationTemplate::ComplexSpatialDiff(ComplexSpatialDiffTemplate {
            complex,
            spatial_diff_order: order,
            extra_descriptor_octets: octets,
        })
    }

    /// Build a §7 payload for spatial differencing: the raw extra-descriptor
    /// octets followed by the octet-aligned complex-packing group blocks.
    fn pack_spd(extras: &[u8], blocks: &[&[(u32, u8)]]) -> Vec<u8> {
        let mut out = extras.to_vec();
        out.extend(pack_blocks(blocks));
        out
    }

    /// A small deterministic generator (xorshift64*), so the sweep below
    /// needs no dependency and fails the same way every run.
    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 >> 12;
            self.0 ^= self.0 << 25;
            self.0 ^= self.0 >> 27;
            self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
        }

        /// A value in `0..n`.
        fn below(&mut self, n: u64) -> u64 {
            self.next() % n.max(1)
        }

        fn chance(&mut self, in_n: u64) -> bool {
            self.below(in_n) == 0
        }
    }

    /// A complex-packed field (5.2, or 5.3 of order 1 or 2) whose groups
    /// hold, then often one octet of §5 or §7 changed, so both outcomes are
    /// common: its template, §7 payload, bit map and point count.
    fn complex_case(
        rng: &mut Rng,
    ) -> (
        DataRepresentationTemplate,
        Vec<u8>,
        Option<Vec<bool>>,
        usize,
    ) {
        let present = rng.below(40) as usize;
        let bitmap = rng.chance(3).then(|| {
            let mut b = vec![true; present];
            for _ in 0..rng.below(6) {
                b.insert(rng.below(b.len() as u64 + 1) as usize, false);
            }
            b
        });
        // Now and then a bit map that does not cover the grid.
        let expected = bitmap.as_ref().map_or(present, Vec::len) + usize::from(rng.chance(20));
        let num_groups = (1 + rng.below(8) as usize).min(present.max(1));
        // Split the present points into the groups' lengths.
        let mut lengths = vec![0usize; num_groups];
        for _ in 0..present {
            lengths[rng.below(num_groups as u64) as usize] += 1;
        }
        let reference_bits = rng.below(9) as u8;
        let widths: Vec<u32> = (0..num_groups).map(|_| rng.below(6) as u32).collect();
        let width_bits = 3;
        let length_reference = lengths[..num_groups - 1].iter().copied().min().unwrap_or(0);
        let length_bits = 6;
        let mut t = complex_template_base();
        t.bits_per_value = reference_bits;
        t.num_groups = num_groups as u32;
        t.group_width_bits = width_bits;
        t.group_length_bits = length_bits;
        t.group_length_reference = length_reference as u32;
        t.group_length_last = lengths[num_groups - 1] as u32;
        t.missing_value_management = rng.below(3) as u8;
        let mask = |bits: u8| ((1u64 << bits) - 1) as u32;
        let refs: Vec<(u32, u8)> = (0..num_groups)
            .map(|_| (rng.next() as u32 & mask(reference_bits), reference_bits))
            .collect();
        let width_block: Vec<(u32, u8)> = widths.iter().map(|&w| (w, width_bits)).collect();
        let length_block: Vec<(u32, u8)> = lengths
            .iter()
            .map(|&l| ((l - length_reference.min(l)) as u32, length_bits))
            .collect();
        let offsets: Vec<(u32, u8)> = widths
            .iter()
            .zip(&lengths)
            .flat_map(|(&w, &l)| (0..l).map(move |_| w))
            .map(|w| (rng.next() as u32 & mask(w as u8), w as u8))
            .collect();
        let blocks: [&[(u32, u8)]; 4] = [&refs, &width_block, &length_block, &offsets];
        let order = rng.below(3) as u8;
        let (template, mut payload) = if order == 0 {
            (DataRepresentationTemplate::Complex(t), pack_blocks(&blocks))
        } else {
            let octets = 1 + rng.below(2) as u8;
            let extras: Vec<u8> = (0..(usize::from(order) + 1) * usize::from(octets))
                .map(|_| rng.next() as u8)
                .collect();
            (spd_template(t, order, octets), pack_spd(&extras, &blocks))
        };
        let mut template = template;
        // Up to two changes, about half the time: a §5 octet of the group
        // table, or a byte of §7, or §7 cut short or grown.
        let changes = [0, 0, 1, 2][rng.below(4) as usize];
        for _ in 0..changes {
            let complex = match &mut template {
                DataRepresentationTemplate::Complex(t) => t,
                DataRepresentationTemplate::ComplexSpatialDiff(t) => &mut t.complex,
                _ => unreachable!(),
            };
            let v = rng.next();
            match rng.below(15) {
                0 => complex.num_groups = (v % 12) as u32,
                1 => complex.bits_per_value = (v % 36) as u8,
                2 => complex.group_width_bits = (v % 36) as u8,
                3 => complex.group_length_bits = (v % 36) as u8,
                4 => complex.group_width_reference = (v % 40) as u8,
                5 => complex.group_length_reference = (v % 6) as u32,
                6 => complex.group_length_increment = (v % 4) as u8,
                7 => complex.group_length_last = (v % 12) as u32,
                8 => complex.missing_value_management = (v % 4) as u8,
                9 => complex.group_splitting_method = [0, 1, 2, 255][(v % 4) as usize],
                10 => {
                    if let DataRepresentationTemplate::ComplexSpatialDiff(t) = &mut template {
                        t.spatial_diff_order = (v % 4) as u8;
                    }
                }
                11 => {
                    if let DataRepresentationTemplate::ComplexSpatialDiff(t) = &mut template {
                        t.extra_descriptor_octets = (v % 6) as u8;
                    }
                }
                12 => {
                    let cut = (v as usize) % (payload.len() + 1);
                    payload.truncate(payload.len() - cut.min(3));
                }
                13 if v.is_multiple_of(2) => {
                    payload.resize(payload.len() + (v >> 8) as usize % 300, 0)
                }
                _ => {
                    if payload.is_empty() || v.is_multiple_of(3) {
                        payload.push(v as u8);
                    } else {
                        let at = (v as usize >> 8) % payload.len();
                        payload[at] = (v >> 32) as u8;
                    }
                }
            }
        }
        (template, payload, bitmap, expected)
    }

    /// The check of a complex field's groups that validation makes without
    /// expanding them says exactly what the decode says (#2314): `true` when
    /// the decode returns values, `false` when it refuses them. Over 20,000
    /// fields of 5.2 and 5.3, half of them with one octet of §5 or §7
    /// changed, both outcomes common.
    #[test]
    fn the_check_of_a_complex_fields_groups_agrees_with_its_decode() {
        let mut rng = Rng(0x2314_2314_2314_2314);
        let (mut held, mut refused) = (0, 0);
        for case in 0..20_000 {
            let (template, payload, bitmap, expected) = complex_case(&mut rng);
            let decoded = super::decode_values(
                &payload,
                template.clone(),
                bitmap.as_deref(),
                expected,
                Tables::KNOWN,
            );
            let checked = complex_structure_holds(
                &payload,
                &template,
                bitmap.as_deref(),
                expected,
                Tables::KNOWN,
            )
            .expect("no cancel scope");
            assert_eq!(
                checked,
                decoded.is_ok(),
                "case {case}: {template:?}, §7 {payload:02x?}, bit map {bitmap:?}, \
                 {expected} points: {decoded:?}"
            );
            if checked {
                held += 1;
            } else {
                refused += 1;
            }
        }
        assert!(
            held > 5_000 && refused > 2_000,
            "{held} held, {refused} refused"
        );
    }

    /// A group is at most 32 bits wide (FM 92 5.2, and the decode's limit),
    /// whether it holds values or not: two groups of width reference 32,
    /// the first stored 1 wider by a 1-bit width, so 33 bits wide or 32, at
    /// length 0 or 1, the second 32 wide and 2 long (a field has no more
    /// groups than points). The check and the
    /// decode agree on each, and §7 holds every offset the field states.
    #[test]
    fn a_group_of_33_bits_is_refused_and_one_of_32_is_not() {
        for first_length in [0, 1] {
            for (first_width, holds) in [(32, true), (33, false)] {
                let t = ComplexPackingTemplate {
                    bits_per_value: 0,
                    num_groups: 2,
                    group_width_reference: 32,
                    group_width_bits: 1,
                    group_length_reference: first_length,
                    group_length_last: 2,
                    group_length_bits: 0,
                    ..complex_template_base()
                };
                let template = DataRepresentationTemplate::Complex(t);
                let points = first_length as usize + 2;
                let mut payload = vec![if first_width == 33 { 0x80 } else { 0 }];
                payload.extend_from_slice(&[0; 12]);
                let decoded =
                    super::decode_values(&payload, template.clone(), None, points, Tables::KNOWN);
                let checked =
                    complex_structure_holds(&payload, &template, None, points, Tables::KNOWN)
                        .expect("no cancel scope");
                let case = format!("width {first_width}, length {first_length}: {decoded:?}");
                assert_eq!(checked, holds, "{case}");
                assert_eq!(decoded.is_ok(), holds, "{case}");
            }
        }
    }

    /// Every other packing is left to its decode.
    #[test]
    fn only_complex_packing_is_checked_by_its_groups() {
        let simple = simple_template(0.0, 0, 0, 8);
        assert!(!complex_structure_holds(&[1, 2], &simple, None, 2, Tables::KNOWN).unwrap());
    }

    #[test]
    fn spatial_diff_order_1_reverses_first_differences() {
        // Original scaled integers g = [10, 13, 12, 20] (R/E/D = 0 → values
        // equal the integers). First differences e = [3, -1, 8]; minimum −1,
        // so reduced differences stored in the groups are d = [_, 4, 0, 9]
        // with d[0] a placeholder overwritten by ival1 = 10.
        let t = ComplexPackingTemplate {
            num_groups: 1,
            group_length_last: 4,
            ..complex_template_base()
        };
        // Extras (1 octet each): ival1 = 10, then minimum −1 as sign-magnitude
        // 0x81 (sign bit + magnitude 1).
        let payload = pack_spd(
            &[10, 0x81],
            &[
                &[(0, 8)],                         // group reference 0
                &[(4, 4)],                         // width 4
                &[(0, 8)],                         // length overridden by last = 4
                &[(0, 4), (4, 4), (0, 4), (9, 4)], // reduced differences d
            ],
        );
        let decoded = decode_values(&payload, spd_template(t, 1, 1), None, 4).expect("decode");
        assert_eq!(
            decoded,
            vec![Some(10.0), Some(13.0), Some(12.0), Some(20.0)],
        );
    }

    #[test]
    fn spatial_diff_order_2_reverses_second_differences() {
        // g = [5, 8, 14, 23]; second differences are both 3, minimum 3, so the
        // reduced differences stored in the groups are all zero (a zero-width
        // group). ival1 = 5, ival2 = 8 seed the recurrence.
        let t = ComplexPackingTemplate {
            num_groups: 1,
            group_length_last: 4,
            ..complex_template_base()
        };
        // Extras: ival1 = 5, ival2 = 8, minimum +3 (sign-magnitude 0x03).
        let payload = pack_spd(
            &[5, 8, 3],
            &[
                &[(0, 8)], // group reference 0
                &[(0, 4)], // width 0 → zero-width group, no data bits
                &[(0, 8)], // length overridden by last = 4
            ],
        );
        let decoded = decode_values(&payload, spd_template(t, 2, 1), None, 4).expect("decode");
        assert_eq!(decoded, vec![Some(5.0), Some(8.0), Some(14.0), Some(23.0)],);
    }

    #[test]
    fn spatial_diff_zero_groups_is_constant_reference_value() {
        // NG = 0 under 5.3: constant field, R verbatim — the empty payload
        // proves not even the spatial-differencing extra descriptors are read
        // (eccodes ECC-2095 returns before touching §7).
        let t = ComplexPackingTemplate {
            reference_value: 4.25,
            binary_scale_factor: 2,
            decimal_scale_factor: 1,
            ..complex_template_base() // num_groups = 0
        };
        let decoded = decode_values(&[], spd_template(t, 2, 1), None, 3).expect("decode");
        assert_eq!(decoded, vec![Some(4.25); 3]);
    }

    #[test]
    fn spatial_diff_zero_groups_wins_over_invalid_order() {
        // eccodes checks NG == 0 before validating the differencing order, so
        // a constant field with a reserved order still decodes; match that.
        let t = ComplexPackingTemplate {
            reference_value: 1.5,
            ..complex_template_base() // num_groups = 0
        };
        let decoded = decode_values(&[], spd_template(t, 3, 1), None, 2).expect("decode");
        assert_eq!(decoded, vec![Some(1.5); 2]);
    }

    #[test]
    fn spatial_diff_applies_reference_and_scale_factors() {
        // Reuse the order-1 integers but scale: R = 100, E = 0, D = 1 → value
        // = (100 + g) · 0.1 → [11.0, 11.3, 11.2, 12.0].
        let t = ComplexPackingTemplate {
            reference_value: 100.0,
            decimal_scale_factor: 1,
            num_groups: 1,
            group_length_last: 4,
            ..complex_template_base()
        };
        let payload = pack_spd(
            &[10, 0x81],
            &[
                &[(0, 8)],
                &[(4, 4)],
                &[(0, 8)],
                &[(0, 4), (4, 4), (0, 4), (9, 4)],
            ],
        );
        let decoded = decode_values(&payload, spd_template(t, 1, 1), None, 4).expect("decode");
        let got: Vec<f64> = decoded.into_iter().map(Option::unwrap).collect();
        for (g, w) in got.iter().zip([11.0, 11.3, 11.2, 12.0]) {
            assert!((g - w).abs() < 1e-9, "got {g}, want {w}");
        }
    }

    #[test]
    fn spatial_diff_honors_bitmap() {
        // Three present order-1 values spread across a 5-point grid.
        let t = ComplexPackingTemplate {
            num_groups: 1,
            group_length_last: 3,
            ..complex_template_base()
        };
        // g = [4, 7, 6]; e = [3, -1], minimum −1, reduced d = [_, 4, 0].
        let payload = pack_spd(
            &[4, 0x81],
            &[&[(0, 8)], &[(4, 4)], &[(0, 8)], &[(0, 4), (4, 4), (0, 4)]],
        );
        let bitmap = [true, false, true, false, true];
        let decoded =
            decode_values(&payload, spd_template(t, 1, 1), Some(&bitmap), 5).expect("decode");
        assert_eq!(decoded, vec![Some(4.0), None, Some(7.0), None, Some(6.0)]);
    }

    /// Code Table 5.6 defines 1 and 2. 0 and 3 to 191 are reserved, which is
    /// damage; 192 to 254 are for local use, valid and not read here; and
    /// missing (255) leaves nothing to undo the differencing with, which is
    /// damage too (#1061).
    #[test]
    fn spatial_diff_classes_each_undefined_order() {
        let refuse = |order: u8| {
            let t = ComplexPackingTemplate {
                num_groups: 1,
                group_length_last: 1,
                ..complex_template_base()
            };
            decode_values(&[0u8; 16], spd_template(t, order, 1), None, 1).expect_err("must reject")
        };
        for order in [0, 3, 191] {
            assert_damaged(
                refuse(order),
                &[
                    &format!("spatial-differencing order {order}"),
                    "reserved",
                    "Code Table 5.6",
                ],
            );
        }
        for order in [192, 254] {
            assert_unread(
                refuse(order),
                &[
                    &format!("spatial-differencing order {order}"),
                    "local use",
                    "Code Table 5.6",
                ],
            );
        }
        assert_damaged(
            refuse(255),
            &["spatial-differencing order", "coded missing (255"],
        );
    }

    /// A section with a local-use value in one code-table field and a
    /// reserved one in another is damaged, whichever field comes first
    /// (#1061).
    #[test]
    fn a_damaged_code_table_field_wins_over_a_local_use_one() {
        let t = |method: u8, mvm: u8| ComplexPackingTemplate {
            num_groups: 1,
            group_length_last: 1,
            group_splitting_method: method,
            missing_value_management: mvm,
            ..complex_template_base()
        };
        // 5.3: a local-use order before a reserved management.
        let err = decode_values(&[0u8; 16], spd_template(t(0, 3), 192, 1), None, 1)
            .expect_err("must reject");
        assert_damaged(err, &["missing-value management 3", "reserved"]);
        // 5.3: a local-use splitting method before a reserved order.
        let err = decode_values(&[0u8; 16], spd_template(t(200, 0), 4, 1), None, 1)
            .expect_err("must reject");
        assert_damaged(err, &["spatial-differencing order 4", "reserved"]);
        // 5.2: a local-use splitting method before a reserved management.
        let err = decode_values(
            &[0u8; 8],
            DataRepresentationTemplate::Complex(t(200, 3)),
            None,
            1,
        )
        .expect_err("must reject");
        assert_damaged(err, &["missing-value management 3", "reserved"]);
        // Local use in every field is still not read.
        let err = decode_values(&[0u8; 16], spd_template(t(200, 200), 192, 1), None, 1)
            .expect_err("must reject");
        assert_unread(err, &["spatial-differencing order 192", "local use"]);
    }

    #[test]
    fn spatial_diff_rejects_out_of_range_octet_width() {
        let t = ComplexPackingTemplate {
            num_groups: 1,
            group_length_last: 1,
            ..complex_template_base()
        };
        // 0 octets leave the minimum no magnitude bit: damage. 5 to 8 are 40
        // to 64 bits, which `read_bits` does not serve; wider is damage
        // (#2155).
        for (octets, unsupported) in [(0u8, false), (5, true), (8, true), (9, false)] {
            let err = decode_values(&[0u8; 16], spd_template(t, 1, octets), None, 1)
                .expect_err("must reject octet width");
            assert_eq!(
                matches!(err, FieldglassError::UnsupportedSection(_)),
                unsupported,
                "octets {octets}: {err:?}"
            );
            assert_eq!(
                matches!(err.kind(), FieldglassError::Parse(_)),
                !unsupported,
                "octets {octets}: {err:?}"
            );
            assert!(
                err.to_string().contains("extra descriptor"),
                "octets {octets}: {err}",
            );
        }
    }

    #[test]
    fn spatial_diff_inherits_complex_envelope_restrictions() {
        // A reserved missing-value-management value is rejected by the shared
        // group decoder even via the 5.3 path.
        let t = ComplexPackingTemplate {
            num_groups: 1,
            missing_value_management: 3,
            group_length_last: 1,
            ..complex_template_base()
        };
        // Extras consume the first 2 octets; the group decode then trips on
        // the reserved management value.
        let err = decode_values(&[0u8; 16], spd_template(t, 1, 1), None, 1)
            .expect_err("must reject reserved management");
        assert_damaged(err, &["missing-value management", "reserved"]);
    }

    #[test]
    fn spatial_diff_order1_skips_missing_in_recurrence() {
        // Order 1, management 1, width 4 (offset 15 = missing). Packed
        // offsets: [15, 0, 4, 15, 0]. The seed (ival1 = 10) lands on the
        // first *non-missing* slot; each later non-missing point recurses on
        // the nearest previous non-missing value (bias = +1):
        //   [None, 10, 4+10+1 = 15, None, 0+15+1 = 16].
        let t = ComplexPackingTemplate {
            num_groups: 1,
            group_length_last: 5,
            missing_value_management: 1,
            ..complex_template_base()
        };
        let payload = pack_spd(
            &[10, 0x01],
            &[
                &[(0, 8)],
                &[(4, 4)],
                &[(0, 8)],
                &[(15, 4), (0, 4), (4, 4), (15, 4), (0, 4)],
            ],
        );
        let decoded = decode_values(&payload, spd_template(t, 1, 1), None, 5).expect("decode");
        assert_eq!(
            decoded,
            vec![None, Some(10.0), Some(15.0), None, Some(16.0)],
        );
    }

    #[test]
    fn spatial_diff_seeds_short_fields_without_error() {
        // A field with fewer points than the differencing order just seeds
        // what exists, as eccodes' post-process does: one point, order 2 →
        // the point takes ival1.
        let t = ComplexPackingTemplate {
            num_groups: 1,
            group_length_last: 1,
            ..complex_template_base()
        };
        let payload = pack_spd(&[5, 8, 3], &[&[(0, 8)], &[(0, 4)], &[(0, 8)]]);
        let decoded = decode_values(&payload, spd_template(t, 2, 1), None, 1).expect("decode");
        assert_eq!(decoded, vec![Some(5.0)]);
    }

    #[test]
    fn spatial_diff_order2_skips_missing_in_recurrence() {
        // Order 2, management 1, width 4. Packed offsets:
        // [15, 0, 0, 2, 15]. Seeds ival1 = 5 and ival2 = 8 land on the first
        // two non-missing slots; the recurrence (bias = +3) then gives
        // 2 + 3 + 2·8 − 5 = 16 for the next non-missing point:
        //   [None, 5, 8, 16, None].
        let t = ComplexPackingTemplate {
            num_groups: 1,
            group_length_last: 5,
            missing_value_management: 1,
            ..complex_template_base()
        };
        let payload = pack_spd(
            &[5, 8, 3],
            &[
                &[(0, 8)],
                &[(4, 4)],
                &[(0, 8)],
                &[(15, 4), (0, 4), (0, 4), (2, 4), (15, 4)],
            ],
        );
        let decoded = decode_values(&payload, spd_template(t, 2, 1), None, 5).expect("decode");
        assert_eq!(decoded, vec![None, Some(5.0), Some(8.0), Some(16.0), None],);
    }

    fn ieee_template(precision: u8) -> DataRepresentationTemplate {
        DataRepresentationTemplate::Ieee(crate::drs::IeeePackingTemplate { precision })
    }

    #[test]
    fn ieee_packing_decodes_32bit_no_bitmap() {
        let values = [-1.5f32, 0.0, 273.15, 1e6];
        let payload: Vec<u8> = values.iter().flat_map(|v| v.to_be_bytes()).collect();
        let decoded = decode_values(&payload, ieee_template(1), None, 4).expect("decode");
        let got: Vec<f64> = decoded.into_iter().map(|v| v.unwrap()).collect();
        for (g, w) in got.iter().zip(values.iter()) {
            assert!((g - *w as f64).abs() < 1e-6, "got {g}, want {w}");
        }
    }

    #[test]
    fn ieee_packing_decodes_64bit_no_bitmap() {
        let values = [-1.5f64, 0.0, 273.15, 1e12, f64::MAX];
        let payload: Vec<u8> = values.iter().flat_map(|v| v.to_be_bytes()).collect();
        let decoded = decode_values(&payload, ieee_template(2), None, 5).expect("decode");
        let got: Vec<f64> = decoded.into_iter().map(|v| v.unwrap()).collect();
        assert_eq!(got, values);
    }

    #[test]
    fn ieee_packing_honors_bitmap() {
        // Two present 32-bit values spread across a 4-point grid.
        let payload: Vec<u8> = [10.0f32, 20.0]
            .iter()
            .flat_map(|v| v.to_be_bytes())
            .collect();
        let bitmap = [false, true, false, true];
        let decoded = decode_values(&payload, ieee_template(1), Some(&bitmap), 4).expect("decode");
        assert_eq!(decoded, vec![None, Some(10.0), None, Some(20.0)]);
    }

    #[test]
    fn ieee_packing_rejects_128bit_precision() {
        let err = decode_values(&[0u8; 16], ieee_template(3), None, 1).expect_err("must reject");
        assert_unread(err, &["5.4", "128"]);
    }

    /// Code Table 5.7 defines 1, 2 and 3 and has no local-use range: 0 and 4
    /// to 254 are reserved, which is damage, and missing (255) leaves the
    /// width of every value unknown, which is damage too (#1061).
    #[test]
    fn ieee_packing_classes_each_undefined_precision() {
        for precision in [0, 4, 192, 254] {
            let err = decode_values(&[0u8; 16], ieee_template(precision), None, 1)
                .expect_err("must reject");
            assert_damaged(err, &["precision", "reserved", "Code Table 5.7"]);
        }
        let err = decode_values(&[0u8; 16], ieee_template(255), None, 1).expect_err("must reject");
        assert_damaged(err, &["precision", "coded missing (255"]);
    }

    #[test]
    fn ieee_packing_rejects_short_payload() {
        // Need 2 × 8 bytes for two 64-bit values; supply only 8.
        let payload = [0u8; 8];
        assert!(decode_values(&payload, ieee_template(2), None, 2).is_err());
    }

    #[test]
    fn ieee_packing_rejects_bitmap_length_mismatch() {
        let payload: Vec<u8> = 1.0f32.to_be_bytes().to_vec();
        let bitmap = [true]; // claims 1 point, caller asks for 5
        assert!(decode_values(&payload, ieee_template(1), Some(&bitmap), 5).is_err());
    }

    // -----------------------------------------------------------------
    // PNG packing (template 5.41)
    // -----------------------------------------------------------------

    fn png_template(r: f32, e: i16, d: i16, bits: u8) -> DataRepresentationTemplate {
        DataRepresentationTemplate::Png(PngPackingTemplate {
            reference_value: r,
            binary_scale_factor: e,
            decimal_scale_factor: d,
            bits_per_value: bits,
            original_field_type: 0,
        })
    }

    /// Encode `samples` (the raw PNG image bytes — big-endian for 16-bit) as a
    /// grayscale PNG, mirroring how eccodes lays the packed integers out in §7.
    fn encode_png_gray(samples: &[u8], width: u32, height: u32, depth: png::BitDepth) -> Vec<u8> {
        let mut out = Vec::new();
        {
            let mut enc = png::Encoder::new(&mut out, width, height);
            enc.set_color(png::ColorType::Grayscale);
            enc.set_depth(depth);
            let mut writer = enc.write_header().expect("png header");
            writer.write_image_data(samples).expect("png data");
            writer.finish().expect("png finish");
        }
        out
    }

    #[test]
    fn png_packing_decodes_8bit_grayscale_no_bitmap() {
        // 4 values in a 4×1 8-bit grayscale image; R = 300, E = 0, D = 0 →
        // value = 300 + X.
        let png = encode_png_gray(&[0, 5, 10, 250], 4, 1, png::BitDepth::Eight);
        let decoded = decode_values(&png, png_template(300.0, 0, 0, 8), None, 4).expect("decode");
        assert_eq!(
            decoded,
            vec![Some(300.0), Some(305.0), Some(310.0), Some(550.0)],
        );
    }

    #[test]
    fn png_packing_decodes_16bit_grayscale() {
        // 13-bit values need a 16-bit grayscale image (2 bytes/value), the same
        // layout as the `png_eta_lambert` fixture. R = 100 → value = 100 + X.
        let values: [u16; 4] = [0, 1, 4000, 8191];
        let bytes: Vec<u8> = values.iter().flat_map(|v| v.to_be_bytes()).collect();
        let png = encode_png_gray(&bytes, 2, 2, png::BitDepth::Sixteen);
        let decoded = decode_values(&png, png_template(100.0, 0, 0, 13), None, 4).expect("decode");
        assert_eq!(
            decoded,
            vec![Some(100.0), Some(101.0), Some(4100.0), Some(8291.0)],
        );
    }

    #[test]
    fn png_packing_applies_reference_and_scale_factors() {
        // R = 0, E = -1 (×0.5), D = 1 (×0.1): value = (X·0.5)·0.1 = X·0.05.
        let png = encode_png_gray(&[0, 2, 20], 3, 1, png::BitDepth::Eight);
        let decoded = decode_values(&png, png_template(0.0, -1, 1, 8), None, 3).expect("decode");
        let got: Vec<f64> = decoded.into_iter().map(Option::unwrap).collect();
        for (g, w) in got.iter().zip([0.0, 0.1, 1.0]) {
            assert!((g - w).abs() < 1e-9, "got {g}, want {w}");
        }
    }

    #[test]
    fn png_packing_constant_field_no_stream() {
        // bits_per_value == 0 → no PNG is written; every point equals R · 10^-D.
        let decoded = decode_values(&[], png_template(7.0, 0, 1, 0), None, 5).expect("decode");
        assert_eq!(decoded.len(), 5);
        for v in decoded {
            assert!((v.unwrap() - 0.7).abs() < 1e-9);
        }
    }

    #[test]
    fn png_packing_honors_bitmap() {
        // Three present values across a 5-point grid; the image holds exactly
        // the three present pixels.
        let png = encode_png_gray(&[1, 2, 3], 3, 1, png::BitDepth::Eight);
        let bitmap = [true, false, true, false, true];
        let decoded =
            decode_values(&png, png_template(0.0, 0, 0, 8), Some(&bitmap), 5).expect("decode");
        assert_eq!(decoded, vec![Some(1.0), None, Some(2.0), None, Some(3.0)]);
    }

    #[test]
    fn png_packing_rejects_pixel_count_mismatch() {
        // The image holds 4 pixels but the grid declares 6 points.
        let png = encode_png_gray(&[0; 4], 4, 1, png::BitDepth::Eight);
        let err =
            decode_values(&png, png_template(0.0, 0, 0, 8), None, 6).expect_err("must reject");
        assert!(err.to_string().contains("pixels"), "got: {err}");
    }

    #[test]
    fn png_packing_names_one_value_in_the_singular() {
        let png = encode_png_gray(&[0; 4], 4, 1, png::BitDepth::Eight);
        let err =
            decode_values(&png, png_template(0.0, 0, 0, 8), None, 1).expect_err("must reject");
        assert_eq!(
            err.to_string(),
            "parse error: PNG packing: image holds 4 pixels but 1 value is required"
        );
    }

    #[test]
    fn png_packing_rejects_unexpected_color_type() {
        // An RGB image (3 bytes/pixel) where the template expects 1 byte/value:
        // the bytes-per-pixel disagree, so decode rejects rather than misreads.
        let mut out = Vec::new();
        {
            let mut enc = png::Encoder::new(&mut out, 2, 2);
            enc.set_color(png::ColorType::Rgb);
            enc.set_depth(png::BitDepth::Eight);
            let mut writer = enc.write_header().expect("png header");
            writer.write_image_data(&[0u8; 12]).expect("png data");
            writer.finish().expect("png finish");
        }
        let err =
            decode_values(&out, png_template(0.0, 0, 0, 8), None, 4).expect_err("must reject");
        assert!(err.to_string().contains("bytes"), "got: {err}");
    }

    #[test]
    fn png_packing_rejects_malformed_stream() {
        let err = decode_values(b"not a png", png_template(0.0, 0, 0, 8), None, 4)
            .expect_err("must reject");
        assert!(err.to_string().contains("PNG packing"), "got: {err}");
    }

    #[test]
    fn png_packing_rejects_bits_above_32() {
        let err =
            decode_values(&[], png_template(0.0, 0, 0, 33), None, 4).expect_err("must reject");
        assert_unread(err, &["PNG packing: bits_per_value of 33 bits"]);
    }

    // -----------------------------------------------------------------
    // CCSDS / AEC packing (template 5.42)
    //
    // The whole-message decode is cross-checked against the committed eccodes
    // oracle in `tests/decode_ccsds.rs`. These unit tests use short streams
    // from `fieldglass-aec`'s conformance corpus (written by libaec's encoder,
    // with libaec's decoded output pinned by SHA-256 in its manifest) to pin
    // the GRIB2 rules on their own: the scaling, SIGNED masking, PAD_RSI
    // clearing, and the error mapping. The expected integers are libaec's
    // output for each stream, read from the bytes the manifest digests.
    // -----------------------------------------------------------------

    /// `opt_b16_pp_msb_u_split_k2` from `fieldglass-aec`'s corpus: 16 bits,
    /// block 16, RSI 2, flags 12 (PREPROCESS | MSB), 73 samples. libaec's
    /// output digests to `54999c93…dcdc197`: the pattern 1, 0, 7, 0 repeated.
    const AEC_U16: [u8; 46] = [
        0x30, 0x00, 0x1a, 0x3a, 0x3a, 0x3a, 0x2e, 0xae, 0xae, 0xae, 0x9e, 0x8e, 0x8e, 0x8e, 0x8a,
        0xea, 0xea, 0xea, 0xe9, 0x80, 0x00, 0xd1, 0xd1, 0xd1, 0xd1, 0x75, 0x75, 0x75, 0x74, 0xf4,
        0x74, 0x74, 0x74, 0x57, 0x57, 0x57, 0x57, 0x48, 0x00, 0x06, 0x20, 0x71, 0x03, 0xff, 0xfe,
        0x00,
    ];

    fn aec_u16_samples() -> Vec<f64> {
        (0..73).map(|i| [1.0, 0.0, 7.0, 0.0][i % 4]).collect()
    }

    /// `opt_b16_pp_msb_s_split_k1`: 16 bits, block 16, RSI 2, flags 13
    /// (SIGNED | PREPROCESS | MSB), 73 samples. libaec's 16-bit output
    /// (`70720af0…dcbeb9a6`) is 0x8000, 0x8000, 0x8003, 0x8000 repeated: the
    /// signed samples -32768 and -32765, whose n-bit patterns are 32768 and
    /// 32771. The codec hands them over sign-extended to 32 bits.
    const AEC_S16: [u8; 34] = [
        0x28, 0x00, 0x0a, 0x74, 0xe9, 0xd2, 0xcc, 0xcc, 0xb4, 0xe9, 0xd3, 0xa4, 0xcc, 0xcc, 0xa0,
        0x00, 0x29, 0xd3, 0xa7, 0x4b, 0x33, 0x32, 0xd3, 0xa7, 0x4e, 0x93, 0x33, 0x31, 0x80, 0x00,
        0x88, 0x38, 0x83, 0xfe,
    ];

    fn aec_template(flags: u8, block: u8, rsi: u16, r: f32, e: i16) -> DataRepresentationTemplate {
        DataRepresentationTemplate::Ccsds(CcsdsPackingTemplate {
            reference_value: r,
            binary_scale_factor: e,
            decimal_scale_factor: 0,
            bits_per_value: 16,
            original_field_type: 0,
            ccsds_flags: flags,
            block_size: block,
            reference_sample_interval: rsi,
        })
    }

    fn present(values: Vec<Option<f64>>) -> Vec<f64> {
        values.into_iter().map(|v| v.expect("present")).collect()
    }

    #[test]
    fn ccsds_packing_decodes_a_libaec_stream_and_scales_it() {
        let decoded =
            decode_values(&AEC_U16, aec_template(12, 16, 2, 0.0, 0), None, 73).expect("decode");
        assert_eq!(present(decoded), aec_u16_samples());

        // (R + X·2^E)·10^-D with R = 10, E = 1: every value is 10 + 2X.
        let decoded =
            decode_values(&AEC_U16, aec_template(12, 16, 2, 10.0, 1), None, 73).expect("decode");
        let want: Vec<f64> = aec_u16_samples().iter().map(|x| 10.0 + 2.0 * x).collect();
        assert_eq!(present(decoded), want);
    }

    #[test]
    fn ccsds_packing_takes_a_signed_sample_as_its_n_bit_pattern() {
        // ADR-0012 decision 5 (Q5): X = sample & mask(n). Without the mask the
        // sign-extended -32768 would scale as 4,294,934,528.
        let decoded =
            decode_values(&AEC_S16, aec_template(13, 16, 2, 0.0, 0), None, 73).expect("decode");
        let want: Vec<f64> = (0..73)
            .map(|i| [32768.0, 32768.0, 32771.0, 32768.0][i % 4])
            .collect();
        assert_eq!(present(decoded), want);
    }

    #[test]
    fn ccsds_packing_clears_pad_rsi_before_decoding() {
        // ADR-0012 decision 5 (D1). The stream has no RSI padding and spans
        // five intervals, so honoring the flag reads the wrong bits: the codec
        // on its own must disagree, or this test would not be testing the rule.
        let honored = fieldglass_aec::Params::new(
            16,
            16,
            2,
            fieldglass_aec::Flags::from_bits_truncate(12 | 32),
        )
        .expect("valid parameters");
        let mut out = [0u8; 146];
        let codec = fieldglass_aec::decode_to_bytes(&AEC_U16, &honored, &mut out);
        let want: Vec<u8> = aec_u16_samples()
            .iter()
            .flat_map(|&x| (x as u16).to_be_bytes())
            .collect();
        assert!(
            codec.is_err() || out[..] != want[..],
            "PAD_RSI changed nothing"
        );

        let decoded = decode_values(&AEC_U16, aec_template(12 | 32, 16, 2, 0.0, 0), None, 73)
            .expect("decode");
        assert_eq!(present(decoded), aec_u16_samples());
    }

    #[test]
    fn ccsds_packing_ignores_the_byte_layout_flags() {
        // MSB and 3BYTE only choose libaec's output bytes, which the reader
        // never sees: clearing MSB, or setting 3BYTE, decodes the same values.
        for flags in [8, 12 | 2, 8 | 2] {
            let decoded = decode_values(&AEC_U16, aec_template(flags, 16, 2, 0.0, 0), None, 73)
                .unwrap_or_else(|e| panic!("flags {flags}: {e}"));
            assert_eq!(present(decoded), aec_u16_samples(), "flags {flags}");
        }
    }

    #[test]
    fn ccsds_packing_honors_bitmap() {
        // 73 present values across a 74-point grid, the second point missing.
        let mut bitmap = vec![true; 74];
        bitmap[1] = false;
        let decoded = decode_values(&AEC_U16, aec_template(12, 16, 2, 0.0, 0), Some(&bitmap), 74)
            .expect("decode");
        let mut want: Vec<Option<f64>> = aec_u16_samples().into_iter().map(Some).collect();
        want.insert(1, None);
        assert_eq!(decoded, want);
    }

    #[test]
    fn ccsds_packing_asks_for_the_present_count_only() {
        // The first 40 samples of the stream are a valid field of 40: the
        // codec stops at the count and never reads the rest.
        let decoded =
            decode_values(&AEC_U16, aec_template(12, 16, 2, 0.0, 0), None, 40).expect("decode");
        assert_eq!(present(decoded), aec_u16_samples()[..40]);
    }

    #[test]
    fn ccsds_packing_refuses_a_truncated_stream() {
        // Never a zero-filled tail (ADR-0012 decision 4, Q4).
        // Damage, so `Parse`, not a valid stream this build lacks (#1061).
        let err = decode_values(&AEC_U16[..20], aec_template(12, 16, 2, 0.0, 0), None, 73)
            .expect_err("must reject");
        assert!(
            matches!(err.kind(), FieldglassError::Parse(_)),
            "expected Parse, got: {err:?}"
        );
        assert!(err.to_string().contains("CCSDS packing"), "got: {err}");
    }

    #[test]
    fn ccsds_packing_refuses_a_grid_its_stream_cannot_code_up_front() {
        // 20 bytes of 12-bit samples (a 4-bit identifier) in blocks of 16
        // code at most ⌊64·160 / 10⌋ = 1024 blocks, 16,384 values: one more
        // is refused before the output is reserved, with the same error kind
        // the codec gives a truncated stream (#975).
        let template = aec_template(12, 16, 2, 0.0, 0);
        let err =
            decode_values(&AEC_U16[..20], template.clone(), None, 16_385).expect_err("must reject");
        assert!(
            matches!(err.kind(), FieldglassError::Parse(m)
                if m.contains("§7 holds 20 bytes, which code at most 16384 values, but 16385")),
            "got: {err:?}"
        );
        // At the bound the codec decides, and finds the stream short.
        let err = decode_values(&AEC_U16[..20], template, None, 16_384).expect_err("short");
        assert!(err.to_string().contains("AEC decode failed"), "got: {err}");
    }

    #[test]
    fn ccsds_packing_maps_a_refused_parameter_set_to_parse() {
        // An odd block size, an RSI above libaec's 4096, and the restricted set
        // at 6 bits: each an `AecError` from `Params::new`, and each surfaced as
        // an undecodable message rather than a panic. None is a parameter set
        // CCSDS 121.0-B-3 defines, so each is damage, `Parse` (#1061).
        let odd_block = aec_template(12, 7, 2, 0.0, 0);
        let long_rsi = aec_template(12, 16, 4097, 0.0, 0);
        let restricted = DataRepresentationTemplate::Ccsds(CcsdsPackingTemplate {
            reference_value: 0.0,
            binary_scale_factor: 0,
            decimal_scale_factor: 0,
            bits_per_value: 6,
            original_field_type: 0,
            ccsds_flags: 16,
            block_size: 16,
            reference_sample_interval: 2,
        });
        for template in [odd_block, long_rsi, restricted] {
            let err = decode_values(&AEC_U16, template, None, 73).expect_err("must reject");
            assert!(
                matches!(err.kind(), FieldglassError::Parse(_)),
                "expected Parse, got: {err:?}"
            );
        }
    }

    #[test]
    fn ccsds_scale_sink_masks_runs_and_never_outgrows_the_grid() {
        use fieldglass_aec::Sink;
        let mut sink = ScaleSink {
            out: Vec::new(),
            room: 5,
            mask: sample_mask(16),
            scaling: packing_scaling(0.0, 0, 0),
        };
        // A run of a sign-extended -32768, then more than the grid holds.
        sink.repeat(0xFFFF_8000, 2);
        sink.samples(&[1, 0xFFFF_FFFF, 3, 4]);
        sink.repeat(9, usize::MAX);
        assert_eq!(sink.out, [32768.0, 32768.0, 1.0, 65535.0, 3.0]);
        assert_eq!(sink.room, 0);
    }

    #[test]
    fn ccsds_sample_mask_covers_every_width() {
        assert_eq!(sample_mask(1), 1);
        assert_eq!(sample_mask(12), 0x0FFF);
        assert_eq!(sample_mask(24), 0x00FF_FFFF);
        assert_eq!(sample_mask(32), u32::MAX);
    }

    fn ccsds_template(r: f32, e: i16, d: i16, bits: u8) -> DataRepresentationTemplate {
        DataRepresentationTemplate::Ccsds(CcsdsPackingTemplate {
            reference_value: r,
            binary_scale_factor: e,
            decimal_scale_factor: d,
            bits_per_value: bits,
            original_field_type: 0,
            ccsds_flags: 0x0e,
            block_size: 32,
            reference_sample_interval: 128,
        })
    }

    #[test]
    fn ccsds_packing_constant_field_no_stream() {
        // bits_per_value == 0 → §7 is empty; every present point equals R
        // verbatim (eccodes `grid_ccsds` semantics — no 10^-D factor).
        let decoded = decode_values(&[], ccsds_template(7.0, 0, 1, 0), None, 5).expect("decode");
        assert_eq!(decoded, vec![Some(7.0); 5]);
    }

    #[test]
    fn ccsds_packing_constant_field_honors_bitmap() {
        let bitmap = [true, false, true, false, true];
        let decoded =
            decode_values(&[], ccsds_template(3.5, 0, 0, 0), Some(&bitmap), 5).expect("decode");
        assert_eq!(decoded, vec![Some(3.5), None, Some(3.5), None, Some(3.5)],);
    }

    #[test]
    fn ccsds_packing_rejects_bits_above_32() {
        // Damage, not a width this build does not read: CCSDS 121.0-B allows
        // at most 32 bits a sample (#2155).
        for bits in [33, 64] {
            let err = decode_values(&[], ccsds_template(0.0, 0, 0, bits), None, 4)
                .expect_err("must reject");
            assert!(
                matches!(err.kind(), FieldglassError::Parse(_)),
                "got: {err:?}"
            );
            assert!(
                err.to_string().contains("exceeds the 32 bits"),
                "got: {err}"
            );
        }
    }

    #[test]
    fn ccsds_packing_degrades_on_malformed_stream() {
        // A payload that ends before the field does must surface as a
        // recoverable `Parse` error (graceful degradation, and damage, #1061),
        // never a panic. (Arbitrary bytes are not enough: the codec stops at
        // the count, and 17 bytes of text can hold 8 valid-looking samples.)
        let err = decode_values(
            b"not an aec stream",
            ccsds_template(0.0, 0, 0, 16),
            None,
            4096,
        )
        .expect_err("must reject");
        assert!(
            matches!(err.kind(), FieldglassError::Parse(_)),
            "expected Parse, got: {err:?}"
        );
        assert!(err.to_string().contains("CCSDS packing"), "got: {err}");
    }

    // -----------------------------------------------------------------
    // JPEG 2000 packing (template 5.40)
    //
    // The §7 codestream is decoded by `rust_j2k`; the happy path is
    // cross-checked against the committed eccodes oracle in
    // `tests/decode_jpeg2000.rs`. These unit tests cover the branches that
    // don't need a real codestream — the constant-field shortcut, the
    // bits-per-value guard, and the graceful-degradation guardrail.
    // -----------------------------------------------------------------

    fn jpeg2000_template(r: f32, e: i16, d: i16, bits: u8) -> DataRepresentationTemplate {
        DataRepresentationTemplate::Jpeg2000(Jpeg2000PackingTemplate {
            reference_value: r,
            binary_scale_factor: e,
            decimal_scale_factor: d,
            bits_per_value: bits,
            original_field_type: 0,
            type_of_compression_used: 0,
            target_compression_ratio: 255,
        })
    }

    #[test]
    fn jpeg2000_packing_constant_field_no_stream() {
        // bits_per_value == 0 → §7 is empty; every present point equals R
        // verbatim (eccodes `grid_jpeg` semantics — no 10^-D factor).
        let decoded = decode_values(&[], jpeg2000_template(7.0, 0, 1, 0), None, 5).expect("decode");
        assert_eq!(decoded, vec![Some(7.0); 5]);
    }

    #[test]
    fn jpeg2000_packing_constant_field_honors_bitmap() {
        let bitmap = [true, false, true, false, true];
        let decoded =
            decode_values(&[], jpeg2000_template(3.5, 0, 0, 0), Some(&bitmap), 5).expect("decode");
        assert_eq!(decoded, vec![Some(3.5), None, Some(3.5), None, Some(3.5)]);
    }

    #[test]
    fn jpeg2000_packing_rejects_bits_above_32() {
        let err =
            decode_values(&[], jpeg2000_template(0.0, 0, 0, 33), None, 4).expect_err("must reject");
        assert_unread(err, &["JPEG 2000 packing: bits_per_value of 33 bits"]);
    }

    #[test]
    fn jpeg2000_packing_degrades_on_malformed_stream() {
        // A non-J2K payload must surface as a recoverable `Parse` error
        // (graceful degradation, and damage, #1061), never a panic.
        let err = decode_values(
            b"not a j2k stream",
            jpeg2000_template(0.0, 0, 0, 16),
            None,
            8,
        )
        .expect_err("must reject");
        assert!(
            matches!(err.kind(), FieldglassError::Parse(_)),
            "expected Parse, got: {err:?}"
        );
        assert!(err.to_string().contains("JPEG 2000 packing"), "got: {err}");
    }

    #[test]
    fn jpeg2000_packing_rejects_multi_component_codestream() {
        // `grid_jpeg` is one scalar grid, so a codestream carrying more than
        // one component is not this field. Reading the first plane as the
        // values would misreport it, so the decode must reject instead. The
        // fixture is a 4x2 three-component (RGB) codestream — see
        // `tests/fixtures/NOTICE.md`.
        let codestream =
            include_bytes!("../tests/fixtures/jpeg2000_three_component.j2k").as_slice();
        let err = decode_values(codestream, jpeg2000_template(0.0, 0, 0, 8), None, 8)
            .expect_err("must reject");
        assert!(
            matches!(err.kind(), FieldglassError::Parse(_)),
            "expected Parse, got: {err:?}"
        );
        assert!(
            err.to_string().contains("3 components"),
            "error names the component count, got: {err}"
        );
    }

    #[test]
    fn unsupported_template_yields_unsupported_error() {
        // 50 is unassigned in WMO Code Table 5.0 (40/41/42 all decode now).
        let template = DataRepresentationTemplate::Unsupported(50);
        let err = decode_values(&[], template, None, 0).expect_err("must reject");
        assert!(err.to_string().contains("template 5.50"));
    }

    #[test]
    fn parse_data_section_body_strips_header() {
        // Construct a §7 with 5-byte header + 4-byte body.
        let mut buf: Vec<u8> = Vec::new();
        buf.extend_from_slice(&9u32.to_be_bytes());
        buf.push(DS_SECTION_NUMBER);
        buf.extend_from_slice(&[0xDE, 0xAD, 0xBE, 0xEF]);
        let header = parse_section_header(&buf).unwrap();
        let body = parse_data_section_body(&buf, header).expect("body");
        assert_eq!(body, &[0xDE, 0xAD, 0xBE, 0xEF]);
    }

    #[test]
    fn parse_data_section_body_rejects_wrong_section_number() {
        let mut buf: Vec<u8> = Vec::new();
        buf.extend_from_slice(&5u32.to_be_bytes());
        buf.push(5); // claim §5
        let header = parse_section_header(&buf).unwrap();
        assert!(parse_data_section_body(&buf, header).is_err());
    }

    #[test]
    fn parse_data_section_body_rejects_length_below_header() {
        // Section header parser refuses a declared length below the 5-byte
        // preamble, so the §7-specific length check is only reachable when
        // we hand-build a `SectionHeader` with a too-small length. This pins
        // the defensive guard in `parse_data_section_body`.
        let buf = [0u8; 5];
        let header = SectionHeader {
            length: 4,
            number: DS_SECTION_NUMBER,
        };
        let err = parse_data_section_body(&buf, header).expect_err("must reject");
        assert!(
            err.to_string().contains("DS section length"),
            "error names DS length shortfall, got: {err}",
        );
    }

    #[test]
    fn parse_data_section_body_rejects_length_exceeding_buffer() {
        // Declared length is fine on its own but the supplied buffer is
        // shorter — the bounds check must reject before we slice the body.
        let mut buf: Vec<u8> = Vec::new();
        buf.extend_from_slice(&100u32.to_be_bytes());
        buf.push(DS_SECTION_NUMBER);
        let header = parse_section_header(&buf).unwrap();
        let err = parse_data_section_body(&buf, header).expect_err("must reject");
        assert!(
            err.to_string().contains("DS declares length"),
            "error names declared-length overshoot, got: {err}",
        );
    }

    fn second_order_template(num_groups: u32, boustrophedonic: bool) -> SecondOrderPackingTemplate {
        SecondOrderPackingTemplate {
            reference_value: 5.0,
            binary_scale_factor: 0,
            decimal_scale_factor: 0,
            bits_per_value: 8,
            width_of_first_order_values: 8,
            num_groups,
            num_second_order_packed_values: 0,
            width_of_widths: 4,
            width_of_lengths: 8,
            boustrophedonic,
            order_of_spd: 0,
            width_of_spd: 0,
            spd_seeds: vec![],
            spd_bias: 0,
        }
    }

    #[test]
    fn second_order_ng0_is_constant_field() {
        // NG == 0: §7 carries no data, every point is R · 10^-D.
        let t = DataRepresentationTemplate::SecondOrder(second_order_template(0, false));
        let decoded = decode_values(&[], t, None, 4).expect("decode");
        assert_eq!(decoded, vec![Some(5.0); 4]);
    }

    #[test]
    fn second_order_decodes_single_group_zero_width() {
        // One zero-width group of 4 points, orderOfSPD=0, widthOfFirstOrder=8,
        // firstOrderValues[0]=7 → every point decodes to R + 7 = 12.
        let mut t = second_order_template(1, false);
        t.width_of_widths = 8;
        t.num_second_order_packed_values = 4;
        // §7: groupWidths[0]=0 (1 byte), groupLengths[0]=4 (1 byte),
        // firstOrderValues[0]=7 (1 byte). No second-order stream (width 0).
        let payload = vec![0u8, 4u8, 7u8];
        let template = DataRepresentationTemplate::SecondOrder(t);
        let decoded = decode_values(&payload, template, None, 4).expect("decode");
        assert_eq!(decoded, vec![Some(12.0); 4]);
    }

    #[test]
    fn undo_boustrophedonic_reverses_odd_rows() {
        // 2 columns × 3 rows: rows 1 (odd) reversed, rows 0 and 2 untouched.
        let template = DataRepresentationTemplate::SecondOrder(second_order_template(1, true));
        let mut v: Vec<Option<f64>> = (0..6).map(|i| Some(i as f64)).collect();
        undo_second_order_boustrophedonic(&mut v, &template, StoredRuns::Uniform(2));
        let got: Vec<f64> = v.into_iter().map(|x| x.unwrap()).collect();
        // row0 [0,1] kept; row1 [2,3]→[3,2]; row2 [4,5] kept.
        assert_eq!(got, vec![0.0, 1.0, 3.0, 2.0, 4.0, 5.0]);
    }

    #[test]
    fn undo_boustrophedonic_is_noop_when_flag_clear() {
        let template = DataRepresentationTemplate::SecondOrder(second_order_template(1, false));
        let mut v: Vec<Option<f64>> = (0..6).map(|i| Some(i as f64)).collect();
        let before = v.clone();
        undo_second_order_boustrophedonic(&mut v, &template, StoredRuns::Uniform(2));
        assert_eq!(v, before);
    }

    #[test]
    fn undo_boustrophedonic_is_noop_for_other_templates() {
        let template = simple_template(0.0, 0, 0, 8);
        let mut v: Vec<Option<f64>> = (0..6).map(|i| Some(i as f64)).collect();
        let before = v.clone();
        undo_second_order_boustrophedonic(&mut v, &template, StoredRuns::Uniform(2));
        assert_eq!(v, before);
    }

    /// [`is_constant_field`] names exactly the templates whose decode reads
    /// nothing from §7 (#2267): each it names decodes an empty §7 to one value
    /// at every point, and each it does not, given the same empty §7, is
    /// refused or is not constant. A complex field of one group 0 bits wide
    /// is among the second: its one value comes from the group §7 states.
    #[test]
    fn a_constant_field_is_one_whose_decode_reads_nothing_from_section_7() {
        let complex = |num_groups| ComplexPackingTemplate {
            num_groups,
            ..complex_template_base()
        };
        let constant = [
            simple_template(7.0, 0, 1, 0),
            matrix_template(0, 0),
            log_template(1.0, 0, 0, 0, 0.0),
            jpeg2000_template(7.0, 0, 0, 0),
            png_template(7.0, 0, 1, 0),
            ccsds_template(7.0, 0, 0, 0),
            DataRepresentationTemplate::Complex(complex(0)),
            spd_template(complex(0), 2, 2),
            DataRepresentationTemplate::SecondOrder(second_order_template(0, false)),
        ];
        for template in constant {
            assert!(is_constant_field(&template), "{template:?}");
            let values = decode_values(&[], template.clone(), None, 4).expect("decodes");
            assert_eq!(values.len(), 4, "{template:?}");
            assert!(
                values.iter().all(|v| v.is_some() && *v == values[0]),
                "{template:?}"
            );
        }
        let not_constant = [
            simple_template(7.0, 0, 1, 8),
            matrix_template(1, 0),
            log_template(1.0, 0, 0, 8, 0.0),
            jpeg2000_template(7.0, 0, 0, 8),
            png_template(7.0, 0, 1, 8),
            ccsds_template(7.0, 0, 0, 8),
            DataRepresentationTemplate::Complex(ComplexPackingTemplate {
                group_width_bits: 0,
                group_length_bits: 0,
                group_length_last: 5,
                ..complex(1)
            }),
            spd_template(complex(1), 2, 2),
            DataRepresentationTemplate::SecondOrder(second_order_template(1, false)),
            ieee_template(1),
            run_length_template(8, 1, vec![0, 1], 0),
            DataRepresentationTemplate::Unsupported(7),
        ];
        for template in not_constant {
            assert!(!is_constant_field(&template), "{template:?}");
            let filled = decode_values(&[], template.clone(), None, 5)
                .is_ok_and(|v| v.iter().all(|x| x.is_some() && *x == v[0]));
            assert!(!filled, "{template:?}");
        }
    }
}

#[cfg(test)]
mod reduced_jpeg2000_tests {
    use super::*;
    use crate::section::parse_section_header;

    /// §7's payload and §5's JPEG 2000 template, read straight out of a
    /// committed fixture by walking its sections.
    ///
    /// The reader owns its bytes, so a test reaching the packing decoder
    /// directly has to find §5 and §7 itself. That is the point: the guard
    /// below is about the *codestream* disagreeing with the §3 grid, and no
    /// committed file does, so it is unreachable through
    /// `Grib2Reader::decode_message_raster_with` and would otherwise go
    /// untested — a mutation deleting it passed the whole suite.
    fn sections_of(fixture: &str) -> (Vec<u8>, Jpeg2000PackingTemplate) {
        let bytes = std::fs::read(std::path::Path::new("tests/fixtures").join(fixture))
            .unwrap_or_else(|e| panic!("read fixture {fixture}: {e}"));
        sections_of_bytes(&bytes)
    }

    /// Hold a refusal to ten times a real decode: `refuse` is timed against
    /// `decode_jpeg2000_packing` on the small committed 16×31 field,
    /// alternately (decode, refuse, decode, ...) for five runs each, the least
    /// of each, so a burst of load falls on both and a slow or instrumented
    /// runner moves both. The refusals stand in for decoding an image of tens
    /// of millions of samples, which takes seconds where they take
    /// microseconds. A decode too quick to measure would make the ceiling
    /// noise, so it is at least 1 ms, and a decode under 1 ms leaves the
    /// refusal that floor of 10 ms; the failure message prints the ceiling
    /// that was used.
    #[track_caller]
    fn assert_refusal_costs_little(what: &str, mut refuse: impl FnMut()) {
        let (payload, template) = sections_of("jpeg2000_regular_latlon.grib2");
        let mut decode = std::time::Duration::MAX;
        let mut refusal = std::time::Duration::MAX;
        for _ in 0..5 {
            let start = std::time::Instant::now();
            std::hint::black_box(
                decode_jpeg2000_packing(&payload, &template, None, 16 * 31).expect("decodes"),
            );
            decode = decode.min(start.elapsed());
            let start = std::time::Instant::now();
            refuse();
            refusal = refusal.min(start.elapsed());
        }
        let ceiling = decode.max(std::time::Duration::from_millis(1)) * 10;
        println!(
            "margin {}: {:.2}",
            what,
            ceiling.as_secs_f64() / refusal.as_secs_f64()
        );
        assert!(
            refusal <= ceiling,
            "{what} took {refusal:?}, over the {ceiling:?} that ten times a real decode \
             ({decode:?}, at least 1 ms) allows"
        );
    }

    /// [`sections_of`] over a message already in memory.
    fn sections_of_bytes(bytes: &[u8]) -> (Vec<u8>, Jpeg2000PackingTemplate) {
        let mut offset = 16usize;
        let mut template = None;
        let mut payload = None;
        while &bytes[offset..offset + 4] != b"7777" {
            let length =
                u32::from_be_bytes(bytes[offset..offset + 4].try_into().expect("4 bytes")) as usize;
            let section = &bytes[offset..offset + length];
            match bytes[offset + 4] {
                5 => {
                    let header = parse_section_header(section).expect("§5 header");
                    let drs =
                        crate::drs::parse_data_representation_with_header(section, header, None)
                            .expect("§5 parses");
                    template = drs.jpeg2000().cloned();
                }
                7 => {
                    let header = parse_section_header(section).expect("§7 header");
                    payload = Some(
                        parse_data_section_body(section, header)
                            .expect("§7 parses")
                            .to_vec(),
                    );
                }
                _ => {}
            }
            offset += length;
        }
        (
            payload.expect("the fixture has a §7"),
            template.expect("the fixture carries §5.40"),
        )
    }

    /// The §3 grid decides the coarse shape and the codestream is held to it.
    ///
    /// JPEG 2000 sizes a reduced level as `ceil(x1 / 2^r) - ceil(x0 / 2^r)`,
    /// which is `ceil(n / 2^r)` only when the image origin is zero. Every
    /// `grid_jpeg` codestream puts it there, so the two agree; a codestream
    /// that is some other shape is refused. Asked with the shape the grid
    /// really reduces to, the same call succeeds.
    #[test]
    fn a_codestream_that_is_not_the_shape_the_grid_reduces_to_is_refused() {
        let (payload, template) = sections_of("rap_jpeg2000_lambert.grib2");
        // 451 × 337 at reduction 1.
        let ok = decode_jpeg2000_reduced(&payload, &template, 1, 226, 169)
            .expect("the shape the grid reduces to");
        assert_eq!(ok.len(), 226 * 169);

        for (ni, nj) in [(225u32, 169u32), (226, 168)] {
            let err = decode_jpeg2000_reduced(&payload, &template, 1, ni, nj)
                .expect_err("a shape the codestream is not");
            let text = err.to_string();
            assert!(
                text.contains("gives a 226×169 image") && text.contains(&format!("{ni}×{nj}")),
                "the refusal names both shapes: {text}"
            );
        }
    }

    /// The committed fuzz seed (#848): a 1 × 1 field whose 102-byte codestream
    /// states an 8192 × 8192 image. Embedded, so the wasm32 run needs no file
    /// access, from the copy in `tests/fuzz_seeds/`, because the fuzz directory
    /// is not in the published crate (#926).
    const SEED_8192_ON_1X1: &[u8] =
        include_bytes!("../tests/fuzz_seeds/jpeg2000_codestream_8192x8192_on_1x1.grib2");

    /// Both decoders refuse the seed on what its SIZ states, before decoding
    /// it: the refusal names SIZ, which only the pre-decode check does, and
    /// decoding it in full took about 14 s.
    #[test]
    fn a_codestream_whose_siz_is_not_the_field_is_refused_before_decoding() {
        let (payload, template) = sections_of_bytes(SEED_8192_ON_1X1);

        let err = decode_jpeg2000_packing(&payload, &template, None, 1).expect_err("1 value");
        assert!(
            err.to_string().contains(
                "SIZ states a 8192×8192 image (67108864 samples) but 1 value is required"
            ),
            "{err}"
        );

        // The reduced path compares the image at the level asked for.
        for (reduction, side) in [(0u8, 8192u64), (3, 1024), (5, 256)] {
            let err = decode_jpeg2000_reduced(&payload, &template, reduction, 1, 1)
                .expect_err("a 1 × 1 grid");
            assert!(
                err.to_string().contains(&format!(
                    "SIZ gives a {side}×{side} image at resolution reduction {reduction}, but \
                     the §3 grid reduces to 1×1"
                )),
                "{err}"
            );
        }
    }

    /// The fuzz seed of #1801: the same 1 × 1 field with a 337-byte JP2 file
    /// in §7 whose codestream states an 8192 × 8192 image. Provenance in
    /// `tools/build_grib2_jp2_fuzz_seed.py`.
    const SEED_JP2_8192_ON_1X1: &[u8] =
        include_bytes!("../tests/fuzz_seeds/jpeg2000_jp2_8192x8192_on_1x1.grib2");

    /// §5.40 carries a raw codestream, so a §7 that does not open with SOC is
    /// refused by both decoders before SIZ is read or the codec runs. rust-j2k
    /// 0.4.0 decodes JP2 files too, and this one decoded 67 M samples before
    /// the sample count refused it; the refusal named the decoded count, not
    /// SOC.
    #[test]
    fn a_jp2_file_in_section_7_is_refused_before_decoding() {
        let (payload, template) = sections_of_bytes(SEED_JP2_8192_ON_1X1);
        assert_eq!(payload.len(), 337);
        assert_eq!(&payload[4..8], b"jP  ", "the premise: a JP2 signature box");

        let refusals = || {
            let err = decode_jpeg2000_packing(&payload, &template, None, 1).expect_err("not SOC");
            // Not the codestream 5.40 carries, so damage at every level (#1061).
            assert!(
                matches!(err.kind(), FieldglassError::Parse(m) if m.contains("SOC")),
                "{err:?}"
            );
            for reduction in [0u8, 1, 5] {
                let err = decode_jpeg2000_reduced(&payload, &template, reduction, 1, 1)
                    .expect_err("not SOC");
                // Not a level refusal: no level of this §7 decodes.
                assert!(
                    matches!(err.kind(), FieldglassError::Parse(m) if m.contains("SOC")),
                    "reduction {reduction}: {err:?}"
                );
            }
        };
        assert_refusal_costs_little("four refusals", refusals);

        // The same bytes from SOC on are the codestream the JP2 wraps, and the
        // SIZ pre-check refuses that one as before.
        let soc = payload
            .windows(2)
            .position(|w| w == [0xFF, 0x4F])
            .expect("a jp2c box");
        let err = decode_jpeg2000_packing(&payload[soc..], &template, None, 1)
            .expect_err("8192 × 8192 on one value");
        assert!(err.to_string().contains("SIZ states a 8192×8192"), "{err}");
    }

    /// Only the two SOC bytes open a codestream: one of them, a marker that is
    /// not SOC, or nothing at all is refused, and the refusal shows the bytes
    /// that were there.
    #[test]
    fn only_soc_opens_a_codestream() {
        assert!(check_starts_with_soc(&[0xFF, 0x4F, 0xFF, 0x51]).is_ok());
        for head in [&[][..], &[0xFF], &[0xFF, 0x51, 0, 0x29], &[0x4F, 0xFF]] {
            let err = check_starts_with_soc(head).expect_err("not SOC");
            assert!(err.contains("SOC marker"), "{err}");
        }
        let err = check_starts_with_soc(b"\0\0\0\x0cjP  ").expect_err("a JP2 signature box");
        assert!(err.contains("[00 00 00 0C]"), "{err}");
    }

    /// SIZ's stated extent is what the decoder produces, on real codestreams at
    /// every level they carry, so the pre-decode check never refuses a
    /// codestream the decoded-shape check would accept.
    #[test]
    fn siz_extent_matches_the_decoded_image_at_every_reduction() {
        for (fixture, levels) in [
            ("jpeg2000_regular_latlon.grib2", 0u8..=4),
            ("rap_jpeg2000_lambert.grib2", 0..=5),
        ] {
            let (payload, _) = sections_of(fixture);
            for reduction in levels {
                let image = rust_j2k::decode_with(
                    &payload,
                    &rust_j2k::DecodeOptions::default().with_resolution_reduction(reduction),
                )
                .unwrap_or_else(|e| panic!("{fixture} decodes at reduction {reduction}: {e}"));
                let component = image.component(0).expect("one component");
                let siz = read_siz(&payload, reduction).expect("SIZ parses");
                assert_eq!(
                    (siz.width, siz.height),
                    (u64::from(component.width), u64::from(component.height)),
                    "{fixture} at reduction {reduction}"
                );
                assert_eq!((siz.components, siz.signed), (1, false), "{fixture}");
            }
        }
    }

    /// The count read from the header is the one the codec enforces: the last
    /// reduction it decodes is the count, and one more is refused. The
    /// reduced decoder files the refusal as a level, and a codestream the codec
    /// refuses at every level as a decode failure (#1182).
    #[test]
    fn the_decomposition_levels_are_the_depth_the_codec_enforces() {
        let (payload, template) = sections_of("rap_jpeg2000_lambert.grib2");
        let levels = read_decomposition_levels(&payload).expect("RAP has a COD");
        assert_eq!(levels, 5);
        let at = |r: u8| {
            rust_j2k::decode_with(
                &payload,
                &rust_j2k::DecodeOptions::default().with_resolution_reduction(r),
            )
        };
        at(levels).expect("the deepest level");
        assert!(matches!(
            at(levels + 1),
            Err(rust_j2k::Error::InvalidOptions(_))
        ));
        assert_eq!(
            rust_j2k::read_header(&payload)
                .expect("the header reads")
                .max_reduction,
            levels,
            "the codec's own count"
        );

        let err = decode_jpeg2000_reduced(&payload, &template, levels + 1, 8, 6)
            .expect_err("past the pyramid");
        assert!(
            matches!(err, FieldglassError::UnsupportedSection(_)),
            "{err:?}"
        );

        // An unsigned 32-bit component, which ISO/IEC 15444-1 Table A.11
        // allows (depths up to 38 bits) and rust-j2k does not decode: its
        // `Unsupported`, at any level.
        let mut patched = payload.clone();
        assert_eq!(
            payload[42], 0x09,
            "the premise: an unsigned 10-bit component"
        );
        patched[42] = 0x1F;
        let refusal = rust_j2k::decode(&patched).map(|_| ());
        assert!(
            matches!(&refusal, Err(rust_j2k::Error::Unsupported(_))),
            "expected the depth refusal, got {refusal:?}"
        );
        // The codec's `Unsupported` is `UnsupportedSection` at every level, as
        // at reduction 0 (#1061).
        for reduction in [0, 1] {
            let (ni, nj) = if reduction == 0 {
                (451, 337)
            } else {
                (226, 169)
            };
            let err = decode_jpeg2000_reduced(&patched, &template, reduction, ni, nj)
                .expect_err("a feature the codec does not decode");
            assert!(
                matches!(&err, FieldglassError::UnsupportedSection(m) if m.contains("depth 32")),
                "reduction {reduction}: {err:?}"
            );
        }

        // Code-block style bit 7 without bit 6: MIXED with no HT coder. ITU-T
        // T.800 Table A.19 reserves bits 6 and 7, and ISO/IEC 15444-15 (T.814)
        // A.4 gives bit 7 a meaning only with bit 6, so no valid codestream
        // sets it alone.
        // rust-j2k 0.5 refused it as `Unsupported`; 0.6 refuses it as a
        // malformed `COD` (`Marker`), and the reader reports damage at every
        // level. (Bit 6, HTJ2K, the reader refuses itself, see
        // `an_htj2k_codestream_is_refused_before_the_codec_decodes_it`.)
        let mut patched = payload.clone();
        patched[cod_style_offset(&payload)] |= 0x80;
        // The premise: it is not the reader's HTJ2K refusal.
        assert_eq!(check_not_htj2k(&patched), Ok(()));
        let refusal = rust_j2k::decode(&patched).map(|_| ());
        assert!(
            matches!(&refusal, Err(rust_j2k::Error::Marker(_))),
            "expected the style refusal, got {refusal:?}"
        );
        for reduction in [0, 1] {
            let (ni, nj) = if reduction == 0 {
                (451, 337)
            } else {
                (226, 169)
            };
            let err = decode_jpeg2000_reduced(&patched, &template, reduction, ni, nj)
                .expect_err("a reserved code-block style");
            assert!(
                matches!(&err, FieldglassError::Parse(m) if m.contains("code-block style")),
                "reduction {reduction}: {err:?}"
            );
        }
    }

    /// Where the code-block style byte of the main header's COD sits: walk
    /// the marker segments (SOC, then `marker | Lseg | body`) to the COD, then
    /// marker (2), Lcod (2), Scod (1), SGcod (4), NL, xcb, ycb.
    fn cod_style_offset(codestream: &[u8]) -> usize {
        let mut cod = 2;
        while codestream[cod..cod + 2] != [0xFF, 0x52] {
            assert_ne!(
                codestream[cod..cod + 2],
                [0xFF, 0x90],
                "the header has a COD"
            );
            cod += 2 + usize::from(u16::from_be_bytes([
                codestream[cod + 2],
                codestream[cod + 3],
            ]));
        }
        cod + 12
    }

    /// A real HTJ2K codestream, 4 × 8 of one component (provenance in
    /// `tests/fixtures/NOTICE.md`).
    const HTJ2K_4X8: &[u8] = include_bytes!("../tests/fixtures/htj2k_4x8_cleanup.j2k");

    /// An HTJ2K codestream is refused in 5.40 as fieldglass 0.6.1 refused it
    /// (#1879), though rust-j2k 0.5 decodes it: the full decode, every level
    /// and a prefix as `Parse`, since 5.40 carries a Part 1 codestream and no
    /// level of it decodes (the full decode was `UnsupportedSection` before
    /// #1061). Each signal is enough alone: the CAP marker's Part 15 bit, and
    /// the COD's code-block style bit 6.
    #[test]
    fn an_htj2k_codestream_is_refused_before_the_codec_decodes_it() {
        let (_, mut template) = sections_of("jpeg2000_regular_latlon.grib2");
        template.bits_per_value = 8;
        // The premise: the codec decodes it, so the refusal is the reader's.
        let image = rust_j2k::decode(HTJ2K_4X8).expect("rust-j2k 0.5 decodes HTJ2K");
        assert_eq!(
            (image.width, image.height, image.components.len()),
            (4, 8, 1)
        );
        let style = cod_style_offset(HTJ2K_4X8);
        assert_eq!(HTJ2K_4X8[style], 0x40, "the premise: HT code-blocks");
        assert_eq!(
            &HTJ2K_4X8[45..47],
            &[0xFF, 0x50],
            "the premise: CAP after SIZ"
        );

        // The same bytes with no CAP: Lcap 8, so 10 bytes from its marker.
        let mut no_cap = HTJ2K_4X8[..45].to_vec();
        no_cap.extend_from_slice(&HTJ2K_4X8[55..]);
        let mut no_style = HTJ2K_4X8.to_vec();
        no_style[style] &= !0x40;

        for (what, codestream, names) in [
            ("both signals", HTJ2K_4X8, "CAP marker in the main header"),
            (
                "the COD alone",
                &no_cap[..],
                "COD's code-block style in the main header",
            ),
            (
                "the CAP alone",
                &no_style[..],
                "CAP marker in the main header",
            ),
        ] {
            let full = decode_jpeg2000_packing(codestream, &template, None, 32)
                .expect_err("HTJ2K in 5.40");
            assert!(
                matches!(&full, FieldglassError::Parse(m)
                    if m.contains(names) && m.contains("HTJ2K")),
                "{what}: {full:?}"
            );
            let level = decode_jpeg2000_reduced(codestream, &template, 0, 4, 8)
                .expect_err("HTJ2K at every level");
            assert!(
                matches!(&level, FieldglassError::Parse(m) if m.contains("HTJ2K")),
                "{what}: {level:?}"
            );
            for end in [codestream.len(), codestream.len() - 4] {
                let prefix = jpeg2000_prefix_level(&codestream[..end], &template, 0)
                    .expect_err("an HTJ2K prefix");
                assert!(
                    matches!(&prefix, FieldglassError::Parse(m) if m.contains("HTJ2K")),
                    "{what}, {end} bytes: {prefix:?}"
                );
            }
        }
        // A prefix that ends inside the main header, once it holds the CAP,
        // is refused as damaged, not told to wait for more bytes.
        let prefix =
            jpeg2000_prefix_level(&HTJ2K_4X8[..60], &template, 0).expect_err("a CAP for Part 15");
        assert!(matches!(&prefix, FieldglassError::Parse(_)), "{prefix:?}");
    }

    /// A codestream of the main-header segments `main`, then tile-parts
    /// `tiles`, each `(Isot, header segments)`, on a 16 × 16 image of
    /// `components`. Each tile-part's data is two bytes, and its `Psot`
    /// counts it whole.
    fn codestream_of(components: u16, main: &[&[u8]], tiles: &[(u16, &[&[u8]])]) -> Vec<u8> {
        let mut b = vec![0xFF, 0x4F, 0xFF, 0x51];
        b.extend_from_slice(&(38 + 3 * components).to_be_bytes()); // Lsiz
        b.extend_from_slice(&[0, 0]); // Rsiz
        for v in [16u32, 16, 0, 0, 16, 16, 0, 0] {
            b.extend_from_slice(&v.to_be_bytes());
        }
        b.extend_from_slice(&components.to_be_bytes());
        for _ in 0..components {
            b.extend_from_slice(&[7, 1, 1]);
        }
        for s in main {
            b.extend_from_slice(s);
        }
        for (tile, header) in tiles {
            let body: Vec<u8> = header.iter().flat_map(|s| s.iter().copied()).collect();
            let psot = u32::try_from(12 + body.len() + 4).expect("small");
            b.extend_from_slice(&[0xFF, 0x90, 0, 10]);
            b.extend_from_slice(&tile.to_be_bytes());
            b.extend_from_slice(&psot.to_be_bytes());
            b.extend_from_slice(&[0, 1]); // TPsot, TNsot
            b.extend_from_slice(&body);
            b.extend_from_slice(&[0xFF, 0x93, 0x00, 0x00]); // SOD, then the data
        }
        b.extend_from_slice(&[0xFF, 0xD9]);
        b
    }

    /// The HTJ2K check reads every COD and COC it reaches, in the main header
    /// and in each tile-part header, finds the style past a one- or two-byte
    /// `Ccoc`, and reads CAP's `Pcap` for the Part 15 bit alone. It refuses
    /// nothing past bytes that do not frame, which the codec refuses itself.
    #[test]
    fn the_htj2k_check_reads_every_coding_style_segment() {
        // COD (Lcod 12): Scod, SGcod, NL = 0, xcb, ycb, style, transform.
        let cod = |style: u8| [0xFF, 0x52, 0, 12, 0, 0, 0, 1, 0, 0, 4, 4, style, 1];
        // COC (Lcoc 9): Ccoc (1 byte), Scoc, NL, xcb, ycb, style, transform.
        let coc = |style: u8| [0xFF, 0x53, 0, 9, 0, 0, 0, 4, 4, style, 1];
        // The same with a two-byte Ccoc, from 257 components.
        let coc_wide = |ycb: u8, style: u8| [0xFF, 0x53, 0, 10, 0, 0, 0, 0, 4, ycb, style, 1];
        let cap = |pcap: u32| {
            let mut b = vec![0xFF, 0x50, 0, 8];
            b.extend_from_slice(&pcap.to_be_bytes());
            b.extend_from_slice(&[0, 0]);
            b
        };
        let qcd: &[u8] = &[0xFF, 0x5C, 0, 4, 0x20, 0x40];
        let refused = |cs: &[u8], names: &str| match check_not_htj2k(cs) {
            Err(m) => assert!(m.contains(names), "{names}: {m}"),
            Ok(()) => panic!("{names}: not refused"),
        };
        let main_cod = "COD's code-block style in the main header";

        // Every Part 1 style bit, and bit 7 alone (the codec's to refuse),
        // passes; bit 6 alone or with bit 7 (MIXED) does not.
        let plain = codestream_of(1, &[&cod(0xBF), qcd], &[(0, &[])]);
        assert_eq!(check_not_htj2k(&plain), Ok(()));
        refused(&codestream_of(1, &[&cod(0x40), qcd], &[(0, &[])]), main_cod);
        refused(&codestream_of(1, &[&cod(0xC0), qcd], &[(0, &[])]), main_cod);
        refused(
            &codestream_of(1, &[&cod(0), &coc(0x40), qcd], &[(0, &[])]),
            "COC's code-block style in the main header",
        );
        refused(
            &codestream_of(300, &[&cod(0), &coc_wide(4, 0x40), qcd], &[(0, &[])]),
            "COC's code-block style in the main header",
        );
        // Read with a one-byte Ccoc, the byte before the style, ycb, would be.
        let wide = codestream_of(300, &[&cod(0), &coc_wide(0x40, 0), qcd], &[(0, &[])]);
        assert_eq!(check_not_htj2k(&wide), Ok(()));

        // Tile-part headers: the first tile-part's, and a later one's, found
        // by `Psot`.
        refused(
            &codestream_of(1, &[&cod(0), qcd], &[(0, &[&cod(0x40)])]),
            "COD's code-block style in the header of a tile-part of tile 0",
        );
        refused(
            &codestream_of(1, &[&cod(0), qcd], &[(0, &[]), (3, &[&coc(0x40)])]),
            "COC's code-block style in the header of a tile-part of tile 3",
        );

        // CAP: the Part 15 bit refuses; another part's bit is the codec's.
        refused(
            &codestream_of(1, &[&cap(PCAP_PART15), &cod(0), qcd], &[(0, &[])]),
            "CAP marker in the main header",
        );
        let part2 = codestream_of(1, &[&cap(1 << 30), &cod(0), qcd], &[(0, &[])]);
        assert_eq!(check_not_htj2k(&part2), Ok(()));

        // Past what frames, nothing is read: a tile-part running to the end
        // (`Psot` 0) ends the walk, and so do bytes that end mid-segment.
        let mut to_end = codestream_of(1, &[&cod(0), qcd], &[(0, &[]), (1, &[&cod(0x40)])]);
        assert!(check_not_htj2k(&to_end).is_err(), "the premise");
        let sot = to_end.windows(2).position(|w| w == [0xFF, 0x90]).unwrap();
        to_end[sot + 6..sot + 10].copy_from_slice(&0u32.to_be_bytes());
        assert_eq!(check_not_htj2k(&to_end), Ok(()));
        let cut = codestream_of(1, &[&cod(0x40), qcd], &[(0, &[])]);
        let cod_at = cut.windows(2).position(|w| w == [0xFF, 0x52]).unwrap();
        assert_eq!(check_not_htj2k(&cut[..cod_at + 13]), Ok(()));
        assert!(check_not_htj2k(&cut[..cod_at + 14]).is_err());
        assert_eq!(check_not_htj2k(&[0xFF, 0x4F]), Ok(()));
    }

    /// No committed JPEG 2000 fixture is refused by the HTJ2K check, so it
    /// moves no decode.
    #[test]
    fn no_jpeg2000_fixture_is_refused_as_htj2k() {
        for fixture in [
            "jpeg2000_regular_latlon.grib2",
            "rap_jpeg2000_lambert.grib2",
            "jpeg2000_local_40000.grib2",
        ] {
            let (payload, _) = sections_of(fixture);
            assert_eq!(check_not_htj2k(&payload), Ok(()), "{fixture}");
        }
    }

    /// The reader's sample limit counts as the codec counts: the image area
    /// and the component's extent, at the reduction asked, up to 2^28
    /// inclusive.
    #[test]
    fn the_sample_limit_counts_the_area_and_the_component() {
        let siz = |x: u32, y: u32, sampling: u8, reduction: u8| {
            let mut b = vec![0xFF, 0x4F, 0xFF, 0x51, 0, 41, 0, 0];
            for v in [x, y, 0, 0, x, y, 0, 0] {
                b.extend_from_slice(&v.to_be_bytes());
            }
            b.extend_from_slice(&[0, 1, 7, sampling, sampling]);
            read_siz(&b, reduction).expect("SIZ")
        };
        assert_eq!(check_sample_limit(&siz(16_384, 16_384, 1, 0), 0), Ok(()));
        assert!(check_sample_limit(&siz(16_384, 16_385, 1, 0), 0).is_err());
        assert_eq!(check_sample_limit(&siz(32_768, 32_768, 1, 1), 1), Ok(()));
        // Sub-sampled by 2, the component is a quarter of the area, and the
        // area is still held to the limit.
        let sampled = siz(20_000, 20_000, 2, 0);
        assert_eq!((sampled.width, sampled.height), (10_000, 10_000));
        let err = check_sample_limit(&sampled, 0).expect_err("an area of 4 × 10^8");
        assert!(err.contains("400000000 samples"), "{err}");
    }

    /// A one-component codestream whose SIZ states 20000 × 20000 sub-sampled by
    /// 5: the component is 4000 × 4000, so it matches a 4000 × 4000 grid, but
    /// the image area is 4 × 10^8 samples, over the reader's sample limit and
    /// under rust-j2k 0.5's 2^29 (#1879). Its one tile-part has no packet data.
    fn subsampled_over_the_sample_limit() -> Vec<u8> {
        let mut cs = vec![0xFF, 0x4F, 0xFF, 0x51, 0, 41, 0, 0];
        for v in [20_000u32, 20_000, 0, 0, 20_000, 20_000, 0, 0] {
            cs.extend_from_slice(&v.to_be_bytes());
        }
        cs.extend_from_slice(&[0, 1, 7, 5, 5]); // Csiz 1, Ssiz, XRsiz 5, YRsiz 5
        cs.extend_from_slice(&[0xFF, 0x52, 0, 12, 0, 0, 0, 1, 0, 0, 4, 4, 0, 1]); // COD, NL 0
        cs.extend_from_slice(&[0xFF, 0x5C, 0, 4, 0x20, 0x40]); // QCD
        cs.extend_from_slice(&[0xFF, 0x90, 0, 10, 0, 0, 0, 0, 0, 0, 0, 1, 0xFF, 0x93]);
        cs
    }

    /// The full decode holds a whole message's SIZ to the sample limit by its
    /// image area, which the §3 grid does not bound once the component is
    /// sub-sampled (#1879): a refusal, as the codec's own limit was.
    #[test]
    fn a_full_decode_over_the_sample_limit_by_area_is_refused() {
        let (_, template) = sections_of("jpeg2000_regular_latlon.grib2");
        let cs = subsampled_over_the_sample_limit();
        let siz = read_siz(&cs, 0).expect("SIZ");
        assert_eq!(
            (siz.width, siz.height, siz.area),
            (4_000, 4_000, 400_000_000),
            "the premise: the component is the grid and the area is over 2^28"
        );
        let err =
            decode_jpeg2000_packing(&cs, &template, None, 16_000_000).expect_err("over the limit");
        assert!(
            matches!(&err, FieldglassError::UnsupportedSection(m)
                if m.contains("400000000 samples") && m.contains("sample limit")),
            "{err:?}"
        );
    }

    /// The level decode holds SIZ to the sample limit the same way, at the
    /// level asked for, and refuses it as the full decode does: a valid
    /// codestream too large to read here (#1061).
    #[test]
    fn a_level_decode_over_the_sample_limit_by_area_is_refused() {
        let (_, template) = sections_of("jpeg2000_regular_latlon.grib2");
        let cs = subsampled_over_the_sample_limit();
        for strict in [true, false] {
            let err = decode_jpeg2000_level(&cs, &template, 0, 4_000, 4_000, strict)
                .expect_err("over the limit");
            assert!(
                matches!(&err, FieldglassError::UnsupportedSection(m)
                    if m.contains("400000000 samples") && m.contains("sample limit")),
                "strict {strict}: {err:?}"
            );
        }
    }

    /// A prefix is probed at its coarsest level before the §3 grid is held to
    /// SIZ, so the sample limit holds the probe (#1879). A 20000 × 20000 image
    /// with no wavelet level asks the probe for 4 × 10^8 samples, which
    /// rust-j2k 0.5's default admits and 0.4's refused; the reader refuses it
    /// as too large to read here, as every level does (#1061), before
    /// anything is decoded.
    #[test]
    fn a_prefix_over_the_sample_limit_is_refused_before_it_is_probed() {
        let (_, template) = sections_of("jpeg2000_regular_latlon.grib2");
        let mut cs = vec![0xFF, 0x4F, 0xFF, 0x51, 0, 41, 0, 0];
        for v in [20_000u32, 20_000, 0, 0, 20_000, 20_000, 0, 0] {
            cs.extend_from_slice(&v.to_be_bytes());
        }
        cs.extend_from_slice(&[0, 1, 7, 1, 1]);
        cs.extend_from_slice(&[0xFF, 0x52, 0, 12, 0, 0, 0, 1, 0, 0, 4, 4, 0, 1]); // COD, NL 0
        cs.extend_from_slice(&[0xFF, 0x5C, 0, 4, 0x20, 0x40]); // QCD
        cs.extend_from_slice(&[0xFF, 0x90, 0, 10, 0, 0, 0, 0, 0, 0, 0, 1, 0xFF, 0x93]);
        assert_eq!(
            rust_j2k::read_header(&cs)
                .expect("the header reads")
                .max_reduction,
            0,
            "the premise: the probe would decode the whole image"
        );
        let probe = || jpeg2000_prefix_level(&cs, &template, 0);
        let err = probe().expect_err("over the limit");
        assert!(
            matches!(&err, FieldglassError::UnsupportedSection(m) if m.contains("sample limit")),
            "{err:?}"
        );
        assert_refusal_costs_little("the refusal", || {
            let _ = probe();
        });
    }

    /// A COC for component 0 outranks the COD (A.6.2); one for another
    /// component does not; a header that stops short has no answer.
    #[test]
    fn a_coc_overrides_the_cod_for_component_zero_only() {
        let codestream = |segments: &[&[u8]]| {
            let mut b = vec![0xFF, 0x4F, 0xFF, 0x51, 0, 41, 0, 0];
            b.extend_from_slice(&[0; 32]); // Xsiz … YTOsiz
            b.extend_from_slice(&[0, 1, 7, 1, 1]); // Csiz = 1, Ssiz, XRsiz, YRsiz
            for s in segments {
                b.extend_from_slice(s);
            }
            b.extend_from_slice(&[0xFF, 0x90]); // SOT ends the main header
            b
        };
        // COD (Lcod 12): Scod, SGcod (prog, layers, MCT), NL = 3, xcb, ycb, style, transform.
        let cod: &[u8] = &[0xFF, 0x52, 0, 12, 0, 0, 0, 1, 0, 3, 4, 4, 0, 1];
        // COC (Lcoc 9): Ccoc, Scoc, NL, xcb, ycb, style, transform.
        let coc = |component: u8, nl: u8| [0xFF, 0x53, 0, 9, component, 0, nl, 4, 4, 0, 1];
        assert_eq!(read_decomposition_levels(&codestream(&[cod])), Some(3));
        assert_eq!(
            read_decomposition_levels(&codestream(&[cod, &coc(0, 1)])),
            Some(1)
        );
        assert_eq!(
            read_decomposition_levels(&codestream(&[cod, &coc(1, 1)])),
            Some(3)
        );
        assert_eq!(read_decomposition_levels(&codestream(&[])), None);
        let whole = codestream(&[cod]);
        assert_eq!(read_decomposition_levels(&whole[..whole.len() - 8]), None);
    }

    /// The extent rounds each bound before the difference (ISO B.2, B.5), so
    /// a non-zero origin and sub-sampling give the decoder's answer, not
    /// `ceil(n / 2^r)`; and a head that is not a well-formed SOC + SIZ is left
    /// to the decoder.
    #[test]
    fn read_siz_rounds_bounds_and_leaves_malformed_heads_to_the_decoder() {
        let head = |x_size: u32, x_offset: u32, sampling: u8, marker: u16| {
            let mut b = vec![0xFF, 0x4F];
            b.extend_from_slice(&marker.to_be_bytes());
            b.extend_from_slice(&41u16.to_be_bytes()); // Lsiz, one component
            b.extend_from_slice(&0u16.to_be_bytes()); // Rsiz
            for v in [x_size, 10, x_offset, 0, x_size, 10, 0, 0] {
                b.extend_from_slice(&v.to_be_bytes());
            }
            b.extend_from_slice(&1u16.to_be_bytes()); // Csiz
            b.extend_from_slice(&[7, sampling, 1]); // Ssiz (8-bit unsigned), XRsiz, YRsiz
            b
        };
        let width = |b: &[u8], r: u8| read_siz(b, r).map(|s| s.width);
        // 453 wide from origin 1: 452 at r = 0, 227 − 1 = 226 at r = 1.
        assert_eq!(width(&head(453, 1, 1, 0xFF51), 0), Some(452));
        assert_eq!(width(&head(453, 1, 1, 0xFF51), 1), Some(226));
        // Sub-sampled by 2: ceil(453 / 2) − ceil(1 / 2) = 226, then 113 − 1.
        assert_eq!(width(&head(453, 1, 2, 0xFF51), 0), Some(226));
        assert_eq!(width(&head(453, 1, 2, 0xFF51), 1), Some(113));
        // A reduction past 32 levels is clamped, leaving one column.
        assert_eq!(width(&head(453, 0, 1, 0xFF51), 255), Some(1));

        assert!(
            read_siz(&head(453, 1, 1, 0xFF52), 0).is_none(),
            "COD, not SIZ"
        );
        assert!(
            read_siz(&head(453, 1, 0, 0xFF51), 0).is_none(),
            "zero XRsiz"
        );
        assert!(read_siz(&head(5, 5, 1, 0xFF51), 0).is_none(), "empty image");
        assert!(
            read_siz(&head(453, 1, 1, 0xFF51)[..44], 0).is_none(),
            "short"
        );
    }

    /// The coarse path applies the whole `R`/`E`/`D` transform, decimal scale
    /// factor included.
    ///
    /// Every committed JPEG 2000 fixture states `decimalScaleFactor = 0`,
    /// where `10^-D` is 1 and dropping the factor changes nothing — a mutation
    /// deleting it passed the whole suite. So the factor is set on the parsed
    /// template instead, and the claim is a relation rather than a number: `D`
    /// scales the whole expression, so raising it by two must divide every
    /// value by exactly a hundred.
    #[test]
    fn the_coarse_transform_applies_the_decimal_scale_factor() {
        let (payload, mut template) = sections_of("rap_jpeg2000_lambert.grib2");
        assert_eq!(template.decimal_scale_factor, 0, "the fixture states D = 0");
        let plain = decode_jpeg2000_reduced(&payload, &template, 2, 113, 85).expect("D = 0");

        template.decimal_scale_factor = 2;
        let scaled = decode_jpeg2000_reduced(&payload, &template, 2, 113, 85).expect("D = 2");

        assert_eq!(plain.len(), scaled.len());
        for (i, (p, s)) in plain.iter().zip(&scaled).enumerate() {
            let (p, s) = (p.expect("no bitmap"), s.expect("no bitmap"));
            assert!(
                (s - p / 100.0).abs() < 1e-9,
                "value {i}: D = 2 gave {s}, a hundredth of {p} is {}",
                p / 100.0
            );
        }
    }

    /// A constant field (`bitsPerValue == 0`) carries no codestream at any
    /// resolution, so the coarse raster is the reference value repeated — the
    /// same answer the full-resolution path gives, at the coarse shape.
    ///
    /// Reached by zeroing the template's bit width on a real fixture: no
    /// committed file pairs a constant field with JPEG 2000 packing, and the
    /// branch exists because eccodes' `grid_jpeg` writes one.
    #[test]
    fn a_constant_field_needs_no_codestream_to_be_coarse() {
        let (payload, mut template) = sections_of("rap_jpeg2000_lambert.grib2");
        template.bits_per_value = 0;
        let values = decode_jpeg2000_reduced(&payload, &template, 2, 113, 85)
            .expect("a constant field reduces");
        assert_eq!(values.len(), 113 * 85);
        let reference = f64::from(template.reference_value);
        assert!(values.iter().all(|v| *v == Some(reference)));
    }

    /// The non-strict decode of a prefix checks the codec's own report, so a
    /// level with a packet missing is refused rather than drawn, even when the
    /// caller asks for it (#1785). RAP's reduction 1 is whole from 27,071
    /// bytes of codestream.
    #[test]
    fn a_partial_level_is_refused_on_the_codecs_report() {
        let (payload, template) = sections_of_bytes(include_bytes!(
            "../tests/fixtures/rap_jpeg2000_lambert.grib2"
        ));
        let (ni, nj) = (451u32.div_ceil(2), 337u32.div_ceil(2));
        let whole = decode_jpeg2000_level(&payload[..27_071], &template, 1, ni, nj, false)
            .expect("reduction 1 is whole");
        assert_eq!(
            whole,
            decode_jpeg2000_reduced(&payload, &template, 1, ni, nj).expect("whole message")
        );
        let err = decode_jpeg2000_level(&payload[..27_070], &template, 1, ni, nj, false)
            .expect_err("a packet of reduction 1 is missing");
        assert!(
            matches!(err.kind(), FieldglassError::Parse(m) if m.contains("not complete at resolution reduction 1")),
            "{err:?}"
        );
        assert_eq!(
            jpeg2000_prefix_level(&payload[..27_070], &template, 1).ok(),
            Some(2)
        );
    }
}

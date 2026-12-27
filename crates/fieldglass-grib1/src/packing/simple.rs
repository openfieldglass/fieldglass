//! Simple grid-point packing — GRIB1 BDS flag bits 1+2 = 00.
//!
//! Each grid point is stored as `bits_per_value` bits, MSB-first, in scan
//! order; the unpacked value is `(R + X * 2^E) / 10^D` where `R` is the BDS
//! reference value, `E` the binary scale factor, `D` the PDS decimal scale,
//! and `X` the packed integer. `bits_per_value == 0` is the constant-field
//! special case: every present point equals `R / 10^D`.

use fieldglass_core::error::counted;
use fieldglass_core::unpacking::unpack_simple;
use fieldglass_core::{FieldglassError, StoredRuns};

use crate::bds::{BDS_DATA_OFFSET, BdsHeader};

use super::{
    Grib1Packing, interleave_with_bitmap, materialize_constant, message_scaling, present_count,
};

#[derive(Debug)]
/// The [`Grib1Packing`] decoder for simple packing (`grid_simple`).
pub(crate) struct SimplePacking;

impl Grib1Packing for SimplePacking {
    fn decode(
        &self,
        bds: &[u8],
        header: &BdsHeader,
        decimal_scale: i16,
        bitmap: Option<&[bool]>,
        expected_count: usize,
        _runs: StoredRuns<'_>,
    ) -> Result<Vec<Option<f64>>, FieldglassError> {
        // Widen rather than narrow: `section_len` is a 3-byte field, so this
        // comparison is exact on any target, where `bds.len() as u32` would
        // have wrapped a body longer than 4 GiB into "too short".
        if bds.len() < header.section_len as usize {
            return Err(FieldglassError::Parse(format!(
                "BDS body shorter than declared section_len {}",
                header.section_len
            )));
        }

        let scaling = message_scaling(header, decimal_scale);

        // Constant field: every present grid point equals R / 10^D.
        if header.bits_per_value == 0 {
            return materialize_constant(scaling.constant(), bitmap, expected_count);
        }

        if header.bits_per_value > 32 {
            return Err(FieldglassError::packed_width(
                "BDS bits_per_value",
                header.bits_per_value.into(),
            ));
        }

        let n = header.bits_per_value;
        let stored_count = values_held(header);

        let present = present_count(bitmap, expected_count)?;
        if stored_count < present {
            return Err(values_short(stored_count as u64, present as u64));
        }

        let packed = &bds[BDS_DATA_OFFSET..header.section_len as usize];
        let decoded = unpack_simple(packed, n, &scaling, present)?;
        interleave_with_bitmap(decoded, bitmap, expected_count)
    }
}

/// The refusal of a `grid_simple` section holding `held` values where
/// `required` are: one for each present point.
pub(crate) fn values_short(held: u64, required: u64) -> FieldglassError {
    FieldglassError::Parse(format!(
        "BDS holds {} but {required} {} required",
        counted(held, "value"),
        if required == 1 { "is" } else { "are" }
    ))
}

/// How many `bits_per_value`-wide values the section's data octets hold,
/// after the unused trailing bits octet 4 declares. `bits_per_value` must not
/// be 0.
fn values_held(header: &BdsHeader) -> usize {
    let packed_byte_len = (header.section_len as usize).saturating_sub(BDS_DATA_OFFSET);
    let total_packed_bits = packed_byte_len
        .saturating_mul(8)
        .saturating_sub(header.unused_trailing_bits as usize);
    total_packed_bits / header.bits_per_value as usize
}

/// How many values a `grid_simple` section holds, as [`SimplePacking`]
/// counts them before it refuses a section holding fewer than the grid's
/// present points. `None` for another packing, a constant field, or a width
/// over 32 bits, which it never counts.
pub(crate) fn simple_values_held(header: &BdsHeader) -> Option<usize> {
    let simple =
        !header.is_spherical_harmonic && !header.is_complex_packing && !header.has_extra_flags;
    (simple && (1..=32).contains(&header.bits_per_value)).then(|| values_held(header))
}

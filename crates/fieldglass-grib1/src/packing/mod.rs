//! GRIB1 BDS packing decoders.
//!
//! Each variant of GRIB1 packing lives in its own module behind the
//! [`Grib1Packing`] trait. The dispatcher [`decoder_for`] inspects the BDS
//! flag bits and returns the right decoder. Decoding today covers
//! [`simple::SimplePacking`], the full second-order family
//! ([`complex::ComplexPacking`] → [`second_order`] / [`second_order_classic`]),
//! IEEE raw floats ([`ieee::IeeePacking`]), and matrix-of-values
//! ([`matrix::MatrixPacking`]). Both spherical-harmonic packings decode too, in
//! [`spherical`] — but not through this trait, because their output is
//! coefficients rather than one value per grid point: they have their own entry
//! point, like the true `matrixOfValues` form.
//! [`spherical::SphericalPacking`] is the scalar-path refusal that names it,
//! surfacing [`FieldglassError::UnsupportedSection`] with the call to make
//! instead rather than a bare `unsupported:` refusal.
//!
//! Adding a new packing means: drop a new module under `packing/`, implement
//! `Grib1Packing::decode`, and route it from `decoder_for`. No other crates
//! need to change.

use fieldglass_core::error::counted;
use fieldglass_core::unpacking::{Scaling, red_scale};
use fieldglass_core::{FieldglassError, StoredRuns};

use crate::bds::BdsHeader;

pub(crate) mod complex;
pub(crate) mod ieee;
pub(crate) mod matrix;
pub(crate) mod second_order;
pub(crate) mod second_order_classic;
pub(crate) mod simple;
pub(crate) mod spherical;

/// A BDS packing decoder. Implementors take the full Binary Data Section
/// (starting at its 3-byte length prefix), the parsed header, the PDS
/// decimal scale factor, an optional per-point bitmap (from BMS), the
/// total grid-point count from the GDS, and the grid's stored runs
/// [`StoredRuns`] (used by complex/second-order decoders to undo
/// boustrophedonic row scanning — simple-packing impls ignore it). They return
/// one `Option<f64>` per grid point — `None` for bitmap-masked points,
/// `Some(value)` otherwise.
///
/// `runs` is a shape rather than a count because a reduced grid has no single
/// row width, and passing `0` for one is what left its rows un-reversed (#605).
pub(crate) trait Grib1Packing {
    /// Decode the section's values, one `Option<f64>` per grid point. See the
    /// trait docs for what each argument carries.
    fn decode(
        &self,
        bds: &[u8],
        header: &BdsHeader,
        decimal_scale: i16,
        bitmap: Option<&[bool]>,
        expected_count: usize,
        runs: StoredRuns<'_>,
    ) -> Result<Vec<Option<f64>>, FieldglassError>;
}

/// Pick the right [`Grib1Packing`] for a parsed BDS header.
///
/// Mirrors the `packingType` concept dispatch in eccodes'
/// `grib1/section.4.def`, which keys off the BDS octet-4 flag bits:
///
/// | flags (SH, complex, integer, extra) | packingType |
/// |---|---|
/// | `1, *, *, *` | spherical (`spectral_*`) |
/// | `0, 1, *, *` | complex / second-order |
/// | `0, 0, 1, 1` | `grid_ieee` (raw IEEE floats) |
/// | `0, 0, 0, 1` | `grid_simple_matrix` |
/// | `0, 0, *, 0` | `grid_simple` |
///
/// The integer-vs-matrix split matters: eccodes' concept lists `grid_ieee`
/// (which requires `integerPointValues = 1`) ahead of `grid_simple_matrix`, so
/// the extra-flags-present + integer-data combination resolves to IEEE.
/// Spherical-harmonic wins over complex when both bits are set — nothing
/// spherical decodes on this scalar path either way (see the module docs), so
/// that precedence merely shapes the error message.
pub(crate) fn decoder_for(header: &BdsHeader) -> Box<dyn Grib1Packing> {
    if header.is_spherical_harmonic {
        return Box::new(spherical::SphericalPacking);
    }
    if header.is_complex_packing {
        return Box::new(complex::ComplexPacking);
    }
    if header.has_extra_flags {
        if header.is_integer_data {
            return Box::new(ieee::IeeePacking);
        }
        return Box::new(matrix::MatrixPacking);
    }
    Box::new(simple::SimplePacking)
}

/// The `R` / `E` / `D` factors of a GRIB1 message: the BDS reference value and
/// binary scale factor, and the PDS decimal scale factor. Every GRIB1 packing
/// that stores integers scales them with this.
pub(crate) fn message_scaling(header: &BdsHeader, decimal_scale: i16) -> Scaling {
    red_scale(
        header.reference_value,
        header.binary_scale_factor,
        decimal_scale,
    )
}

/// Spread the decoded values over the grid: with no bitmap every value is
/// `Some`; with one, the `k`-th present point takes the `k`-th value and absent
/// points are `None` (`fieldglass_core::bitmap::interleave_with_bitmap`, which
/// is proved). The BDS holds one value per present point (FM 92, Section 4),
/// which with no bitmap is every one of the `expected_count` points, so any
/// other count is an error, as is a bitmap that is not one bit per grid point
/// (see [`check_bitmap_len`]). Shared by the simple, IEEE, matrix and second-order
/// decoders.
pub(crate) fn interleave_with_bitmap(
    decoded: Vec<f64>,
    bitmap: Option<&[bool]>,
    expected_count: usize,
) -> Result<Vec<Option<f64>>, FieldglassError> {
    check_bitmap_len(bitmap, expected_count)?;
    match bitmap {
        None if decoded.len() != expected_count => Err(FieldglassError::Parse(format!(
            "BDS decoded {} but the grid has {}",
            counted(decoded.len(), "value"),
            counted(expected_count, "point")
        ))),
        None => Ok(decoded.into_iter().map(Some).collect()),
        Some(b) => fieldglass_core::bitmap::interleave_with_bitmap(&decoded, b).ok_or_else(|| {
            FieldglassError::Parse(format!(
                "BDS decoded {} but the bit-map marks {} present",
                counted(decoded.len(), "value"),
                counted(fieldglass_core::bitmap::count_present(b), "point")
            ))
        }),
    }
}

/// A constant field (`bits_per_value == 0`): every present point equals
/// `value`, and bitmap-masked points are `None`. Errors, like
/// [`interleave_with_bitmap`], on a bitmap that is not one bit per grid point.
pub(crate) fn materialize_constant(
    value: f64,
    bitmap: Option<&[bool]>,
    expected_count: usize,
) -> Result<Vec<Option<f64>>, FieldglassError> {
    check_bitmap_len(bitmap, expected_count)?;
    Ok(match bitmap {
        Some(b) => fieldglass_core::bitmap::fill_present(value, b),
        None => vec![Some(value); expected_count],
    })
}

/// Number of present (non-masked) grid points: every point when there is no
/// bitmap, otherwise the count of set bits. Errors as [`check_bitmap_len`]
/// does.
pub(crate) fn present_count(
    bitmap: Option<&[bool]>,
    expected_count: usize,
) -> Result<usize, FieldglassError> {
    check_bitmap_len(bitmap, expected_count)?;
    Ok(bitmap.map_or(expected_count, fieldglass_core::bitmap::count_present))
}

/// Errors unless the bitmap, when there is one, has exactly `expected_count`
/// bits. FM 92 Section 3 gives one bit per data point, and the spreads above
/// return one value per bit, so a longer bitmap would give a field longer than
/// the grid (#804) and a shorter one a field shorter. The section's own
/// trailing padding is not part of this: [`crate::bms::parse_bitmap`] reads
/// exactly `expected_count` bits out of the section and ignores the rest. The
/// wording matches GRIB2's check.
fn check_bitmap_len(bitmap: Option<&[bool]>, expected_count: usize) -> Result<(), FieldglassError> {
    match bitmap {
        Some(b) if b.len() != expected_count => Err(FieldglassError::Parse(format!(
            "bitmap length {} != grid-point count {expected_count}",
            b.len()
        ))),
        _ => Ok(()),
    }
}

/// Shared reconstruction tail for every GRIB1 second-order packing. Given the
/// reconstructed integer grid `x` in storage order, scale it by
/// `(R + x·2^E) / 10^D`, undo boustrophedonic run ordering (odd runs stored
/// right-to-left) if `boustrophedonic` is set, then interleave `None` at any
/// bitmap-masked points. Used by [`second_order`] and by every
/// [`second_order_classic`] layout except `row_by_row`, which goes through
/// [`finalize_stored_order`] because its values are never reversed.
///
/// `runs` is [`StoredRuns::Uniform`] for a rectangle and [`StoredRuns::Ragged`]
/// for a reduced grid, whose rows differ in width and used to be handed a `0`
/// that skipped the undo entirely (#605). eccodes makes the same split in
/// `DataApplyBoustrophedonic`: `pl[j]` when the message has a `pl` key,
/// `numberOfColumns` when it does not.
///
/// The undo runs on the scaled stream, *before* the bitmap interleave, which is
/// sound only because [`complex::ComplexPacking`] refuses second-order packing
/// together with a masking bit-map: `x` is then the whole grid, so the run
/// boundaries are the grid's own. (eccodes composes the two the other way round
/// for GRIB1 — `data_apply_boustrophedonic_bitmap` reverses the *bitmap's* rows
/// and interleaves, then `data_apply_boustrophedonic` reverses the result — a
/// distinction with no consequence while every point is present.)
pub(crate) fn finalize_second_order(
    x: Vec<i64>,
    header: &BdsHeader,
    decimal_scale: i16,
    runs: StoredRuns<'_>,
    bitmap: Option<&[bool]>,
    expected_count: usize,
) -> Result<Vec<Option<f64>>, FieldglassError> {
    // The zig-zag bit is octet 14's, and `header` carries octet 14 — so it is
    // read here rather than taken as a flag beside the header it comes from.
    // A section with no extended flags is not boustrophedonic, which is also
    // what every caller has already established before reaching here.
    let boustrophedonic = header
        .complex_extended
        .is_some_and(|ext| ext.boustrophedonic());
    finalize_stored_order(
        x,
        header,
        decimal_scale,
        boustrophedonic.then_some(runs),
        bitmap,
        expected_count,
    )
}

/// [`finalize_second_order`] for a layout whose values come out of the section
/// in grid order whatever octet 14 says, reversing the runs in `undo` only when
/// it is given.
///
/// `grid_second_order_row_by_row` is that layout: its eccodes data definition
/// is the one second-order definition with no `data_apply_boustrophedonic`
/// wrapper, so eccodes decodes a message with the zig-zag bit set exactly as it
/// decodes the same message with the bit clear (#611).
pub(crate) fn finalize_stored_order(
    x: Vec<i64>,
    header: &BdsHeader,
    decimal_scale: i16,
    undo: Option<StoredRuns<'_>>,
    bitmap: Option<&[bool]>,
    expected_count: usize,
) -> Result<Vec<Option<f64>>, FieldglassError> {
    let scaling = message_scaling(header, decimal_scale);
    let mut scaled: Vec<f64> = x.iter().map(|v| scaling.apply(*v as f64)).collect();

    if let Some(runs) = undo {
        fieldglass_core::reverse_alternate_runs(&mut scaled, runs);
    }

    interleave_with_bitmap(scaled, bitmap, expected_count)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One value per present point, or per grid point with no bit-map (FM 92,
    /// Section 4): any other count is a parse error, never padding or
    /// truncation.
    #[test]
    fn interleave_refuses_a_wrong_value_count() {
        let bitmap = [true, false, true];
        for result in [
            interleave_with_bitmap(vec![1.0], Some(&bitmap), 3),
            interleave_with_bitmap(vec![1.0, 2.0, 3.0], Some(&bitmap), 3),
            interleave_with_bitmap(vec![1.0, 2.0], None, 3),
            interleave_with_bitmap(vec![1.0; 4], None, 3),
        ] {
            assert!(
                matches!(result, Err(FieldglassError::Parse(_))),
                "got {result:?}"
            );
        }
        assert_eq!(
            interleave_with_bitmap(vec![1.0, 2.0], Some(&bitmap), 3).unwrap(),
            vec![Some(1.0), None, Some(2.0)]
        );
        assert_eq!(
            interleave_with_bitmap(vec![1.0, 2.0], None, 2).unwrap(),
            vec![Some(1.0), Some(2.0)]
        );
    }
}

//! Matrix-of-values packing — `grid_simple_matrix`.
//!
//! Selected by BDS octet-4 flag bits `complexPacking = 0`,
//! `integerPointValues = 0`, `additionalFlagPresent = 1` (see
//! [`crate::packing::decoder_for`]). The WMO Manual on Codes provisions a
//! *matrix* of values at each grid point (e.g. ECMWF 2-D wave spectra); the
//! wire layout is eccodes' `grib1/data.grid_simple_matrix.def`.
//!
//! After the standard 11-octet BDS header the matrix sub-header is:
//!
//! | octet(s) | field |
//! |---|---|
//! | 11 | `bitsPerValue` (already in [`BdsHeader`]) |
//! | 12–13 | `octetAtWichPackedDataBegins` (u16) — repurposed as `N` when `matrixOfValues = 1` |
//! | 14 | `extendedFlag` |
//! | 15–16 | `NR` (first dimension) |
//! | 17–18 | `NC` (second dimension) |
//! | 19 | `coordinateFlag1` |
//! | 20 | `NC1` |
//! | 21 | `coordinateFlag2` |
//! | 22 | `NC2` |
//! | 23 | `physicalFlag1` |
//! | 24 | `physicalFlag2` |
//! | … | `coefsFirst[NC1]`, `coefsSecond[NC2]` — IBM floats (4 bytes each) |
//!
//! The value stream begins right after the coefficient arrays, i.e. at byte
//! offset `24 + 4·(NC1 + NC2)`.
//!
//! `extendedFlag` bit numbering in this (`grid_simple_matrix`) context differs
//! from the complex-packing context's [`crate::bds::ComplexExtendedHeader`].
//! eccodes' `data.grid_simple_matrix.def` reads `matrixOfValues` =
//! `flagbit(extendedFlag, 3)`, `secondaryBitmapPresent` =
//! `flagbit(extendedFlag, 2)`, `secondOrderOfDifferentWidth` =
//! `flagbit(extendedFlag, 1)`, where `flagbit(x, n)` tests mask `1 << n`.
//!
//! - `matrixOfValues = 0`: the body is plain simple packing (one datum per grid
//!   point) sitting behind the matrix header. This is what eccodes emits when
//!   you `grib_set packingType=grid_simple_matrix`, and is fully decoded +
//!   rendered here.
//! - `matrixOfValues = 1`: a genuine `NR×NC` matrix per grid point, delimited
//!   by secondary bitmaps. Decoded by `decode_matrix_of_values` and surfaced
//!   through `Grib1Reader::decode_matrix_message`; the per-grid-point scalar
//!   path ([`MatrixPacking::decode`]) rejects it since it isn't one value per
//!   point.

use fieldglass_core::bitmap::{count_present, unpack_bitmap};
use fieldglass_core::error::counted;
use fieldglass_core::unpacking::unpack_simple;
use fieldglass_core::{FieldglassError, StoredRuns};

use crate::bds::BdsHeader;

use super::{
    Grib1Packing, interleave_with_bitmap, materialize_constant, message_scaling, present_count,
};

/// `matrixOfValues` — bit `1 << 3` of the matrix-context `extendedFlag`.
const MATRIX_OF_VALUES: u8 = 0x08;
/// `secondaryBitmapPresent` — bit `1 << 2`.
const SECONDARY_BITMAP_PRESENT: u8 = 0x04;
/// `secondOrderOfDifferentWidth` — bit `1 << 1`.
const SECOND_ORDER_DIFFERENT_WIDTH: u8 = 0x02;

/// Fixed length of the matrix sub-header up to (but excluding) the coefficient
/// arrays: octets 12–24 sit at byte offsets 11..=23, so the coefficients begin
/// at offset 24.
const MATRIX_HEADER_FIXED_END: usize = 24;
/// IBM single-precision float width, used for the `coefsFirst`/`coefsSecond`
/// coordinate arrays.
const COEF_WIDTH: usize = 4;

/// Parsed `grid_simple_matrix` sub-header (the octets following the standard
/// 11-octet BDS header).
#[derive(Debug, Clone, Copy)]
struct MatrixHeader {
    /// `octetAtWichPackedDataBegins`; repurposed as the secondary-bitmap count
    /// `N` (number of present grid points) when `matrix_of_values` is set.
    packed_data_begins: u16,
    extended_flag: u8,
    /// First matrix dimension.
    nr: u16,
    /// Second matrix dimension.
    nc: u16,
    /// Byte offset (within the BDS) at which the packed value stream begins
    /// (just past the `coefsFirst`/`coefsSecond` coordinate arrays).
    data_offset: usize,
}

impl MatrixHeader {
    fn matrix_of_values(self) -> bool {
        self.extended_flag & MATRIX_OF_VALUES != 0
    }
    fn secondary_bitmap_present(self) -> bool {
        self.extended_flag & SECONDARY_BITMAP_PRESENT != 0
    }
    #[allow(dead_code)] // documents the third extendedFlag bit; not needed to decode
    fn second_order_of_different_width(self) -> bool {
        self.extended_flag & SECOND_ORDER_DIFFERENT_WIDTH != 0
    }
}

/// Parse the matrix sub-header from a BDS slice. `bds` starts at the BDS length
/// octets; `section_len` is the BDS's declared length. All offsets are bounded
/// by `section_len` (not by `bds.len()`, which may run past the declared
/// section), so callers can slice `[..section_len]` without a `start > end`
/// panic. Callers must ensure `bds.len() >= section_len` beforehand.
fn parse_matrix_header(bds: &[u8], section_len: usize) -> Result<MatrixHeader, FieldglassError> {
    if section_len < MATRIX_HEADER_FIXED_END {
        return Err(FieldglassError::Parse(format!(
            "grid_simple_matrix section_len {section_len} below matrix-header minimum \
             {MATRIX_HEADER_FIXED_END}"
        )));
    }
    // `bds.len() >= section_len >= MATRIX_HEADER_FIXED_END` (caller invariant),
    // so octets 11..24 are in range.
    let packed_data_begins = u16::from_be_bytes([bds[11], bds[12]]);
    let extended_flag = bds[13];
    let nr = u16::from_be_bytes([bds[14], bds[15]]);
    let nc = u16::from_be_bytes([bds[16], bds[17]]);
    let nc1 = bds[19];
    let nc2 = bds[21];

    let data_offset = MATRIX_HEADER_FIXED_END + COEF_WIDTH * (nc1 as usize + nc2 as usize);
    if section_len < data_offset {
        return Err(FieldglassError::Parse(format!(
            "grid_simple_matrix coefficient arrays (NC1={nc1}, NC2={nc2}) overrun the \
             {section_len}-octet section"
        )));
    }

    Ok(MatrixHeader {
        packed_data_begins,
        extended_flag,
        nr,
        nc,
        data_offset,
    })
}

#[derive(Debug)]
/// The [`Grib1Packing`] decoder for the `matrixOfValues` form of simple packing.
pub(crate) struct MatrixPacking;

impl Grib1Packing for MatrixPacking {
    fn decode(
        &self,
        bds: &[u8],
        header: &BdsHeader,
        decimal_scale: i16,
        bitmap: Option<&[bool]>,
        expected_count: usize,
        _runs: StoredRuns<'_>,
    ) -> Result<Vec<Option<f64>>, FieldglassError> {
        let section_len = header.section_len as usize;
        if bds.len() < section_len {
            return Err(FieldglassError::Parse(format!(
                "grid_simple_matrix BDS shorter than declared section_len {section_len}"
            )));
        }
        let matrix = parse_matrix_header(bds, section_len)?;

        if matrix.matrix_of_values() {
            // A genuine NR×NC matrix at every grid point yields `NR·NC` values
            // per point, so it cannot satisfy this "one Option<f64> per grid
            // point" contract or render as a single 2-D panel. The full matrix
            // is decoded through the dedicated [`decode_matrix_of_values`] entry
            // (surfaced as `Grib1Reader::decode_matrix_message`); reject it here
            // so the scalar path stays sound.
            return Err(FieldglassError::UnsupportedSection(format!(
                "BDS uses grid_simple_matrix with matrixOfValues set \
                 (NR={}, NC={}): a per-grid-point {}×{} matrix is not a single \
                 2-D field — decode it via Grib1Reader::decode_matrix_message.",
                matrix.nr, matrix.nc, matrix.nr, matrix.nc
            )));
        }

        // matrixOfValues = 0: the body is plain simple packing behind the
        // matrix header. Constant field (bits_per_value == 0) still applies.
        let scaling = message_scaling(header, decimal_scale);
        let present = present_count(bitmap, expected_count)?;

        if header.bits_per_value == 0 {
            return materialize_constant(scaling.constant(), bitmap, expected_count);
        }
        if header.bits_per_value > 32 {
            return Err(FieldglassError::packed_width(
                "grid_simple_matrix bits_per_value",
                header.bits_per_value.into(),
            ));
        }

        let packed = &bds[matrix.data_offset..section_len];
        let stored_count = (packed.len() * 8) / header.bits_per_value as usize;
        if stored_count < present {
            return Err(FieldglassError::Parse(format!(
                "grid_simple_matrix holds {} but {present} {} required",
                counted(stored_count, "value"),
                if present == 1 { "is" } else { "are" }
            )));
        }

        let decoded = unpack_simple(packed, header.bits_per_value, &scaling, present)?;
        interleave_with_bitmap(decoded, bitmap, expected_count)
    }
}

/// Whether a `grid_simple_matrix` BDS actually carries a matrix at every grid
/// point, as opposed to a scalar field behind the same sub-header.
///
/// The `packingType` label alone does not answer this: `matrixOfValues = 0` is
/// a plain simple-packed field that [`MatrixPacking::decode`] handles, and only
/// `matrixOfValues = 1` needs [`decode_matrix_of_values`]. Routing on the label
/// sends half of them to the wrong entry point, so
/// [`crate::Grib1Reader::try_message_kind`] asks this instead.
///
/// `false` for anything that is not `grid_simple_matrix` packing at all, and
/// for a sub-header too truncated or malformed to read — neither is a matrix
/// field, and this is a routing hint, not a decode.
pub(crate) fn is_matrix_of_values(bds: &[u8], header: &BdsHeader) -> bool {
    if header.is_spherical_harmonic
        || header.is_complex_packing
        || header.is_integer_data
        || !header.has_extra_flags
    {
        return false;
    }
    let section_len = header.section_len as usize;
    // `parse_matrix_header` bounds its reads by `section_len` and documents
    // this as a caller invariant.
    if bds.len() < section_len {
        return false;
    }
    parse_matrix_header(bds, section_len).is_ok_and(MatrixHeader::matrix_of_values)
}

/// A decoded `matrixOfValues = 1` field: an `nr × nc` matrix at every grid
/// point. `values` is `expected_count · nr · nc` long, laid out grid-point
/// major (scan order) with the `nr·nc` matrix cells of each point stored
/// consecutively in their on-the-wire order; `None` marks a bitmap-masked
/// cell or grid point.
#[derive(Debug, Clone)]
pub(crate) struct MatrixValues {
    /// Rows of each grid point's matrix (`NR`).
    pub nr: usize,
    /// Columns of each grid point's matrix (`NC`).
    pub nc: usize,
    /// The cells themselves — see the type docs for the layout.
    pub values: Vec<Option<f64>>,
}

/// Decode a `grid_simple_matrix` BDS with `matrixOfValues = 1`.
///
/// Mirrors eccodes' `grib1/data.grid_simple_matrix.def` matrix branch and the
/// `DataG1SecondaryBitmap`/`data_apply_bitmap` accessors. The wire layout after
/// the matrix sub-header (see [`MatrixHeader`]) is:
///
/// 1. **secondary bitmaps** — `N · (NR·NC)` bits, where `N`
///    (`octetAtWichPackedDataBegins`) is the number of present grid points.
///    For each present grid point these `NR·NC` bits mark which matrix cells
///    carry a value.
/// 2. **coded values** — simple-packed, one per set secondary-bitmap bit.
///
/// Reconstruction walks the `expected_count` grid points in scan order: a point
/// present in the primary (`bitmap`/BMS) consumes its `NR·NC` secondary bits —
/// each set bit pulls the next coded value, each clear bit yields `None` — while
/// an absent point contributes `NR·NC` `None`s and consumes no secondary bits
/// (matching eccodes' zero-fill). `N` must equal the number of present primary
/// points.
///
/// > Note: eccodes 2.34.1 can neither encode nor decode this variant (it
/// > asserts out), so there is no `grib_get_data` oracle; the decoder is
/// > validated against the eccodes *definition*/accessor source and a
/// > hand-computed fixture. See `tests/fixtures/NOTICE.md`.
pub(crate) fn decode_matrix_of_values(
    bds: &[u8],
    header: &BdsHeader,
    decimal_scale: i16,
    bitmap: Option<&[bool]>,
    expected_count: usize,
) -> Result<MatrixValues, FieldglassError> {
    // Confirm the message is actually grid_simple_matrix before reading the
    // matrix sub-header. Other packings repurpose octets 11–24 differently —
    // notably general-extended second-order packing, whose complex-context
    // extendedFlag bit 0x08 (`generalExtended2ordr`) collides with this
    // context's `matrixOfValues` mask — so without this guard a non-matrix
    // message could be silently mis-read as a matrix. The flag combination is
    // the same one `decoder_for` routes to `MatrixPacking`.
    if header.is_spherical_harmonic
        || header.is_complex_packing
        || header.is_integer_data
        || !header.has_extra_flags
    {
        return Err(FieldglassError::Parse(
            "message is not grid_simple_matrix packing (BDS flags: expected \
             complexPacking=0, integerPointValues=0, additionalFlagPresent=1); \
             decode_matrix_message only applies to matrix-of-values fields."
                .into(),
        ));
    }

    let section_len = header.section_len as usize;
    if bds.len() < section_len {
        return Err(FieldglassError::Parse(format!(
            "grid_simple_matrix BDS shorter than declared section_len {section_len}"
        )));
    }
    let matrix = parse_matrix_header(bds, section_len)?;
    if !matrix.matrix_of_values() {
        return Err(FieldglassError::Parse(
            "grid_simple_matrix message has matrixOfValues = 0 (a scalar field); \
             decode it with decode_message_values, not as a matrix."
                .into(),
        ));
    }
    // eccodes' data.grid_simple_matrix.def treats matrixOfValues = 1 as always
    // carrying secondary bitmaps (its `secondaryBitmapPresent == 0` guard is a
    // `not_implemented` error). We rely on that layout, so require the bit.
    if !matrix.secondary_bitmap_present() {
        return Err(FieldglassError::UnsupportedSection(
            "grid_simple_matrix with matrixOfValues = 1 but secondaryBitmapPresent = 0 \
             is not implemented (no defined layout in eccodes' GRIB1 templates)."
                .into(),
        ));
    }
    // Zero bits is a constant field, read below as every simple packing reads
    // it; GRIB2's matrix decoder does the same, in the same order (#846, #2155).
    if header.bits_per_value > 32 {
        return Err(FieldglassError::packed_width(
            "grid_simple_matrix bits_per_value",
            header.bits_per_value.into(),
        ));
    }

    let datum = (matrix.nr as usize)
        .checked_mul(matrix.nc as usize)
        .filter(|d| *d > 0)
        .ok_or_else(|| {
            FieldglassError::Parse(format!(
                "grid_simple_matrix datum size NR×NC = {}×{} is zero or overflows",
                matrix.nr, matrix.nc
            ))
        })?;
    // The bitmap first, as GRIB2's matrix decoder checks it, so a
    // wrong-length one is named the same way in both editions (#824).
    super::check_bitmap_len(bitmap, expected_count)?;

    // `octetAtWichPackedDataBegins` is repurposed as N, the count of present
    // grid points; it must agree with the primary bitmap.
    let n = matrix.packed_data_begins as usize;
    let present_primary = present_count(bitmap, expected_count)?;
    if n != present_primary {
        return Err(FieldglassError::Parse(format!(
            "grid_simple_matrix N (octetAtWichPackedDataBegins = {n}) disagrees with {}",
            counted(present_primary, "present grid point")
        )));
    }

    // Secondary bitmaps: N·datum bits immediately after the matrix sub-header.
    // Counted in `u64`, so a 32-bit build counts them as a 64-bit one does,
    // and checked against the section before the cap: bitmaps the section
    // can't hold are damage at any size (#2572).
    let sec_count = (n as u64).saturating_mul(datum as u64);
    let sec_bytes = sec_count.div_ceil(8);
    if (section_len as u64) < (matrix.data_offset as u64).saturating_add(sec_bytes) {
        return Err(FieldglassError::Parse(format!(
            "grid_simple_matrix secondary bitmaps ({counted_a}) overrun the section",
            counted_a = counted(sec_bytes, "byte")
        )));
    }
    // The flattened output has `expected_count · datum` cells, a `None` even
    // for an absent point. With a primary bitmap that marks every point absent,
    // N = 0 leaves the secondary bitmaps and the coded stream empty, so every
    // section-length check above passes whatever NR·NC says (#802). Bound it
    // here by the rule GRIB2 and `expand_matrix` apply, before anything is
    // unpacked. GRIB1 states no count of coded values, so the section's
    // length bounds nothing more without unpacking the bitmaps.
    fieldglass_core::matrix::matrix_cell_count(expected_count, datum)?;
    // Under the cap, so both fit, and the bitmaps end within the section.
    let (sec_count, sec_bytes) = (sec_count as usize, sec_bytes as usize);
    let sec_end = matrix.data_offset + sec_bytes;
    let secondary =
        unpack_bitmap(&bds[matrix.data_offset..sec_end], sec_count).ok_or_else(|| {
            FieldglassError::Parse(format!(
                "grid_simple_matrix secondary bitmaps: {} {} fewer than {}",
                counted(sec_bytes, "byte"),
                if sec_bytes == 1 { "holds" } else { "hold" },
                counted(sec_count, "bit")
            ))
        })?;

    // Coded values: one simple-packed value per set secondary bit.
    let coded_count = count_present(&secondary);
    let scaling = message_scaling(header, decimal_scale);
    // Zero bits: every coded value is `R·10^-D`, as in simple packing.
    let coded = if header.bits_per_value == 0 {
        vec![scaling.constant(); coded_count]
    } else {
        unpack_simple(
            &bds[sec_end..section_len],
            header.bits_per_value,
            &scaling,
            coded_count,
        )?
    };

    let values =
        fieldglass_core::matrix::expand_matrix(&secondary, coded, bitmap, expected_count, datum)?;
    Ok(MatrixValues {
        nr: matrix.nr as usize,
        nc: matrix.nc as usize,
        values,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A declared section shorter than the coefficient arrays must error, not
    /// drive a `&bds[data_offset..section_len]` slice with `start > end`.
    #[test]
    fn parse_rejects_data_offset_past_section() {
        // NC1 = 4 ⇒ data_offset = 24 + 4·4 = 40, past a 24-octet section. The
        // backing slice is longer (as it can be when the IS span exceeds the
        // declared BDS length), so only the section_len bound catches it.
        let mut bds = vec![0u8; 64];
        bds[19] = 4; // NC1
        let err = parse_matrix_header(&bds, 24).unwrap_err();
        assert!(matches!(err, FieldglassError::Parse(_)), "got {err:?}");
    }

    #[test]
    fn parse_rejects_section_below_fixed_header() {
        let bds = vec![0u8; 64];
        let err = parse_matrix_header(&bds, 20).unwrap_err();
        assert!(matches!(err, FieldglassError::Parse(_)), "got {err:?}");
    }

    /// `decode_matrix_of_values` must reject a non-matrix message up front —
    /// e.g. complex/second-order packing, whose complex-context extendedFlag
    /// bit 0x08 would otherwise be misread as `matrixOfValues`.
    #[test]
    fn decode_rejects_non_matrix_packing() {
        let header = BdsHeader {
            section_len: 32,
            is_spherical_harmonic: false,
            is_complex_packing: true, // second-order, not grid_simple_matrix
            is_integer_data: false,
            has_extra_flags: true,
            unused_trailing_bits: 0,
            binary_scale_factor: 0,
            reference_value: 0.0,
            bits_per_value: 8,
            spherical_extended: None,
            complex_extended: None,
        };
        let bds = vec![0u8; 32];
        let err = decode_matrix_of_values(&bds, &header, 0, None, 4).unwrap_err();
        assert!(matches!(err, FieldglassError::Parse(_)), "got {err:?}");
    }
}

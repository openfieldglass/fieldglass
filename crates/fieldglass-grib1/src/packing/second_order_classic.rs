//! GRIB1 BDS "classic" (pre-ECMWF-extended) second-order packing decoders:
//! `grid_second_order_row_by_row`, `grid_second_order_constant_width`, and
//! `grid_second_order_general_grib1`.
//!
//! These are the original WMO second-order grid-point packings (WMO No. 306,
//! Manual on Codes Vol I.2, FM 92 GRIB edition 1; see also ECMWF's
//! <https://codes.ecmwf.int/grib/format/grib1/packing/3/>). They predate — and
//! are structurally distinct from — the ECMWF "general-extended" family in
//! [`super::second_order`]: there is **no spatial differencing (SPD)** and no
//! `widthOfWidths`/`widthOfLengths`/`NL` group-descriptor block. Instead the
//! grid is split into groups, each with a first-order reference value, and the
//! second-order residual within a group is packed at the group's bit width
//! (width 0 ⇒ run of constant values — the WMO run-length case).
//!
//! eccodes dispatches these three via the BDS extended-flag bits (octet 14;
//! `grib1/section.4.def`), all with `generalExtended2ordr = 0`:
//!
//! | packingType                       | secondaryBitmapPresent | secondOrderOfDifferentWidth |
//! |-----------------------------------|:----------------------:|:---------------------------:|
//! | `grid_second_order_row_by_row`    | 0 (implied)            | 1 (per-group widths)        |
//! | `grid_second_order_constant_width`| 1                      | 0 (single shared width)     |
//! | `grid_second_order_general_grib1` | 1                      | 1 (per-group widths)        |
//!
//! Wire layout common to all three (0-indexed byte offsets within the BDS;
//! `widthOfFirstOrderValues` is the octet-11 bits-per-value field; `N1`/`N2`
//! are the octet-12-13 / octet-15-16 pointers parsed in [`crate::bds`]):
//!
//! ```text
//! 0..2    section_len
//! 3       flag (complex + extra-flags bits)
//! 4..5    binaryScaleFactor E
//! 6..9    referenceValue R (IBM float)
//! 10      widthOfFirstOrderValues
//! 11..12  N1   (octet pointer to first-order values)
//! 13      extendedFlag
//! 14..15  N2   (octet pointer to second-order values)
//! 16..17  codedNumberOfFirstOrderPackedValues  (numberOfGroups, sans extraValues)
//! 18..19  numberOfSecondOrderPackedValues (P2)
//! 20      extraValues  (numberOfGroups = coded + 65536·extraValues)
//! 21..    groupWidth(s): constant_width has ONE octet here; row_by_row and
//!         general_grib1 have `numberOfGroups` octets (one width per group).
//! ↑ offsetBeforeData = 22 (constant_width) or 21 + numberOfGroups (others)
//!         constant_width / general_grib1: secondary bitmap — P2 bits marking
//!           where each new group begins, padded to a whole octet.
//!         (row_by_row omits it; the implied bitmap sets one group per row.)
//!         first-order values: numberOfGroups @ widthOfFirstOrderValues bits,
//!           padded to a whole octet.
//!         second-order values: per group, its points at the group's width.
//! ```
//!
//! Reconstruction mirrors eccodes' `DataG1SecondOrder{RowByRow,ConstantWidth,
//! General}Packing::unpack`: read the descriptors, expand each group to
//! `firstOrderValues[g] + residual` (or just `firstOrderValues[g]` for a
//! zero-width group), then `value = (R + X·2^E) / 10^D`.

use fieldglass_core::error::counted;
use fieldglass_core::{
    FieldglassError, StoredRuns,
    bitmap::unpack_bitmap,
    bits::{BitReader, bits_to_bytes},
    output_limits::group_needs,
    packing_groups::expand_group_into,
};

use crate::bds::BdsHeader;

/// Byte offset within the BDS where the group descriptors begin (octet 22,
/// 1-indexed), i.e. just past the 21-byte classic second-order header. For
/// constant_width this holds one `groupWidth` octet; for row_by_row and
/// general_grib1 it holds `numberOfGroups` per-group width octets.
const GROUP_DESCRIPTORS_START: usize = 21;

/// The widest packed field this build reads: one `BitReader::read_bits`.
const MAX_BIT_WIDTH: u8 = 32;

/// Refuse a bit width wider than [`MAX_BIT_WIDTH`], naming the offending
/// field: up to 64 bits as a width this build does not read, wider as damage
/// ([`FieldglassError::packed_width`], #2155).
fn check_width(width: u8, what: &str) -> Result<(), FieldglassError> {
    if width > MAX_BIT_WIDTH {
        return Err(FieldglassError::packed_width(
            &format!("BDS {what}"),
            width.into(),
        ));
    }
    Ok(())
}

/// The header fields shared by all three classic second-order layouts, parsed
/// and bounds-checked once by [`common_header`].
struct ClassicHeader {
    /// `codedNumberOfFirstOrderPackedValues + 65536·extraValues`.
    num_groups: usize,
    /// `numberOfSecondOrderPackedValues` (octets 19-20).
    p2: usize,
    /// `widthOfFirstOrderValues` (the octet-11 bits-per-value field).
    width_of_first: u8,
}

/// Parse and validate the header fields common to every classic second-order
/// layout (numberOfGroups, P2, widthOfFirstOrderValues).
fn common_header(
    bds: &[u8],
    header: &BdsHeader,
    expected_count: usize,
) -> Result<ClassicHeader, FieldglassError> {
    let bds_len = header.section_len as usize;
    if bds.len() < bds_len {
        return Err(FieldglassError::Parse(format!(
            "BDS body shorter than declared section_len {bds_len}"
        )));
    }
    if bds_len < 22 {
        return Err(FieldglassError::Parse(format!(
            "BDS too short ({bds_len}) for classic second-order header"
        )));
    }
    let coded = u16::from_be_bytes([bds[16], bds[17]]) as usize;
    let p2 = u16::from_be_bytes([bds[18], bds[19]]) as usize;
    let extra = bds[20] as usize;
    let num_groups = coded
        .checked_add(65536usize.saturating_mul(extra))
        .ok_or_else(|| FieldglassError::Parse("BDS num_groups overflows usize".into()))?;
    if num_groups == 0 {
        return Err(FieldglassError::Parse(
            "BDS reports zero groups for second-order packing".into(),
        ));
    }
    if num_groups > expected_count {
        return Err(FieldglassError::Parse(format!(
            "BDS reports {} but grid only has {}",
            counted(num_groups, "group"),
            counted(expected_count, "point")
        )));
    }
    let width_of_first = header.bits_per_value;
    check_width(width_of_first, "widthOfFirstOrderValues")?;
    Ok(ClassicHeader {
        num_groups,
        p2,
        width_of_first,
    })
}

/// Read `count` unsigned values of `width` bits from `bds[start..]` as a
/// byte-aligned block, returning the values and the byte offset just past it.
fn read_block(
    bds: &[u8],
    start: usize,
    count: usize,
    width: u8,
    what: &str,
) -> Result<(Vec<u32>, usize), FieldglassError> {
    let nbytes = bits_to_bytes(count, width as usize).ok_or_else(|| {
        FieldglassError::Parse(format!(
            "BDS {what} byte length overflows ({count}×{width} bits)"
        ))
    })?;
    let end = start
        .checked_add(nbytes)
        .ok_or_else(|| FieldglassError::Parse(format!("BDS {what} offset overflows usize")))?;
    let slot = bds
        .get(start..end)
        .ok_or_else(|| FieldglassError::Parse(format!("BDS too short for {what} section")))?;
    let mut reader = BitReader::new(slot);
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        out.push(reader.read_bits(width)?);
    }
    Ok((out, end))
}

/// Read the `count`-bit secondary bitmap at `bds[start..]`, a byte-aligned
/// block of one bit per point, returning the flags and the byte offset just
/// past it. The bits are unpacked by the proved
/// `fieldglass_core::bitmap::unpack_bitmap`.
fn read_bitmap_block(
    bds: &[u8],
    start: usize,
    count: usize,
) -> Result<(Vec<bool>, usize), FieldglassError> {
    let end = start.checked_add(count.div_ceil(8)).ok_or_else(|| {
        FieldglassError::Parse("BDS secondaryBitmap offset overflows usize".into())
    })?;
    let bits = bds
        .get(start..end)
        .and_then(|slot| unpack_bitmap(slot, count))
        .ok_or_else(|| {
            FieldglassError::Parse("BDS too short for secondaryBitmap section".into())
        })?;
    Ok((bits, end))
}

/// Read the `numberOfGroups` per-group width octets at [`GROUP_DESCRIPTORS_START`]
/// (row_by_row / general_grib1), validating each width and returning the slice
/// plus the byte offset just past it (= `offsetBeforeData`).
fn read_group_widths<'a>(
    bds: &'a [u8],
    num_groups: usize,
    what: &str,
) -> Result<(&'a [u8], usize), FieldglassError> {
    let end = GROUP_DESCRIPTORS_START
        .checked_add(num_groups)
        .ok_or_else(|| {
            FieldglassError::Parse(format!("BDS {what} groupWidths offset overflows"))
        })?;
    let widths = bds
        .get(GROUP_DESCRIPTORS_START..end)
        .ok_or_else(|| FieldglassError::Parse(format!("BDS too short for {what} groupWidths")))?;
    for &w in widths {
        check_width(w, &format!("{what} groupWidth"))?;
    }
    Ok((widths, end))
}

/// Refuse a section whose second-order residuals, `bits` of them from
/// `bds[x_start..]`, are not all there, before the output is reserved
/// (#1001).
fn check_residual_bits(
    bits: u64,
    bds: &[u8],
    x_start: usize,
    what: &str,
) -> Result<(), FieldglassError> {
    let held = (bds.len().saturating_sub(x_start) as u64).saturating_mul(8);
    if bits > held {
        return Err(FieldglassError::Parse(format!(
            "BDS {what} second-order values need {} but the section holds {held}",
            counted(bits, "bit")
        )));
    }
    Ok(())
}

/// `grid_second_order_row_by_row` (implied secondary bitmap: one group per
/// row, `numberOfGroups == numberOfRows`; per-group widths). No SPD, no stored
/// secondary bitmap.
///
/// Group `j` holds row `j`'s points: the column count on a regular grid,
/// `pl[j]` on a reduced one — eccodes' `numbersPerRow` in
/// `DataG1SecondOrderRowByRowPacking::unpack`.
///
/// The values are returned in stored order even when octet 14's zig-zag bit is
/// set. eccodes' data definition for this packing is the one second-order
/// definition with no `data_apply_boustrophedonic` wrapper, so it ignores the
/// bit, where this decoder used to reverse the odd rows anyway (#611).
pub(crate) fn decode_row_by_row(
    bds: &[u8],
    header: &BdsHeader,
    decimal_scale: i16,
    bitmap: Option<&[bool]>,
    expected_count: usize,
    runs: StoredRuns<'_>,
) -> Result<Vec<Option<f64>>, FieldglassError> {
    header.complex_extended.ok_or_else(|| {
        FieldglassError::Parse("row_by_row decoder without complex_extended".into())
    })?;
    let ClassicHeader {
        num_groups,
        width_of_first,
        // P2 is unused here: the point count is derived from the rows.
        ..
    } = common_header(bds, header, expected_count)?;

    // The widths first: they are one octet per group, so the section proves
    // the group count before the row lengths are laid out for it (#1001).
    // The other way round, a 22-byte section stating 16 Mi groups had a
    // vector of 16 Mi row lengths built before the widths were found missing.
    let (group_widths, fo_start) = read_group_widths(bds, num_groups, "row_by_row")?;
    let row_lengths = row_lengths(runs, num_groups, expected_count)?;

    // offsetBeforeData = 21 + numberOfGroups: first-order values, then the
    // per-group second-order residual stream.
    let (first_order, x_start) = read_block(
        bds,
        fo_start,
        num_groups,
        width_of_first,
        "firstOrderValues",
    )?;

    // Every row's residuals must be in the section before the grid's worth
    // of output is reserved (#1001); a zero-width row repeats its first-order
    // value and needs none.
    let needs = group_needs(num_groups, |g| {
        Ok::<_, FieldglassError>((u64::from(group_widths[g]), row_lengths[g] as u64))
    })?;
    check_residual_bits(needs.offset_bits, bds, x_start, "row_by_row")?;

    let mut so = BitReader::new(&bds[x_start..]);
    let mut x: Vec<i64> = Vec::with_capacity(expected_count);
    for ((&w, &ref_raw), len) in group_widths.iter().zip(&first_order).zip(row_lengths) {
        // One group a row here (#1527).
        fieldglass_core::cancel::check()?;
        // A zero-width group is a run of its first-order reference; otherwise
        // each point is the reference plus a residual at the group's width.
        expand_group_into(&mut so, w, len, ref_raw, &mut x)?;
    }

    super::finalize_stored_order(x, header, decimal_scale, None, bitmap, expected_count)
}

/// The length of each of `row_by_row`'s `num_groups` groups, one per row,
/// checked to cover exactly `expected_count` points.
fn row_lengths(
    runs: StoredRuns<'_>,
    num_groups: usize,
    expected_count: usize,
) -> Result<Vec<usize>, FieldglassError> {
    let lengths: Vec<usize> = match runs {
        StoredRuns::Uniform(0) => {
            return Err(FieldglassError::Parse(
                "row_by_row needs a non-zero column count".into(),
            ));
        }
        StoredRuns::Uniform(cols) => vec![cols; num_groups],
        StoredRuns::Ragged(pl) if pl.len() != num_groups => {
            return Err(FieldglassError::Parse(format!(
                "row_by_row: numberOfGroups {num_groups} != {} in PL",
                counted(pl.len(), "row")
            )));
        }
        StoredRuns::Ragged(pl) => pl.iter().map(|&n| n as usize).collect(),
    };
    let total = lengths
        .iter()
        .try_fold(0usize, |sum, &n| sum.checked_add(n));
    if total != Some(expected_count) {
        return Err(FieldglassError::Parse(format!(
            "row_by_row: {} {} {}, not {expected_count}",
            counted(num_groups, "row"),
            if num_groups == 1 { "holds" } else { "hold" },
            total.map_or_else(
                || "more than usize::MAX points".to_string(),
                |t| counted(t, "point")
            )
        )));
    }
    Ok(lengths)
}

/// `grid_second_order_constant_width` — an explicit secondary bitmap (P2 bits,
/// a 1 marking each new group) plus a **single** `groupWidth` octet shared by
/// every group. Mirrors eccodes' `DataG1SecondOrderConstantWidthPacking::unpack`.
pub(crate) fn decode_constant_width(
    bds: &[u8],
    header: &BdsHeader,
    decimal_scale: i16,
    bitmap: Option<&[bool]>,
    expected_count: usize,
    runs: StoredRuns<'_>,
) -> Result<Vec<Option<f64>>, FieldglassError> {
    // Presence, not the value: the zig-zag bit is read where it is used, in
    // `finalize_second_order`. This decoder still refuses a section that has no
    // extended flags at all.
    header.complex_extended.ok_or_else(|| {
        FieldglassError::Parse("constant_width decoder without complex_extended".into())
    })?;
    let ClassicHeader {
        num_groups,
        p2,
        width_of_first,
    } = common_header(bds, header, expected_count)?;

    // numberOfSecondOrderPackedValues is the full point count for this packing.
    if p2 != expected_count {
        return Err(FieldglassError::Parse(format!(
            "constant_width: P2={p2} != grid points {expected_count}"
        )));
    }

    // A single shared group width occupies the one descriptor octet (octet 22).
    let group_width = bds[GROUP_DESCRIPTORS_START];
    check_width(group_width, "constant_width groupWidth")?;

    // offsetBeforeData = byte 22: secondary bitmap (P2 × 1 bit, byte-aligned),
    // then first-order values, then a flat second-order residual stream (one
    // residual per point, since the width is constant — no per-group lengths).
    let data_start = GROUP_DESCRIPTORS_START + 1;
    let (sec_bitmap, after_sec) = read_bitmap_block(bds, data_start, p2)?;
    let (first_order, after_fo) = read_block(
        bds,
        after_sec,
        num_groups,
        width_of_first,
        "firstOrderValues",
    )?;

    let deltas = if group_width > 0 {
        read_block(bds, after_fo, p2, group_width, "secondOrderValues")?.0
    } else {
        Vec::new()
    };

    // Walk the points, mirroring eccodes' `i += secondaryBitmap[n]`: the group
    // index starts at -1 and each 1 bit advances it to the next group's
    // first-order reference. eccodes uses 0 when the index runs out of range
    // (ECC-1703), so mirror that rather than erroring.
    let mut x: Vec<i64> = Vec::with_capacity(p2);
    let mut group: isize = -1;
    for (n, &bit) in sec_bitmap.iter().enumerate() {
        group += isize::from(bit);
        let ref_val = usize::try_from(group)
            .ok()
            .and_then(|g| first_order.get(g))
            .map_or(0, |&fo| fo as i64);
        let val = if group_width > 0 {
            ref_val.wrapping_add(deltas[n] as i64)
        } else {
            ref_val
        };
        x.push(val);
    }

    super::finalize_second_order(x, header, decimal_scale, runs, bitmap, expected_count)
}

/// `grid_second_order_general_grib1` — an explicit secondary bitmap whose 1
/// bits delimit **variable-length** groups, combined with per-group widths
/// (`groupWidths[numberOfGroups]`). Mirrors eccodes'
/// `DataG1SecondOrderGeneralPacking::unpack`: each group's length is the run
/// from its leading 1 bit up to the next one (a sentinel 1 closes the last
/// group); a zero-width group is a run of its constant first-order value.
pub(crate) fn decode_general(
    bds: &[u8],
    header: &BdsHeader,
    decimal_scale: i16,
    bitmap: Option<&[bool]>,
    expected_count: usize,
    runs: StoredRuns<'_>,
) -> Result<Vec<Option<f64>>, FieldglassError> {
    // Presence, not the value: the zig-zag bit is read where it is used, in
    // `finalize_second_order`. This decoder still refuses a section that has no
    // extended flags at all.
    header.complex_extended.ok_or_else(|| {
        FieldglassError::Parse("general_grib1 decoder without complex_extended".into())
    })?;
    let ClassicHeader {
        num_groups,
        p2,
        width_of_first,
    } = common_header(bds, header, expected_count)?;

    if p2 != expected_count {
        return Err(FieldglassError::Parse(format!(
            "general_grib1: P2={p2} != grid points {expected_count}"
        )));
    }

    let (group_widths, off) = read_group_widths(bds, num_groups, "general_grib1")?;

    // offsetBeforeData = 21 + numberOfGroups: secondary bitmap, first-order
    // values, then the per-group residual stream.
    let (sec_bitmap, after_sec) = read_bitmap_block(bds, off, p2)?;
    let (first_order, x_start) = read_block(
        bds,
        after_sec,
        num_groups,
        width_of_first,
        "firstOrderValues",
    )?;

    // Group starts are the 1 bits; group g spans starts[g]..starts[g+1] (P2
    // closes the last). A well-formed message has exactly numberOfGroups of
    // them, the first at index 0.
    let starts: Vec<usize> = sec_bitmap
        .iter()
        .enumerate()
        .filter_map(|(n, &b)| b.then_some(n))
        .collect();
    if starts.len() != num_groups {
        return Err(FieldglassError::Parse(format!(
            "general_grib1: secondary bitmap has {} group starts but numberOfGroups={num_groups}",
            starts.len()
        )));
    }
    if starts.first() != Some(&0) {
        return Err(FieldglassError::Parse(
            "general_grib1: secondary bitmap does not start a group at index 0".into(),
        ));
    }

    let needs = group_needs(num_groups, |g| {
        let end = starts.get(g + 1).copied().unwrap_or(p2);
        Ok::<_, FieldglassError>((u64::from(group_widths[g]), (end - starts[g]) as u64))
    })?;
    check_residual_bits(needs.offset_bits, bds, x_start, "general_grib1")?;

    let mut so = BitReader::new(&bds[x_start..]);
    let mut x: Vec<i64> = Vec::with_capacity(p2);
    for (g, &start) in starts.iter().enumerate() {
        fieldglass_core::cancel::check_every(g)?;
        let end = starts.get(g + 1).copied().unwrap_or(p2);
        let len = end - start;
        expand_group_into(&mut so, group_widths[g], len, first_order[g], &mut x)?;
    }

    super::finalize_second_order(x, header, decimal_scale, runs, bitmap, expected_count)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bds::ComplexExtendedHeader;

    /// A `row_by_row` section of two groups over six points: 8-bit first-order
    /// values 5 and 10, group widths 0 and 3, and the second group's residuals
    /// 0, 1, 2, 3. Laid out as a two-row reduced grid of 2 and 4 points, it
    /// decodes to `5 5 10 11 12 13`; `extended_flag` is octet 14.
    fn stub_row_by_row(extended_flag: u8) -> (Vec<u8>, BdsHeader) {
        let mut bds = vec![0u8; 23 + 2 + 2];
        let len = bds.len() as u8;
        bds[0..3].copy_from_slice(&[0, 0, len]);
        bds[17] = 2; // codedNumberOfGroups = 2
        bds[19] = 6; // numberOfSecondOrderPackedValues
        bds[21] = 0; // groupWidths
        bds[22] = 3;
        bds[23] = 5; // firstOrderValues
        bds[24] = 10;
        // Residuals 0, 1, 2, 3 at 3 bits: 000 001 010 011, then padding.
        bds[25] = 0b0000_0101;
        bds[26] = 0b0011_0000;
        let header = BdsHeader {
            section_len: u32::from(len),
            is_spherical_harmonic: false,
            is_complex_packing: true,
            is_integer_data: false,
            has_extra_flags: false,
            unused_trailing_bits: 0,
            binary_scale_factor: 0,
            reference_value: 0.0,
            bits_per_value: 8,
            spherical_extended: None,
            complex_extended: Some(ComplexExtendedHeader {
                n1: 24,
                extended_flag,
            }),
        };
        (bds, header)
    }

    /// secondOrderOfDifferentWidth, no secondary bitmap, no general-extended:
    /// `grid_second_order_row_by_row`.
    const ROW_BY_ROW: u8 = 0x10;
    const ZIGZAG: u8 = 0x04;

    fn present(values: Vec<Option<f64>>) -> Vec<f64> {
        values.into_iter().map(|v| v.expect("no bit-map")).collect()
    }

    /// A reduced grid's group `j` holds `pl[j]` points. A decoder that sized
    /// both groups by one width would put three points in each and read the
    /// second group's residuals from the wrong row.
    #[test]
    fn row_by_row_sizes_each_group_by_its_rows_points() {
        let (bds, header) = stub_row_by_row(ROW_BY_ROW);
        let values = decode_row_by_row(&bds, &header, 0, None, 6, StoredRuns::Ragged(&[2, 4]))
            .expect("a two-row reduced grid decodes");
        assert_eq!(present(values), [5.0, 5.0, 10.0, 11.0, 12.0, 13.0]);
    }

    /// eccodes' row-by-row data definition has no boustrophedonic wrapper, so
    /// the zig-zag bit leaves the values in stored order. Reversing the second
    /// row would give `13 12 11 10`.
    #[test]
    fn row_by_row_ignores_the_zigzag_bit() {
        let (bds, header) = stub_row_by_row(ROW_BY_ROW | ZIGZAG);
        assert_eq!(header.packing_type_label(), "grid_second_order_row_by_row");
        let values = decode_row_by_row(&bds, &header, 0, None, 6, StoredRuns::Ragged(&[2, 4]))
            .expect("decodes");
        assert_eq!(present(values), [5.0, 5.0, 10.0, 11.0, 12.0, 13.0]);
    }

    /// The row count must be the group count, and the rows must hold every
    /// point; either mismatch is refused rather than read off the end.
    #[test]
    fn row_by_row_refuses_rows_that_do_not_match_the_section() {
        let (bds, header) = stub_row_by_row(ROW_BY_ROW);
        for (runs, what) in [
            (StoredRuns::Ragged(&[6]), "one row for two groups"),
            (StoredRuns::Ragged(&[2, 3]), "rows short of the point count"),
            (
                StoredRuns::Ragged(&[u32::MAX, u32::MAX]),
                "rows past the point count",
            ),
            (StoredRuns::Uniform(2), "columns short of the point count"),
            (StoredRuns::Uniform(0), "no column count"),
        ] {
            let err = decode_row_by_row(&bds, &header, 0, None, 6, runs).expect_err(what);
            assert!(
                matches!(&err, FieldglassError::Parse(msg) if msg.contains("row_by_row")),
                "{what}: expected a row_by_row Parse error, got {err:?}"
            );
        }
    }
}

//! GRIB1 BDS general-extended second-order (`grid_second_order_*`) decoder.
//!
//! Wire layout (translated from eccodes' `grib1/section.4.def` and
//! `grib1/data.grid_second_order.def`, byte offsets 0-indexed within the
//! BDS):
//!
//! ```text
//! 0..2    section_len
//! 3       flag (sph / complex / int / extra-flags / unused trailing bits)
//! 4..5    binaryScaleFactor (E, sign-magnitude i16)
//! 6..9    referenceValue (R, IBM single-precision)
//! 10      widthOfFirstOrderValues (= bits-per-value field repurposed)
//! 11..12  N1   — byte offset to first-order reference values
//! 13      extendedFlag — see ComplexExtendedHeader bit accessors
//! 14..15  N2   — byte offset to second-order packed values
//! 16..17  codedNumberOfGroups
//! 18..19  numberOfSecondOrderPackedValues (P2)
//! 20      extraValues (numberOfGroups = codedNumberOfGroups + 65536·extraValues)
//! 21      widthOfWidths
//! 22      widthOfLengths
//! 23..24  NL
//! 25      widthOfSPD       — only when orderOfSPD > 0
//! 26..    SPD predictor values, each at widthOfSPD bits, sign-magnitude
//!         (orderOfSPD of them); then group widths (numberOfGroups @
//!         widthOfWidths bits); then group lengths (numberOfGroups @
//!         widthOfLengths bits). May be followed by padding bits up to N1.
//! N1..    First-order reference values: numberOfGroups @
//!         widthOfFirstOrderValues bits each.
//! N2..    Second-order packed values: per group `g`, `groupLength[g]`
//!         values at `groupWidth[g]` bits each (zero-width groups encode
//!         no second-order values — every point in the group equals the
//!         group's first-order ref).
//! ```
//!
//! Reconstruction (matching eccodes'
//! `DataG1SecondOrderGeneralExtendedPacking::unpack`):
//!
//! 1. Read `orderOfSPD + 1` SPD values at `widthOfSPD` bits each. The
//!    first `orderOfSPD` are **unsigned** (the seed values `u[0..k]`); the
//!    last one is **signed** sign-magnitude and is the **bias** added at
//!    every reconstruction step.
//! 2. Decode the second-order grid into `X[orderOfSPD..]`: for each group,
//!    if `groupWidth > 0` read `groupLength` packed values and add the
//!    group's first-order reference to each; if `groupWidth == 0` write
//!    `groupLength` copies of the first-order reference.
//! 3. Plant the seeds: `X[0..orderOfSPD] = SPD[0..orderOfSPD]`.
//! 4. Apply the inverse spatial differencing, with `bias` added at each step
//!    (see `fieldglass_core::spatial_differencing`). eccodes writes it with two or
//!    three running accumulators; the shared value form is the same function
//!    in wrapping arithmetic.
//! 5. Multiply by `2^E`, add `R`, divide by `10^D` to get final values.
//! 6. If a BMS bitmap is present, interleave `None` at masked positions.
//! 7. If boustrophedonicOrdering is set, reverse alternate stored runs (the
//!    run lengths are needed for this — eccodes uses `numberOfColumns` from the
//!    GDS, or `pl[j]` when the grid is reduced).

use fieldglass_core::error::counted;
use fieldglass_core::{
    FieldglassError, StoredRuns,
    bits::{BitReader, bits_to_bytes, sign_magnitude_to_i64},
    output_limits::{group_needs, section_can_fill},
    packing_groups::{expand_groups_into, read_group_widths},
    spatial_differencing::apply_spd_inverse,
};

use crate::bds::BdsHeader;

/// Decode a `grid_second_order_*` (general-extended second-order) BDS.
///
/// Limitations: assumes `secondOrderOfDifferentWidth = 1`, `matrixOfValues
/// = 0`, `secondaryBitmapPresent = 0`, `generalExtended2ordr = 1`. Variants
/// outside that envelope are routed back as
/// `FieldglassError::UnsupportedSection` from the caller.
pub(crate) fn decode(
    bds: &[u8],
    header: &BdsHeader,
    decimal_scale: i16,
    bitmap: Option<&[bool]>,
    expected_count: usize,
    runs: StoredRuns<'_>,
) -> Result<Vec<Option<f64>>, FieldglassError> {
    let ext = header.complex_extended.ok_or_else(|| {
        FieldglassError::Parse(
            "second-order decoder invoked without complex_extended (internal dispatch error)"
                .into(),
        )
    })?;

    let bds_len = header.section_len as usize;
    if bds.len() < bds_len {
        return Err(FieldglassError::Parse(format!(
            "BDS body shorter than declared section_len {bds_len}"
        )));
    }
    if bds_len < 25 {
        return Err(FieldglassError::Parse(format!(
            "BDS too short ({bds_len}) for second-order extended header"
        )));
    }

    // N1 and N2 are 1-indexed octet pointers per the WMO spec; convert to
    // 0-indexed byte offsets here so all downstream arithmetic stays in
    // Rust-native indexing.
    let n1_octet = ext.n1 as usize;
    let n2_octet = u16::from_be_bytes([bds[14], bds[15]]) as usize;
    if n1_octet == 0 || n2_octet == 0 {
        return Err(FieldglassError::Parse(format!(
            "BDS N1/N2 invalid: N1={n1_octet}, N2={n2_octet}"
        )));
    }
    let n1 = n1_octet - 1;
    let n2 = n2_octet - 1;
    let coded_num_groups = u16::from_be_bytes([bds[16], bds[17]]) as usize;
    let extra_values = bds[20] as usize;
    let width_of_widths = bds[21];
    let width_of_lengths = bds[22];

    // Each group covers ≥1 point, so num_groups can't legitimately exceed
    // expected_count — bounds the per-group alloc below.
    let num_groups = coded_num_groups
        .checked_add(65536usize.saturating_mul(extra_values))
        .ok_or_else(|| {
            FieldglassError::Parse(format!(
                "BDS num_groups overflows usize (coded={coded_num_groups}, extra={extra_values})"
            ))
        })?;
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
    if n2 < n1 {
        return Err(FieldglassError::Parse(format!(
            "BDS N1/N2 ordering invalid: N1={n1_octet}, N2={n2_octet}"
        )));
    }
    // `n2 == bds_len` is legitimate: a message whose groups are all
    // zero-width has no second-order packed values, so N2 (1-indexed) points
    // one past the last byte (`n2 = bds_len`). The resulting `&bds[n2..]`
    // slice is empty and only ever read for a non-zero-width group — and a
    // malformed message that claims `n2 == end` *and* has second-order values
    // hits the BitReader's exhaustion error below. Only `n2 > bds_len` is
    // out of bounds. Matches eccodes 2.34, which decodes such messages.
    if n2 > bds_len {
        return Err(FieldglassError::Parse(format!(
            "BDS N2={n2_octet} exceeds section_len={bds_len}"
        )));
    }

    let order_of_spd = ext.order_of_spd();
    if order_of_spd > 3 {
        return Err(FieldglassError::Parse(format!(
            "BDS reports orderOfSPD={order_of_spd} > 3"
        )));
    }

    // SPD, group-widths, and group-lengths are byte-aligned blocks of
    // ceil(count*width/8) bytes each (matches eccodes Spd/UnsignedBits).
    if width_of_widths > 32 {
        return Err(FieldglassError::packed_width(
            "BDS widthOfWidths",
            width_of_widths.into(),
        ));
    }
    if width_of_lengths > 32 {
        return Err(FieldglassError::packed_width(
            "BDS widthOfLengths",
            width_of_lengths.into(),
        ));
    }

    let mut byte_cursor: usize = 25;
    let mut spd_seeds: Vec<i64> = Vec::with_capacity(order_of_spd as usize);
    let mut bias: i64 = 0;
    if order_of_spd > 0 {
        if bds_len <= byte_cursor {
            return Err(FieldglassError::Parse(
                "BDS missing widthOfSPD octet despite orderOfSPD > 0".into(),
            ));
        }
        let width_of_spd = bds[byte_cursor];
        // Zero leaves the spatial-differencing values no bits, which is
        // damage; wider than 32 is a width this build does not read (#2155).
        if width_of_spd == 0 {
            return Err(FieldglassError::Parse(format!(
                "BDS declares orderOfSPD={order_of_spd} with widthOfSPD=0"
            )));
        }
        if width_of_spd > 32 {
            return Err(FieldglassError::packed_width(
                "BDS widthOfSPD",
                width_of_spd.into(),
            ));
        }
        byte_cursor += 1;
        let spd_count = order_of_spd as usize + 1;
        let spd_bytes = bits_to_bytes(spd_count, width_of_spd as usize).ok_or_else(|| {
            FieldglassError::Parse(format!(
                "BDS SPD byte length overflows ({spd_count}×{width_of_spd} bits)"
            ))
        })?;
        if bds_len < byte_cursor + spd_bytes {
            return Err(FieldglassError::Parse(
                "BDS too short for SPD section".into(),
            ));
        }
        let mut r = BitReader::new(&bds[byte_cursor..byte_cursor + spd_bytes]);
        for _ in 0..order_of_spd {
            spd_seeds.push(r.read_bits(width_of_spd)? as i64);
        }
        let raw_bias = r.read_bits(width_of_spd)?;
        bias = sign_magnitude_to_i64(raw_bias, width_of_spd);
        byte_cursor += spd_bytes;
    }

    check_groups(
        bds,
        &GroupBlocks {
            num_groups,
            width_of_widths,
            width_of_lengths,
            widths_at: byte_cursor,
            n1,
            n2,
            bds_len,
        },
        header.bits_per_value,
        usize::from(order_of_spd),
        super::present_count(bitmap, expected_count)?,
        expected_count,
    )?;

    let widths_bytes = bits_to_bytes(num_groups, width_of_widths as usize).ok_or_else(|| {
        FieldglassError::Parse(format!(
            "BDS groupWidths byte length overflows ({num_groups}×{width_of_widths} bits)"
        ))
    })?;
    if bds_len < byte_cursor + widths_bytes {
        return Err(FieldglassError::Parse(
            "BDS too short for groupWidths section".into(),
        ));
    }
    // Each stored width is checked whole before it is kept as a byte: cutting
    // it to a `u8` first, as this decoder once did, turned a `width_of_widths`
    // over 8 holding 256 into a zero-width group.
    let group_widths = read_group_widths(
        &mut BitReader::new(&bds[byte_cursor..byte_cursor + widths_bytes]),
        num_groups,
        width_of_widths,
    )?;
    byte_cursor += widths_bytes;

    let lengths_bytes = bits_to_bytes(num_groups, width_of_lengths as usize).ok_or_else(|| {
        FieldglassError::Parse(format!(
            "BDS groupLengths byte length overflows ({num_groups}×{width_of_lengths} bits)"
        ))
    })?;
    if bds_len < byte_cursor + lengths_bytes {
        return Err(FieldglassError::Parse(
            "BDS too short for groupLengths section".into(),
        ));
    }
    let mut group_lengths: Vec<u32> = Vec::with_capacity(num_groups);
    {
        let mut r = BitReader::new(&bds[byte_cursor..byte_cursor + lengths_bytes]);
        for start in (0..num_groups).step_by(fieldglass_core::cancel::STRIDE) {
            fieldglass_core::cancel::check()?;
            for _ in start
                ..start
                    .saturating_add(fieldglass_core::cancel::STRIDE)
                    .min(num_groups)
            {
                group_lengths.push(r.read_bits(width_of_lengths)?);
            }
        }
    }
    byte_cursor += lengths_bytes;
    // n1 comes from the wire; runtime check, not debug-only.
    if byte_cursor > n1 {
        return Err(FieldglassError::Parse(format!(
            "BDS groupLengths overflows N1 boundary (cursor={byte_cursor}, n1={n1})"
        )));
    }

    // First-order reference values start at byte N1, byte-aligned. Padding
    // between the group-descriptor stream and N1 is discarded silently.
    let width_of_first_order = header.bits_per_value;
    if width_of_first_order > 32 {
        return Err(FieldglassError::packed_width(
            "BDS widthOfFirstOrderValues",
            width_of_first_order.into(),
        ));
    }
    let mut fo_reader = BitReader::new(&bds[n1..]);
    let mut first_order: Vec<u32> = Vec::with_capacity(num_groups);
    for _ in 0..num_groups {
        first_order.push(fo_reader.read_bits(width_of_first_order)?);
    }

    let mut so_reader = BitReader::new(&bds[n2..]);

    // checked sum: each group_length is u32, up to 2^32-1.
    let mut total_second: usize = 0;
    for &gl in &group_lengths {
        total_second = total_second.checked_add(gl as usize).ok_or_else(|| {
            FieldglassError::Parse("BDS group_lengths sum overflows usize".into())
        })?;
    }
    let total_decoded = total_second
        .checked_add(order_of_spd as usize)
        .ok_or_else(|| FieldglassError::Parse("BDS total decoded count overflows usize".into()))?;
    if total_decoded > expected_count {
        return Err(FieldglassError::Parse(format!(
            "BDS group lengths sum {total_decoded} exceeds grid size {expected_count}"
        )));
    }
    // The SPD seeds first, then the second-order groups through the shared
    // group expansion, which appends exactly the sum of the group lengths
    // (proved), so `x` ends up `total_decoded` long.
    let mut x: Vec<i64> = Vec::with_capacity(total_decoded);
    x.extend_from_slice(&spd_seeds);
    expand_groups_into(
        &mut so_reader,
        &group_widths,
        &group_lengths,
        &first_order,
        &mut x,
    )?;

    apply_spd_inverse(&mut x, order_of_spd, bias)?;

    // Scale (R + u·2^E) / 10^D, undo boustrophedonic ordering, interleave the
    // bitmap — shared with the classic second-order decoders.
    super::finalize_second_order(x, header, decimal_scale, runs, bitmap, expected_count)
}

/// Where a general-extended BDS keeps its group blocks, for [`check_groups`].
struct GroupBlocks {
    num_groups: usize,
    width_of_widths: u8,
    width_of_lengths: u8,
    /// Byte offset of the group widths, just past the SPD block.
    widths_at: usize,
    /// Byte offset of the first-order values (`N1`, 0-indexed).
    n1: usize,
    /// Byte offset of the second-order values (`N2`, 0-indexed).
    n2: usize,
    /// The section length, already checked against the bytes present.
    bds_len: usize,
}

/// Refuse a general-extended BDS that cannot fill what its header states,
/// before the group tables or the output are allocated (#1001).
///
/// The width, length and first-order tables are read into vectors of
/// `numberOfGroups` entries, and a table whose field width is 0 takes no
/// bytes: a 25-byte section could state 16 Mi groups and have three tables
/// of them stored before anything was summed. This reads the width and
/// length blocks in place, storing nothing, and refuses the section unless
/// it holds all three blocks, the lengths plus the SPD seeds make the present
/// points, and the second-order values from `N2` hold every group's offsets.
/// The tables then hold no more entries than the grid has points, and every
/// point outside a zero-width group, which legitimately repeats its
/// first-order value, has its bits in the section. The blocks are always
/// checked; the pass over them only when the tables and output are more than
/// the section could fill (`output_limits::section_can_fill`), since otherwise its
/// size already holds them.
fn check_groups(
    bds: &[u8],
    blocks: &GroupBlocks,
    width_of_first_order: u8,
    order_of_spd: usize,
    present: usize,
    expected_count: usize,
) -> Result<(), FieldglassError> {
    let GroupBlocks {
        num_groups,
        width_of_widths,
        width_of_lengths,
        widths_at,
        n1,
        n2,
        bds_len,
    } = *blocks;
    if width_of_first_order > 32 {
        return Err(FieldglassError::packed_width(
            "BDS widthOfFirstOrderValues",
            width_of_first_order.into(),
        ));
    }
    let block = |bits: u8| bits_to_bytes(num_groups, usize::from(bits)).unwrap_or(usize::MAX);
    let lengths_at = widths_at.saturating_add(block(width_of_widths));
    let lengths_end = lengths_at.saturating_add(block(width_of_lengths));
    let first_order_end = n1.saturating_add(block(width_of_first_order));
    // The widths and lengths are held to the declared section length, as the
    // decoder's own checks hold them. The first-order and second-order values
    // are read from `bds[n1..]` and `bds[n2..]`, every byte the caller passed,
    // which can run past the declared end; they are held to that too, so no
    // message the decoder reads is refused here.
    if lengths_end > bds_len || first_order_end > bds.len() {
        return Err(FieldglassError::Parse(format!(
            "BDS of {bds_len} bytes is too short for the group widths, lengths and \
             first-order values of {}",
            counted(num_groups, "group")
        )));
    }

    // The three tables (`u8` widths, `u32` lengths and first-order values)
    // and the output; when the section could fill them, nothing more is
    // needed.
    let ahead = num_groups
        .saturating_mul(size_of::<u8>() + 2 * size_of::<u32>())
        .saturating_add(present.saturating_mul(size_of::<i64>()));
    if section_can_fill(ahead, bds_len) {
        return Ok(());
    }

    let mut widths = BitReader::new(&bds[widths_at..lengths_at]);
    let mut lengths = BitReader::new(&bds[lengths_at..lengths_end]);
    let needs = group_needs(num_groups, |g| {
        let width = widths.read_bits(width_of_widths)?;
        if width > 32 {
            return Err(FieldglassError::packed_width(
                &format!("second-order packing: group {g}"),
                width.into(),
            ));
        }
        Ok((
            u64::from(width),
            u64::from(lengths.read_bits(width_of_lengths)?),
        ))
    })?;
    let points = needs.points.saturating_add(order_of_spd as u64);
    if points > expected_count as u64 {
        return Err(FieldglassError::Parse(format!(
            "BDS group lengths sum {points} exceeds grid size {expected_count}"
        )));
    }
    if points != present as u64 {
        return Err(FieldglassError::Parse(format!(
            "BDS group lengths and SPD seeds make {} but {} {} present",
            counted(points, "value"),
            counted(present, "point"),
            if present == 1 { "is" } else { "are" }
        )));
    }
    // Every byte from `N2` the decoder's reader sees, `bds[n2..]`, not only
    // those before the declared section end.
    let held = (bds.len().saturating_sub(n2) as u64).saturating_mul(8);
    if needs.offset_bits > held {
        return Err(FieldglassError::Parse(format!(
            "BDS second-order values need {} but the section holds {held} from N2",
            counted(needs.offset_bits, "bit")
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bds::ComplexExtendedHeader;

    /// Build a minimal `grid_second_order_SPD1` BDS whose single group is
    /// zero-width, so there are no second-order packed values and N2
    /// (1-indexed) points exactly one past the last byte — i.e. `n2 ==
    /// bds_len`. This is the boundary the decoder used to reject (issue #91);
    /// eccodes 2.34 decodes it. Layout follows the module doc-comment and
    /// `data.grid_second_order_SPD1.def`:
    ///
    /// - orderOfSPD = 1, widthOfSPD = 8, seed = 0, bias = 0
    /// - one group, groupWidth = 0, groupLength = `count`, firstOrderValues = 1
    ///
    /// The order-1 inverse over the seed 0 followed by `count` copies of the
    /// reference 1 is a cumulative sum, yielding the ramp `0, 1, …, count`.
    fn zero_width_spd1_bds(count: u16, n2_octet: u16) -> (Vec<u8>, BdsHeader) {
        const N1_OCTET: u16 = 32; // first-order values start at byte 31
        const SECTION_LEN: usize = 32; // bytes 0..=31
        let mut bds = vec![0u8; SECTION_LEN];
        bds[14..16].copy_from_slice(&n2_octet.to_be_bytes()); // N2
        bds[16..18].copy_from_slice(&1u16.to_be_bytes()); // codedNumberOfGroups
        bds[20] = 0; // extraValues
        bds[21] = 8; // widthOfWidths
        bds[22] = 16; // widthOfLengths
        bds[25] = 8; // widthOfSPD
        bds[26] = 0; // SPD seed (unsigned)
        bds[27] = 0; // SPD bias (sign-magnitude)
        bds[28] = 0; // groupWidths[0] = 0  → zero-width group
        bds[29..31].copy_from_slice(&count.to_be_bytes()); // groupLengths[0]
        bds[31] = 1; // firstOrderValues[0] = 1

        let header = BdsHeader {
            section_len: SECTION_LEN as u32,
            is_spherical_harmonic: false,
            is_complex_packing: true,
            is_integer_data: false,
            has_extra_flags: true,
            unused_trailing_bits: 0,
            binary_scale_factor: 0,
            reference_value: 0.0,
            bits_per_value: 8, // widthOfFirstOrderValues
            spherical_extended: None,
            complex_extended: Some(ComplexExtendedHeader {
                n1: N1_OCTET,
                // secondOrderOfDifferentWidth | generalExtended2ordr | SPD order 1
                extended_flag: 0x10 | 0x08 | 0x01,
            }),
        };
        (bds, header)
    }

    #[test]
    fn decodes_all_zero_width_group_with_n2_at_section_end() {
        // Regression for #91: n2 == bds_len must be accepted, not rejected.
        let count = 7u16;
        let expected_count = count as usize + 1; // + orderOfSPD seed
        let (bds, header) = zero_width_spd1_bds(count, 33); // N2 = section_len + 1
        let out = decode(
            &bds,
            &header,
            0,
            None,
            expected_count,
            StoredRuns::Uniform(expected_count),
        )
        .expect("all-zero-width second-order BDS should decode");
        let present: Vec<f64> = out.into_iter().map(|v| v.expect("no missing")).collect();
        let want: Vec<f64> = (0..=count).map(f64::from).collect();
        assert_eq!(present, want);
    }

    /// A stored group width wider than a byte is kept whole. It used to be cut
    /// to a `u8`, so a `widthOfWidths` of 16 holding 256 decoded as a zero-width
    /// group: the plausible ramp below, from a malformed section. It is now an
    /// error, as any width over 32 is.
    #[test]
    fn a_stored_group_width_of_256_is_an_error_not_a_zero_width_group() {
        const SECTION_LEN: usize = 33;
        let (mut bds, mut header) = zero_width_spd1_bds(7, 34);
        bds.resize(SECTION_LEN, 0);
        bds[21] = 16; // widthOfWidths
        bds[28..30].copy_from_slice(&256u16.to_be_bytes()); // groupWidths[0]
        bds[30..32].copy_from_slice(&7u16.to_be_bytes()); // groupLengths[0]
        bds[32] = 1; // firstOrderValues[0]
        header.section_len = SECTION_LEN as u32;
        header.complex_extended.as_mut().unwrap().n1 = 33;

        let err = decode(&bds, &header, 0, None, 8, StoredRuns::Uniform(8))
            .expect_err("a group width of 256 must not wrap to 0");
        assert!(
            matches!(&err, FieldglassError::Parse(m) if m.contains("group 0 of 256 bits is wider than 64")),
            "{err:?}"
        );

        // The same section with the width in range still decodes.
        bds[28..30].copy_from_slice(&0u16.to_be_bytes());
        let out = decode(&bds, &header, 0, None, 8, StoredRuns::Uniform(8))
            .expect("a zero-width group decodes");
        assert_eq!(out.len(), 8);
    }

    /// The decoder reads second-order values from `bds[n2..]`, every byte it
    /// is handed, which can run past the declared section length. The check
    /// ahead of the allocations (#1001) counts the same bytes, so a section
    /// whose values sit past its declared end decodes as before rather than
    /// being newly refused. The group is large enough beside the 32-byte
    /// section that the check's full pass runs.
    #[test]
    fn values_past_the_declared_section_end_are_counted_as_the_decoder_reads_them() {
        let count = 60_000u16;
        let expected_count = usize::from(count) + 1; // + orderOfSPD seed
        let (mut bds, header) = zero_width_spd1_bds(count, 33); // N2 at the declared end
        bds[28] = 8; // groupWidths[0]: one 8-bit residual per point
        bds.extend(std::iter::repeat_n(0, usize::from(count))); // past section_len
        let out = decode(
            &bds,
            &header,
            0,
            None,
            expected_count,
            StoredRuns::Uniform(expected_count),
        )
        .expect("residuals past the declared end are read, as before");
        let present: Vec<f64> = out.into_iter().map(|v| v.expect("no missing")).collect();
        let want: Vec<f64> = (0..=count).map(f64::from).collect();
        assert_eq!(present, want);
    }

    /// The check ahead of the allocations refuses a group wider than 32
    /// bits as the decoder does (#2155): 33 to 64 bits is a width this build
    /// does not read, wider is damage. The group is large beside the section,
    /// so the check's full pass runs; without its own width check it would
    /// count the group's bits and call the section short instead.
    #[test]
    fn a_wide_group_is_refused_by_its_width_ahead_of_the_allocations() {
        let count = 60_000u16;
        let expected_count = usize::from(count) + 1;
        for (width, unsupported) in [(40u8, true), (65, false)] {
            let (mut bds, header) = zero_width_spd1_bds(count, 33);
            bds[28] = width; // groupWidths[0]
            let err = decode(
                &bds,
                &header,
                0,
                None,
                expected_count,
                StoredRuns::Uniform(expected_count),
            )
            .expect_err("refused");
            assert!(
                err.to_string()
                    .contains(&format!("group 0 of {width} bits")),
                "{err}"
            );
            assert_eq!(
                matches!(err, FieldglassError::UnsupportedSection(_)),
                unsupported,
                "{width} bits: {err:?}"
            );
        }
    }

    #[test]
    fn rejects_n2_past_section_end() {
        // The relaxed guard must still catch a genuinely out-of-bounds N2.
        let count = 7u16;
        let (bds, header) = zero_width_spd1_bds(count, 34); // N2 = section_len + 2
        let err = decode(
            &bds,
            &header,
            0,
            None,
            count as usize + 1,
            StoredRuns::Uniform(count as usize + 1),
        )
        .expect_err("N2 beyond section end must be rejected");
        match err {
            FieldglassError::Parse(msg) => assert!(msg.contains("N2=34"), "msg = {msg:?}"),
            other => panic!("expected Parse error, got {other:?}"),
        }
    }
}

//! GRIB2 matrix-of-values decode — template 5.1 with `matrixBitmapsPresent = 1`.
//!
//! An `NR × NC` matrix at every grid point, delimited by secondary bitmaps.
//! Stock eccodes cannot handle this variant — it divides by zero and crashes
//! on the WMO secondary-bitmap sizing — so, following the same GRIBEX
//! interpretation the GRIB1 `grid_simple_matrix` decoder uses, §7 is laid out
//! as `[N·datum secondary bits, byte-aligned][simple-packed coded values]`,
//! where `N` is the count of present grid points (from the §6 primary bitmap)
//! and `datum = NR·NC`. Each set secondary bit consumes one packed value; the
//! reshape into the flattened `expected_count · datum` field is the shared
//! [`fieldglass_core::matrix::expand_matrix`], the same code GRIB1 uses.
//!
//! Not one value per grid point, so this has its own entry point
//! (`Grib2Reader::decode_matrix_message`) and the scalar `decode_message_values`
//! path rejects it — mirroring the GRIB1 matrix path.

use crate::drs::{MatrixSimplePackingTemplate, packing_scaling};
use fieldglass_core::FieldglassError;
use fieldglass_core::bitmap::{count_present, unpack_bitmap};
use fieldglass_core::error::counted;
use fieldglass_core::unpacking::unpack_simple;

/// Decode the §7 payload of a template-5.1 `matrixBitmapsPresent = 1` message
/// into the flattened `expected_count · (NR·NC)` matrix field. `bitmap` is the
/// decoded §6 primary bitmap (present grid points), or `None` when every point
/// is present.
pub(crate) fn decode_matrix_of_values(
    ds_payload: &[u8],
    t: &MatrixSimplePackingTemplate,
    bitmap: Option<&[bool]>,
    expected_count: usize,
) -> Result<Vec<Option<f64>>, FieldglassError> {
    // Match the GRIB1 true-matrix decoder: the two editions must decode the
    // same input domain identically, and check it in the same order: bits per
    // value, then NR·NC, then the bitmap (#846). Zero bits is a constant
    // field, read below as every simple packing reads it (#2155).
    if t.bits_per_value > 32 {
        return Err(FieldglassError::packed_width(
            "grid_simple_matrix bits_per_value",
            t.bits_per_value.into(),
        ));
    }
    let datum = (t.nr as usize)
        .checked_mul(t.nc as usize)
        .filter(|d| *d > 0)
        .ok_or_else(|| {
            FieldglassError::Parse(format!(
                "grid_simple_matrix datum size NR×NC = {}×{} is zero or overflows",
                t.nr, t.nc
            ))
        })?;
    // A public entry point, so the bitmap is a caller's as much as the file's:
    // one bit per grid point, or a parse error with the wording every other
    // decoder in both editions uses, at the step GRIB1's matrix decoder checks
    // it (#824). It was a `debug_assert!`, a panic in a debug build.
    if let Some(b) = bitmap
        && b.len() != expected_count
    {
        return Err(FieldglassError::Parse(format!(
            "bitmap length {} != grid-point count {expected_count}",
            b.len()
        ))
        .citing(&crate::rules::BITMAP_LENGTH));
    }
    // Present grid points drive the secondary-bitmap length. Counted in
    // `u64`, so a 32-bit build counts it as a 64-bit one does, and checked
    // against §7 before the cap: bitmaps §7 can't hold are damage at any size.
    let present = match bitmap {
        Some(b) => count_present(b),
        None => expected_count,
    };
    let sec_count = (present as u64).saturating_mul(datum as u64);
    let sec_bytes = sec_count.div_ceil(8);
    if (ds_payload.len() as u64) < sec_bytes {
        return Err(FieldglassError::Parse(format!(
            "grid_simple_matrix secondary bitmaps ({counted_a}) overrun the {}-byte §7",
            ds_payload.len(),
            counted_a = counted(sec_bytes, "byte")
        ))
        .citing(&crate::rules::DATA_VALUES));
    }
    // The flattened output has `expected_count · datum` cells (a `None` even for
    // masked cells / absent points), and `NR`/`NC` are file-declared `u16`s: a
    // §6 bitmap could leave `present` tiny while `datum` is huge. Bound it now,
    // before the secondary bitmaps are unpacked, by the rule `expand_matrix`
    // applies again before it allocates — the same step GRIB1 checks it at.
    // Past it, a §7 too short for what §5 states is damage at any size, found
    // first (#2572), as the grid-point cap finds it (#2556).
    if let Err(limit) = fieldglass_core::matrix::matrix_cell_count(expected_count, datum) {
        coded_values_fit(ds_payload.len() as u64 - sec_bytes, sec_count, t)?;
        return Err(limit.citing(&crate::rules::MATRIX_CELL_LIMIT));
    }
    // Under the cap, so both fit.
    let (sec_count, sec_bytes) = (sec_count as usize, sec_bytes as usize);

    // Secondary bitmaps: N·datum bits, then the coded values start byte-aligned.
    let secondary = unpack_bitmap(&ds_payload[..sec_bytes], sec_count).ok_or_else(|| {
        FieldglassError::Parse(format!(
            "grid_simple_matrix secondary bitmaps: {} {} fewer than {}",
            counted(sec_bytes, "byte"),
            if sec_bytes == 1 { "holds" } else { "hold" },
            counted(sec_count, "bit")
        ))
        .citing(&crate::rules::DATA_VALUES)
    })?;
    let coded_count = count_present(&secondary);
    // §5.1 declares numberOfCodedValues — the §7 packed count. It must equal the
    // set-bit total, or the header and the secondary bitmaps disagree. (GRIB1
    // makes the analogous cross-check of its redundant present-point count.)
    if t.number_of_coded_values as usize != coded_count {
        return Err(FieldglassError::Parse(format!(
            "grid_simple_matrix declares numberOfCodedValues={} but the secondary bitmaps set \
             {}",
            t.number_of_coded_values,
            counted(coded_count, "cell")
        ))
        .citing(&crate::rules::DATA_VALUES));
    }

    // One simple-packed value per set secondary bit: `(R + X·2^E)·10^-D`.
    let coded_bytes = &ds_payload[sec_bytes..];
    let scaling = packing_scaling(
        t.reference_value,
        t.binary_scale_factor,
        t.decimal_scale_factor,
    );
    let available_bits = coded_bytes.len().saturating_mul(8);
    let required_bits = coded_count.saturating_mul(t.bits_per_value as usize);
    if required_bits > available_bits {
        return Err(FieldglassError::Parse(format!(
            "grid_simple_matrix needs {} but §7 holds only {available_bits}",
            counted(required_bits, "coded bit")
        ))
        .citing(&crate::rules::DATA_VALUES));
    }
    // Zero bits: every coded value is `R·10^-D`, as in simple packing.
    let coded = if t.bits_per_value == 0 {
        vec![scaling.constant(); coded_count]
    } else {
        unpack_simple(coded_bytes, t.bits_per_value, &scaling, coded_count)?
    };

    fieldglass_core::matrix::expand_matrix(&secondary, coded, bitmap, expected_count, datum)
}

/// Refuses as damage a §7 whose `coded_bytes` after the secondary bitmaps
/// of `sec_count` bits can't hold the values §5 states: more values than the
/// bitmaps have bits, or too few bytes for each at its width. Checked from
/// §5 alone, for a matrix past the cell cap, whose bitmaps are not unpacked.
/// Under the cap, the decode checks the values against the bits the bitmaps
/// set.
fn coded_values_fit(
    coded_bytes: u64,
    sec_count: u64,
    t: &MatrixSimplePackingTemplate,
) -> Result<(), FieldglassError> {
    let stated = u64::from(t.number_of_coded_values);
    if stated > sec_count {
        return Err(FieldglassError::Parse(format!(
            "grid_simple_matrix declares numberOfCodedValues={stated} but the secondary \
             bitmaps hold only {}",
            counted(sec_count, "bit")
        ))
        .citing(&crate::rules::DATA_VALUES));
    }
    let available_bits = coded_bytes.saturating_mul(8);
    let required_bits = stated * u64::from(t.bits_per_value);
    if required_bits > available_bits {
        return Err(FieldglassError::Parse(format!(
            "grid_simple_matrix needs {} but §7 holds only {available_bits}",
            counted(required_bits, "coded bit")
        ))
        .citing(&crate::rules::DATA_VALUES));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[allow(clippy::too_many_arguments)]
    fn template(
        nr: u16,
        nc: u16,
        r: f32,
        e: i16,
        d: i16,
        bits: u8,
        coded: u32,
    ) -> MatrixSimplePackingTemplate {
        MatrixSimplePackingTemplate {
            reference_value: r,
            binary_scale_factor: e,
            decimal_scale_factor: d,
            bits_per_value: bits,
            original_field_type: Some(0),
            matrix_bitmaps_present: 1,
            number_of_coded_values: coded,
            nr,
            nc,
            first_dim_coordinate_definition: 0,
            second_dim_coordinate_definition: 0,
            first_dim_physical_significance: 0,
            second_dim_physical_significance: 0,
            coefficients_first: vec![],
            coefficients_second: vec![],
        }
    }

    /// Build a §7 payload: `secondary` bits (byte-aligned), then each set bit's
    /// value packed at `bits` MSB-first (values as raw scaled integers X).
    fn ds_payload(secondary: &[bool], coded_x: &[u32], bits: u8) -> Vec<u8> {
        let mut out = vec![0u8; secondary.len().div_ceil(8)];
        for (i, &b) in secondary.iter().enumerate() {
            if b {
                out[i / 8] |= 0x80 >> (i % 8);
            }
        }
        let base = out.len();
        out.resize(base + (coded_x.len() * bits as usize).div_ceil(8), 0);
        let mut bit = base * 8;
        for &x in coded_x {
            for k in (0..bits).rev() {
                if (x >> k) & 1 != 0 {
                    out[bit / 8] |= 0x80 >> (bit % 8);
                }
                bit += 1;
            }
        }
        out
    }

    #[test]
    fn all_present_matrix_reshapes_in_order() {
        // 2 grid points, NR=1×NC=2 (datum 2), every cell present, R=0/E=0/D=0,
        // 8-bit. Coded X = [10,20,30,40] → value == X.
        let t = template(1, 2, 0.0, 0, 0, 8, 4);
        let ds = ds_payload(&[true; 4], &[10, 20, 30, 40], 8);
        let out = decode_matrix_of_values(&ds, &t, None, 2).unwrap();
        assert_eq!(out, vec![Some(10.0), Some(20.0), Some(30.0), Some(40.0)]);
    }

    #[test]
    fn masked_cells_and_absent_point() {
        // 3 points, datum 2. Primary bitmap: point 1 absent. Secondary for the 2
        // present points: [1,0] then [1,1]. Coded X = [100,200,300].
        let t = template(2, 1, 0.0, 0, 0, 12, 3);
        let ds = ds_payload(&[true, false, true, true], &[100, 200, 300], 12);
        let primary = [true, false, true];
        let out = decode_matrix_of_values(&ds, &t, Some(&primary), 3).unwrap();
        assert_eq!(
            out,
            vec![Some(100.0), None, None, None, Some(200.0), Some(300.0)]
        );
    }

    #[test]
    fn reference_and_scale_applied() {
        // R=10, E=1, D=1 → value = (10 + X·2)·10^-1. X=5 → 2.0.
        let t = template(1, 1, 10.0, 1, 1, 8, 1);
        let ds = ds_payload(&[true], &[5], 8);
        let out = decode_matrix_of_values(&ds, &t, None, 1).unwrap();
        assert!((out[0].unwrap() - 2.0).abs() < 1e-9);
    }

    #[test]
    fn zero_bits_is_a_constant_field() {
        // As in every simple packing, and as GRIB1 reads it (#2155): each set
        // cell is R·10^-D, here 7 with D = 1, and a cleared one is missing.
        // E = 2000 makes 2^E infinite, so reading a 0-bit X and scaling it
        // would give 0·∞, NaN: the constant is R·10^-D alone.
        let t = template(1, 3, 70.0, 2000, 1, 0, 2);
        let ds = ds_payload(&[true, false, true], &[], 0);
        let out = decode_matrix_of_values(&ds, &t, None, 1).unwrap();
        assert_eq!(out, [Some(7.0), None, Some(7.0)]);
    }

    #[test]
    fn widths_from_33_to_64_are_unsupported_and_wider_ones_are_damage() {
        for (bits, unsupported) in [(33u8, true), (64, true), (65, false)] {
            let t = template(1, 2, 0.0, 0, 0, bits, 2);
            let err = decode_matrix_of_values(&[0u8; 64], &t, None, 1).unwrap_err();
            assert_eq!(
                matches!(err, FieldglassError::UnsupportedSection(_)),
                unsupported,
                "{bits} bits: {err:?}"
            );
            assert_eq!(
                matches!(err.kind(), FieldglassError::Parse(_)),
                !unsupported,
                "{bits} bits: {err:?}"
            );
        }
    }

    #[test]
    fn rejects_coded_count_mismatch() {
        // numberOfCodedValues disagrees with the set-bit total.
        let t = template(1, 2, 0.0, 0, 0, 8, 99);
        let ds = ds_payload(&[true; 4], &[10, 20, 30, 40], 8);
        let err = decode_matrix_of_values(&ds, &t, None, 2).unwrap_err();
        assert!(
            format!("{err:?}").contains("numberOfCodedValues"),
            "got {err:?}"
        );
    }

    #[test]
    fn rejects_short_coded_stream() {
        // 4 set cells but only 2 coded values' worth of bytes.
        let t = template(1, 2, 0.0, 0, 0, 8, 4);
        let mut ds = ds_payload(&[true; 4], &[1, 2, 3, 4], 8);
        ds.truncate(ds.len() - 2); // drop 2 coded bytes
        assert!(decode_matrix_of_values(&ds, &t, None, 2).is_err());
    }

    #[test]
    fn rejects_zero_datum() {
        let t = template(0, 2, 0.0, 0, 0, 8, 0);
        assert!(decode_matrix_of_values(&[0u8; 8], &t, None, 2).is_err());
    }

    /// NR = 0 with 33 bits per value breaks two rules, and both editions report
    /// the same one: bits per value is checked first, then NR·NC (#846). The
    /// GRIB1 half is `tests/decode_matrix.rs` in `fieldglass-grib1`.
    #[test]
    fn checks_bits_per_value_before_the_datum_as_grib1_does() {
        let both = template(0, 2, 0.0, 0, 0, 33, 0);
        let err = decode_matrix_of_values(&[0u8; 8], &both, None, 2).unwrap_err();
        assert_eq!(
            err.to_string(),
            FieldglassError::UnsupportedSection(
                "grid_simple_matrix bits_per_value of 33 bits is wider than the 32 bits \
                 Fieldglass reads"
                    .into()
            )
            .to_string()
        );
        for bits in [0, 8] {
            let datum_only = template(0, 2, 0.0, 0, 0, bits, 0);
            let err = decode_matrix_of_values(&[0u8; 8], &datum_only, None, 2).unwrap_err();
            assert!(
                err.to_string().contains("datum size NR×NC = 0×2"),
                "{bits} bits: {err}"
            );
        }
    }

    /// A bitmap that is not one bit per grid point is a parse error with the
    /// wording every other decoder in both editions uses (#824). It used to be
    /// a `debug_assert!`: a panic in a debug build, and in a release build a
    /// secondary-bitmap count sized from the wrong bitmap.
    #[test]
    fn a_bitmap_that_is_not_one_bit_per_point_is_refused() {
        let t = template(1, 2, 0.0, 0, 0, 8, 0);
        for len in [1, 3] {
            let bitmap = vec![true; len];
            let err = decode_matrix_of_values(&[0u8; 8], &t, Some(&bitmap), 2).unwrap_err();
            assert!(
                matches!(err.kind(), FieldglassError::Parse(m)
                    if *m == format!("bitmap length {len} != grid-point count 2")),
                "got {err:?}"
            );
        }
    }

    /// The bitmap is checked where GRIB1 checks it, before the cell cap, so a
    /// wrong-length bitmap on an oversized matrix names the bitmap in both
    /// editions.
    #[test]
    fn a_wrong_length_bitmap_is_named_before_the_cell_cap() {
        let t = template(u16::MAX, u16::MAX, 0.0, 0, 0, 8, 0);
        let err = decode_matrix_of_values(&[0u8; 8], &t, Some(&[true; 3]), 2).unwrap_err();
        assert!(
            matches!(err.kind(), FieldglassError::Parse(m)
                if m == "bitmap length 3 != grid-point count 2"),
            "got {err:?}"
        );
    }

    /// The rule a refusal cites, and whether it is damage (`Parse`) rather
    /// than a limit of this reader.
    fn refusal(err: &FieldglassError) -> (Option<&'static str>, bool) {
        (
            err.rule().map(fieldglass_core::Rule::id),
            matches!(err.kind(), FieldglassError::Parse(_)),
        )
    }

    /// `points` grid points, the first `present` of them present, each with
    /// an `nr` × `nc` matrix, §5 stating `coded` values of `bits` bits, and
    /// §7 holding the secondary bitmaps, every bit clear, then `extra`
    /// bytes. A secondary bitmap of `short` bytes fewer. With `present`
    /// [`NO_BITMAP`], no §6 bit map applies and every point is present.
    #[allow(clippy::too_many_arguments)]
    fn matrix(
        points: usize,
        present: usize,
        (nr, nc): (u16, u16),
        coded: u32,
        bits: u8,
        short: usize,
        extra: usize,
    ) -> Result<Vec<Option<f64>>, FieldglassError> {
        let t = template(nr, nc, 0.0, 0, 0, bits, coded);
        let (bitmap, present) = if present == NO_BITMAP {
            (None, points)
        } else {
            let mut bitmap = vec![false; points];
            bitmap[..present].fill(true);
            (Some(bitmap), present)
        };
        let sec_bytes = (present * usize::from(nr) * usize::from(nc)).div_ceil(8);
        let ds = vec![0u8; sec_bytes - short + extra];
        decode_matrix_of_values(&ds, &t, bitmap.as_deref(), points)
    }

    /// For [`matrix`]: no §6 bit map, every point present.
    const NO_BITMAP: usize = usize::MAX;

    /// Past the cell cap, the bit-map-free path counts every point present
    /// (#2572): 300 points of 512 x 512 need 9,830,400 bytes of secondary
    /// bitmaps, and a byte fewer is damage. A count of bits that is no
    /// whole number of bytes still needs its last byte: 265 points of
    /// 157 x 1,613, one of them present, take 253,241 bits, 31,656 bytes,
    /// and 31,655 is damage.
    #[test]
    fn a_matrix_past_the_cap_with_no_bit_map_is_checked_for_its_bitmaps() {
        const LIMIT: (Option<&str>, bool) = (Some("fieldglass.grib2.matrix-cell-limit"), false);
        const SHORT: (Option<&str>, bool) = (Some("grib2.data.values"), true);
        for (case, got, want) in [
            (
                "no bit map, held",
                matrix(300, NO_BITMAP, (512, 512), 0, 8, 0, 0),
                LIMIT,
            ),
            (
                "no bit map, short",
                matrix(300, NO_BITMAP, (512, 512), 0, 8, 1, 0),
                SHORT,
            ),
            (
                "odd bits, held",
                matrix(265, 1, (157, 1613), 0, 8, 0, 0),
                LIMIT,
            ),
            (
                "odd bits, short",
                matrix(265, 1, (157, 1613), 0, 8, 1, 0),
                SHORT,
            ),
        ] {
            let err = got.unwrap_err();
            assert_eq!(refusal(&err), want, "{case}: {err:?}");
        }
    }

    /// A matrix past the cell cap whose sections hold what they state is
    /// the reader's limit, citing its rule, and refused before anything is
    /// sized by its cells (#802): NR·NC = 65535² on 1,000 points, every one
    /// absent, would be about 4 TB. A §7 too short for what the sections
    /// state is damage at any size, found first (#2572).
    #[test]
    fn a_matrix_past_the_cell_cap_is_a_limit_unless_its_sections_are_short() {
        const LIMIT: Option<&str> = Some("fieldglass.grib2.matrix-cell-limit");
        const VALUES: Option<&str> = Some("grib2.data.values");
        let huge = (u16::MAX, u16::MAX);
        let err = matrix(1_000, 0, huge, 0, 8, 0, 0).unwrap_err();
        assert_eq!(refusal(&err), (LIMIT, false), "{err:?}");
        assert!(
            matches!(err.kind(), FieldglassError::UnsupportedSection(m)
                if m.contains("1000 grid points of 4294836225 cells (NR·NC) each")
                    && m.contains("The file may be fine, or it may be damaged.")),
            "{err:?}"
        );
        // 300 points of 512 × 512 is past the cap; one present point's
        // secondary bitmap is 32,768 bytes.
        let big = (512, 512);
        let past = |coded, bits, short, extra| matrix(300, 1, big, coded, bits, short, extra);
        for (case, got, want, words) in [
            (
                "secondary bitmaps a byte short",
                past(0, 8, 1, 0),
                (VALUES, true),
                "secondary bitmaps (32768 bytes) overrun the 32767-byte §7",
            ),
            (
                "secondary bitmaps exactly held",
                past(0, 8, 0, 0),
                (LIMIT, false),
                "300 grid points of 262144 cells",
            ),
            (
                "more coded values than secondary bits",
                past(262_145, 0, 0, 0),
                (VALUES, true),
                "declares numberOfCodedValues=262145 but the secondary bitmaps hold only \
                 262144 bits",
            ),
            (
                "as many coded values as secondary bits",
                past(262_144, 0, 0, 0),
                (LIMIT, false),
                "300 grid points of 262144 cells",
            ),
            (
                "coded values a bit short",
                past(2, 4, 0, 0),
                (VALUES, true),
                "needs 8 coded bits but §7 holds only 0",
            ),
            (
                "coded values exactly held",
                past(2, 4, 0, 1),
                (LIMIT, false),
                "300 grid points of 262144 cells",
            ),
        ] {
            let err = got.unwrap_err();
            assert_eq!(refusal(&err), want, "{case}: {err:?}");
            assert!(err.to_string().contains(words), "{case}: {err}");
        }
        // With no point present, no coded value fits.
        let err = matrix(1_000, 0, huge, 1, 8, 0, 0).unwrap_err();
        assert_eq!(refusal(&err), (VALUES, true), "{err:?}");
    }

    /// The cell cap is inclusive. 256 points of 512 × 512 are exactly
    /// 67,108,864 cells and pass it: §5 states one coded value where the
    /// secondary bitmaps set none, which the decode past the cap finds. 265
    /// points of 157 × 1,613 are one cell more, refused as the limit before
    /// the bitmaps are read. Neither allocates the cells.
    #[test]
    fn the_matrix_cell_cap_is_inclusive() {
        let err = matrix(256, 1, (512, 512), 1, 0, 0, 0).unwrap_err();
        assert_eq!(refusal(&err), (Some("grib2.data.values"), true), "{err:?}");
        assert!(
            err.to_string()
                .contains("declares numberOfCodedValues=1 but the secondary bitmaps set 0 cells"),
            "{err}"
        );
        let err = matrix(265, 1, (157, 1613), 1, 0, 0, 0).unwrap_err();
        assert_eq!(
            refusal(&err),
            (Some("fieldglass.grib2.matrix-cell-limit"), false),
            "{err:?}"
        );
        assert!(err.to_string().contains("is 67108865 cells"), "{err}");
    }
}

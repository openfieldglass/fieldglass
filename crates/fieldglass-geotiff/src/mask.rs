//! Reading a mask IFD (#1980): which cells of a region its samples leave
//! valid, as GDAL reads an internal mask band.
//!
//! A mask IFD is what [`Image::mask`](crate::Image::mask) names: one sample
//! per pixel, or as many as its image, of at most 8 bits. GDAL writes one
//! bit, `PhotometricInterpretation` 4, compressed as the image is. A cell is
//! valid where its sample is not 0, as GDAL's mask band reads it (0 is
//! masked, anything else 255). Samples of any depth from 1 to 8 bits are
//! read as libtiff packs them, most significant bit first, a sample running
//! on into the next byte where it must; a mask stored with `FillOrder` 2
//! has each byte's bits reversed before it is decompressed.
//!
//! This is crate-private: what the array source needs from a mask, not a
//! decode surface of its own.

use fieldglass_core::error::counted;
use std::ops::Range;

use fieldglass_core::array::{ArrayError, MAX_PLANNED_CHUNKS};
use fieldglass_core::bytes::read_exact;
use fieldglass_core::{ByteRange, ByteSource, FieldglassError};

use crate::codec::{self, Codec};
use crate::decode::MAX_BLOCK_BYTES;
use crate::{Block, BlockLayout, Ifd};

fn unsupported(message: String) -> FieldglassError {
    FieldglassError::UnsupportedSection(format!("TIFF: mask: {message}"))
}

fn malformed(message: String) -> FieldglassError {
    FieldglassError::Parse(format!("TIFF: mask: {message}"))
}

/// Whether each cell of `rows` × `columns` is valid under `mask`, row by
/// row: `true` where the sample is not 0.
///
/// `sample` is the image sample the mask is read for: a mask of one sample
/// serves every sample, and one of as many samples as its image gives
/// sample `n` the mask's sample `n`, as GDAL gives band `n` the mask band
/// `n`.
///
/// A block the file never wrote reads as 0, masked: GDAL fills an unwritten
/// block of a band without no-data with 0, and an all-masked block is the
/// one a sparse writer leaves out.
///
/// # Errors
///
/// [`FieldglassError::UnsupportedSection`] for a mask this does not read (a
/// compression this build does not decode, or a predictor on samples under
/// 8 bits), [`FieldglassError::Parse`] for one that is damaged or ends
/// short, and [`ArrayError::RegionTooLarge`] for a region that touches more
/// than [`MAX_PLANNED_CHUNKS`] of its blocks; each located at the mask's
/// IFD. Whatever `source` returns.
pub(crate) fn valid_cells<S: ByteSource + ?Sized>(
    mask: &Ifd,
    source: &S,
    sample: u64,
    rows: &Range<u64>,
    columns: &Range<u64>,
) -> Result<Vec<bool>, FieldglassError> {
    read(mask, source, sample, rows, columns).map_err(|e| mask.locate(e))
}

/// What a read of the mask needs, checked before any block is.
struct Plan {
    bits: u64,
    samples: u64,
    planar: bool,
    codec: Codec,
    predictor: u16,
    reverse_bits: bool,
    block_rows: u64,
    block_columns: u64,
    tiled: bool,
    /// Bytes in one row of a block.
    row_bytes: u64,
    /// Bytes in a whole block.
    full: u64,
}

/// Why no read of `mask` can succeed, or `None` when one can: what
/// [`valid_cells`] refuses before it reads a block, located at the mask's
/// IFD. The array source lists an image whose mask this refuses as
/// undecodable, so the image is not shown as drawable while every
/// physical read of it fails.
pub(crate) fn refusal(mask: &Ifd) -> Option<FieldglassError> {
    plan(mask).err().map(|e| mask.locate(e))
}

fn plan(mask: &Ifd) -> Result<Plan, FieldglassError> {
    let bits = u64::from(mask.bits_per_sample().first().copied().unwrap_or(1));
    if !(1..=8).contains(&bits) {
        return Err(unsupported(format!(
            "samples of {} are not read",
            counted(bits, "bit")
        )));
    }
    let samples = u64::from(mask.samples_per_pixel()).max(1);
    let planar = mask.planar_configuration() == 2 && samples > 1;
    let codec = Codec::from_code(mask.compression())
        .ok_or_else(|| crate::decode::unsupported_compression(mask.compression()))?;
    // libtiff differences only 8-, 16-, 32- and 64-bit samples, and a mask
    // is at most 8 bits.
    let predictor = mask.predictor();
    match predictor {
        1 => {}
        2 if bits == 8 => {}
        p => {
            return Err(unsupported(format!(
                "predictor {p} on {bits}-bit samples is not read"
            )));
        }
    }
    let (block_rows, block_columns, tiled) = match mask.blocks().layout() {
        BlockLayout::Strips { rows_per_strip } => (rows_per_strip, mask.width(), false),
        BlockLayout::Tiles { width, length } => (length, width, true),
    };
    if block_rows == 0 || block_columns == 0 {
        return Err(malformed("a block has no rows or no columns".to_owned()));
    }
    let per_pixel = if planar { 1 } else { samples };
    let too_large = || unsupported(format!("a block is larger than {MAX_BLOCK_BYTES} bytes"));
    // Each row of a block starts on a byte (TIFF 6.0, section 6).
    let row_bytes = block_columns
        .checked_mul(per_pixel * bits)
        .map(|b| b.div_ceil(8))
        .ok_or_else(too_large)?;
    let full = row_bytes
        .checked_mul(block_rows)
        .filter(|&n| n <= MAX_BLOCK_BYTES)
        .ok_or_else(too_large)?;
    // Without `codecs` only uncompressed blocks decode.
    #[cfg(not(feature = "codecs"))]
    if codec != Codec::None {
        return Err(codec::needs_codecs(codec));
    }
    Ok(Plan {
        bits,
        samples,
        planar,
        codec,
        predictor,
        reverse_bits: mask.fill_order == 2,
        block_rows,
        block_columns,
        tiled,
        row_bytes,
        full,
    })
}

fn read<S: ByteSource + ?Sized>(
    mask: &Ifd,
    source: &S,
    sample: u64,
    rows: &Range<u64>,
    columns: &Range<u64>,
) -> Result<Vec<bool>, FieldglassError> {
    let Plan {
        bits,
        samples,
        planar,
        codec,
        predictor,
        reverse_bits,
        block_rows,
        block_columns,
        tiled,
        row_bytes,
        full,
    } = plan(mask)?;
    let sample = if samples == 1 { 0 } else { sample };
    if sample >= samples {
        return Err(malformed(format!(
            "it holds {} per pixel, none for sample {sample}",
            counted(samples, "sample")
        )));
    }
    let per_pixel = if planar { 1 } else { samples };
    let in_pixel = if planar { 0 } else { sample };
    let blocks = mask.blocks();
    let (height, width) = (mask.height(), mask.width());
    if rows.end > height
        || columns.end > width
        || rows.start > rows.end
        || columns.start > columns.end
    {
        return Err(malformed(format!(
            "rows from {} up to, not including, {} and columns from {} up to, not \
             including, {} are not inside its {height} × {width}",
            rows.start, rows.end, columns.start, columns.end
        )));
    }
    let n_rows = rows.end - rows.start;
    let n_columns = columns.end - columns.start;
    let mut out = vec![false; usize::try_from(n_rows * n_columns).unwrap_or(usize::MAX)];
    if out.is_empty() {
        return Ok(out);
    }
    let plane = if planar { sample } else { 0 };
    let down = (rows.start / block_rows)..(rows.end - 1) / block_rows + 1;
    let across = (columns.start / block_columns)..(columns.end - 1) / block_columns + 1;
    // A mask of small blocks under a region the image reads in few: the
    // same limit as any region read.
    let touched = (down.end - down.start).saturating_mul(across.end - across.start);
    if touched > MAX_PLANNED_CHUNKS {
        return Err(ArrayError::RegionTooLarge {
            limit: MAX_PLANNED_CHUNKS,
        }
        .into());
    }

    // Every stored block the region touches, announced in one batch.
    let mut jobs = Vec::new();
    for block_row in down {
        for block_column in across.clone() {
            let index = (plane * blocks.down() + block_row) * blocks.across() + block_column;
            let index = usize::try_from(index).unwrap_or(usize::MAX);
            let top = block_row * block_rows;
            let left = block_column * block_columns;
            let held_rows = block_rows.min(height - top);
            // An uncompressed strip holds only its own rows; a tile, all.
            let needed = if tiled { full } else { row_bytes * held_rows };
            let range = match blocks.get(index) {
                Some(Block::At(range)) => Some(range),
                Some(Block::Sparse) => None,
                None => return Err(malformed(format!("block {index} is past the last"))),
            };
            jobs.push((index, top, left, needed, range));
        }
    }
    let wanted: Vec<ByteRange> = jobs.iter().filter_map(|job| job.4).collect();
    if !wanted.is_empty() {
        source.prefetch(&wanted)?;
    }
    for (index, top, left, needed, range) in jobs {
        let Some(range) = range else {
            // Unwritten: 0, masked, as `out` already holds.
            continue;
        };
        let mut stored = read_exact(source, range)?;
        if reverse_bits {
            stored = crate::decode::reverse_bits(&stored).into();
        }
        let mut raw = if codec == Codec::None {
            stored.into_owned()
        } else {
            codec::decompress(codec, &stored, usize::try_from(full).unwrap_or(usize::MAX))?
        };
        let needed = usize::try_from(needed).unwrap_or(usize::MAX);
        if raw.len() < needed {
            return Err(malformed(format!(
                "block {index} holds {counted_a}, short of the {needed} its rows take",
                counted_a = counted(raw.len(), "byte")
            )));
        }
        let row_len = usize::try_from(row_bytes).unwrap_or(usize::MAX);
        if predictor == 2 {
            let stride = usize::try_from(per_pixel).unwrap_or(usize::MAX);
            for row in raw[..needed].chunks_exact_mut(row_len) {
                for i in stride..row.len() {
                    row[i] = row[i].wrapping_add(row[i - stride]);
                }
            }
        }
        let cell_rows = rows.start.max(top)..rows.end.min(top + block_rows);
        let cell_columns = columns.start.max(left)..columns.end.min(left + block_columns);
        for r in cell_rows {
            let row_start = (r - top) * row_bytes * 8;
            for c in cell_columns.clone() {
                let bit = row_start + ((c - left) * per_pixel + in_pixel) * bits;
                let value = sample_at(&raw, bit, bits);
                let at = (r - rows.start) * n_columns + (c - columns.start);
                out[usize::try_from(at).unwrap_or(usize::MAX)] = value != 0;
            }
        }
    }
    Ok(out)
}

/// The `bits`-bit sample (1 to 8) that starts `bit` bits into `raw`, most
/// significant bit first, as libtiff packs samples under 8 bits: one may
/// run on into the next byte, as a 3-bit sample at bit 6 does. Only the
/// end of a row is padded, so the row holds every bit of it.
fn sample_at(raw: &[u8], bit: u64, bits: u64) -> u64 {
    let at = usize::try_from(bit / 8).unwrap_or(usize::MAX);
    let high = raw.get(at).copied().map_or(0, u64::from);
    let low = raw.get(at.saturating_add(1)).copied().map_or(0, u64::from);
    let pair = (high << 8) | low;
    (pair >> (16 - bits - bit % 8)) & ((1 << bits) - 1)
}

#[cfg(test)]
mod tests {
    use super::sample_at;

    /// Every depth from 1 to 8 bits at every offset in a byte, against a
    /// reader that takes one bit at a time, most significant first.
    #[test]
    fn each_sample_is_its_bits_whatever_the_depth_and_offset() {
        let raw = [0b1011_0010, 0b0111_1001, 0b1100_0101];
        let bit = |n: u64| u64::from(raw[(n / 8) as usize] >> (7 - n % 8) & 1);
        for bits in 1..=8 {
            for start in 0..=(24 - bits) {
                let expected = (start..start + bits).fold(0, |v, n| v << 1 | bit(n));
                assert_eq!(
                    sample_at(&raw, start, bits),
                    expected,
                    "{bits} bits at {start}"
                );
            }
        }
    }

    /// A region past the mask is refused in words, not as two `Range`s.
    #[test]
    fn a_region_outside_the_mask_is_refused_in_words() {
        let bytes: &[u8] = include_bytes!("../tests/fixtures/mask_internal_f32.tif");
        let tiff = crate::Tiff::read(&bytes).expect("the fixture parses");
        let at = tiff.images()[0].mask().expect("an internal mask");
        let mask = &tiff.ifds()[at];
        let (height, width) = (mask.height(), mask.width());
        let err = super::read(mask, &bytes, 0, &(0..height + 1), &(0..1)).unwrap_err();
        let said = err.to_string();
        assert!(
            said.contains(&format!(
                "rows from 0 up to, not including, {} and columns from 0 up to, not \
                 including, 1 are not inside its {height} × {width}",
                height + 1
            )),
            "{said}"
        );
    }
}

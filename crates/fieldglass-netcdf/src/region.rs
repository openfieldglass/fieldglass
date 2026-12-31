//! The arithmetic of reading part of a variable (#939): checking a region
//! against a shape, and the contiguous runs a region occupies in a C-order
//! array.
//!
//! Both backings use it. A classic variable and an HDF5 contiguous dataset are
//! C-order arrays at an offset in the file, so a region of either is a list of
//! runs; a chunked HDF5 dataset is read by chunk instead, and needs only the
//! check.

use std::ops::Range;

use fieldglass_core::FieldglassError;
#[cfg(test)]
use fieldglass_core::MAX_FIELD_POINTS;
use fieldglass_core::array::{ArrayError, field_element_count};

/// The element count of `region` over an array of `shape`, after checking the
/// region against it: one range per axis, each inside its axis.
///
/// The count is refused past `MAX_FIELD_POINTS`, the most one field holds,
/// by the check a Zarr store's region read makes too (#942): a region read
/// allocates its result, sixteen bytes an element, and the shape it is checked
/// against is a file's own numbers. A whole-variable read is bounded by its own
/// budget instead (`fieldglass_core::MAX_VARIABLE_ELEMENTS`).
///
/// A region with an empty range on any axis has no elements and is not an
/// error.
///
/// The region is the caller's, so each refusal is the kind a GeoTIFF or
/// Zarr region read gives it (#2697): the wrong number of ranges is
/// [`ArrayError::WrongRank`], a range that ends past its axis
/// [`ArrayError::PointOutOfRange`], naming its end, and one that starts
/// after it ends [`FieldglassError::InvalidRequest`].
pub(crate) fn element_count(
    shape: &[u64],
    region: &[Range<u64>],
) -> Result<usize, FieldglassError> {
    if region.len() != shape.len() {
        return Err(ArrayError::WrongRank {
            expected: shape.len(),
            found: region.len(),
        }
        .into());
    }
    for (axis, (range, &extent)) in region.iter().zip(shape).enumerate() {
        if range.end > extent {
            return Err(ArrayError::PointOutOfRange {
                axis,
                index: range.end,
                extent,
            }
            .into());
        }
        if range.start > range.end {
            return Err(FieldglassError::invalid_request(format!(
                "region {}..{} of dimension {axis} runs backward",
                range.start, range.end
            )));
        }
    }
    let lens: Vec<u64> = region.iter().map(|r| r.end - r.start).collect();
    Ok(field_element_count(&lens)?)
}

/// The runs of `region` in a C-order array of `shape`, in the region's own C
/// order: each is `(offset, length)` in elements from the array's first.
///
/// Trailing axes the region covers whole merge into the run, so a plane of a
/// `(time, lat, lon)` array is one run and a whole array is one run. The
/// region must have passed [`element_count`], and `shape`'s element count must
/// fit a `u64` — both backings check that before they get here — so no offset
/// overflows; the arithmetic is checked regardless and an overflow is an
/// error, never a wrapped offset. An empty region has no runs.
pub(crate) fn runs(
    shape: &[u64],
    region: &[Range<u64>],
) -> Result<Vec<(u64, u64)>, FieldglassError> {
    let overflow = || FieldglassError::Parse("a region offset overflows u64".into());
    if region.iter().any(|r| r.start >= r.end) {
        return Ok(Vec::new());
    }
    let rank = shape.len();
    if rank == 0 {
        return Ok(vec![(0, 1)]);
    }
    // Row-major strides of the array.
    let mut strides = vec![1u64; rank];
    for d in (0..rank - 1).rev() {
        strides[d] = strides[d + 1]
            .checked_mul(shape[d + 1])
            .ok_or_else(overflow)?;
    }
    // The outermost axis the runs are taken along: every axis inside it is
    // covered whole, so it and they are one contiguous stretch.
    let mut inner = rank - 1;
    while inner > 0 && region[inner].start == 0 && region[inner].end == shape[inner] {
        inner -= 1;
    }
    let run = (region[inner].end - region[inner].start)
        .checked_mul(strides[inner])
        .ok_or_else(overflow)?;
    let outer = &region[..inner];
    let count: u64 = outer.iter().map(|r| r.end - r.start).product();
    let mut out = Vec::with_capacity(usize::try_from(count).unwrap_or(0));
    let mut at: Vec<u64> = outer.iter().map(|r| r.start).collect();
    let base = region[inner]
        .start
        .checked_mul(strides[inner])
        .ok_or_else(overflow)?;
    loop {
        let mut offset = base;
        for (d, &a) in at.iter().enumerate() {
            offset = a
                .checked_mul(strides[d])
                .and_then(|o| offset.checked_add(o))
                .ok_or_else(overflow)?;
        }
        out.push((offset, run));
        // Next outer coordinate; done once every one wraps.
        let mut axis = at.len();
        loop {
            if axis == 0 {
                return Ok(out);
            }
            axis -= 1;
            at[axis] += 1;
            if at[axis] < outer[axis].end {
                break;
            }
            at[axis] = outer[axis].start;
        }
    }
}

/// Where `region` ends in a C-order array of `shape`: one past the offset, in
/// elements, of its last element, which is the end of the last of its
/// [`runs`] and so of all of them, since they run in increasing order.
///
/// Arithmetic only, so a caller can check the region against the bytes behind
/// it before it builds a run, a range or anything else per element (#1000).
/// `None` when the offset overflows a `u64`. A region with an empty range on
/// any axis ends at 0; a rank-0 region (a scalar) is one element and ends at 1.
pub(crate) fn end(shape: &[u64], region: &[Range<u64>]) -> Option<u64> {
    if region.iter().any(|r| r.start >= r.end) {
        return Some(0);
    }
    // Horner's rule over the last index of every axis, outermost first.
    let mut last: u64 = 0;
    for (range, &extent) in region.iter().zip(shape) {
        last = last.checked_mul(extent)?.checked_add(range.end - 1)?;
    }
    last.checked_add(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every element `runs` names, in order, is every element of the region in
    /// C order — checked against a walk of the region one element at a time.
    #[test]
    fn runs_name_the_region_in_c_order() {
        let shapes: &[&[u64]] = &[&[7], &[3, 4], &[2, 3, 5], &[4, 1, 3, 2]];
        for shape in shapes {
            let rank = shape.len();
            // Every region whose ranges come from a small set per axis.
            let options: Vec<Vec<Range<u64>>> = shape
                .iter()
                .map(|&n| {
                    let mut v = vec![0..n, 0..1, n - 1..n, 0..0];
                    if n > 2 {
                        v.push(1..n - 1);
                    }
                    v
                })
                .collect();
            let mut pick = vec![0usize; rank];
            loop {
                let region: Vec<Range<u64>> =
                    (0..rank).map(|d| options[d][pick[d]].clone()).collect();
                let got: Vec<u64> = runs(shape, &region)
                    .unwrap()
                    .into_iter()
                    .flat_map(|(o, n)| o..o + n)
                    .collect();
                let want = walk(shape, &region);
                assert_eq!(got, want, "shape {shape:?} region {region:?}");
                assert_eq!(
                    end(shape, &region),
                    Some(want.last().map_or(0, |&last| last + 1)),
                    "shape {shape:?} region {region:?}"
                );
                assert_eq!(
                    element_count(shape, &region).unwrap(),
                    want.len(),
                    "shape {shape:?} region {region:?}"
                );
                let mut d = rank;
                loop {
                    if d == 0 {
                        break;
                    }
                    d -= 1;
                    pick[d] += 1;
                    if pick[d] < options[d].len() {
                        break;
                    }
                    pick[d] = 0;
                }
                if pick.iter().all(|&p| p == 0) {
                    break;
                }
            }
        }
    }

    /// The region's elements, one at a time, as C-order offsets into `shape`.
    fn walk(shape: &[u64], region: &[Range<u64>]) -> Vec<u64> {
        let total: u64 = shape.iter().product();
        (0..total)
            .filter(|&i| {
                let mut rest = i;
                (0..shape.len()).rev().all(|d| {
                    let c = rest % shape[d];
                    rest /= shape[d];
                    region[d].contains(&c)
                })
            })
            .collect()
    }

    #[test]
    fn a_whole_array_and_a_plane_are_one_run() {
        assert_eq!(runs(&[4, 5, 6], &[0..4, 0..5, 0..6]).unwrap(), [(0, 120)]);
        assert_eq!(runs(&[4, 5, 6], &[2..3, 0..5, 0..6]).unwrap(), [(60, 30)]);
        assert_eq!(runs(&[], &[]).unwrap(), [(0, 1)]);
        assert_eq!(end(&[], &[]), Some(1));
    }

    // `&[0..4]` is a region of one axis, not a mistyped `Vec` of its values.
    #[allow(clippy::single_range_in_vec_init)]
    #[test]
    fn a_region_outside_its_shape_is_refused() {
        assert!(element_count(&[4, 5], &[0..4]).is_err());
        assert!(element_count(&[4, 5], &[0..4, 0..6]).is_err());
        #[allow(clippy::reversed_empty_ranges)]
        let backwards = [3..2, 0..5];
        assert!(element_count(&[4, 5], &backwards).is_err());
        let huge = MAX_FIELD_POINTS as u64 + 1;
        assert!(element_count(&[huge], &[0..huge]).is_err());
        assert_eq!(element_count(&[huge], &[5..9]).unwrap(), 4);
    }

    // The HDF5 region-read tests below came from `tests/region_io.rs` (#1076):
    // they select datasets by storage layout and read through
    // `read_dataset_region`, neither of which the public reader exposes.

    use crate::hdf5::Hdf5Probe;
    use crate::hdf5::group::{ChildKind, list_all_children};
    use crate::hdf5::layout::{self, DataLayout};
    use crate::hdf5::object_header;
    use crate::hdf5::values::read_dataset_region;
    use crate::{NetcdfBacking, NetcdfReader};
    use fieldglass_core::testing::Recording;

    /// Deterministic boxes inside a shape: every axis whole, each corner cell,
    /// and a spread of sub-ranges.
    fn regions(shape: &[u64]) -> Vec<Vec<Range<u64>>> {
        let mut out = vec![shape.iter().map(|&n| 0..n).collect::<Vec<_>>()];
        if shape.iter().all(|&n| n > 0) {
            out.push(shape.iter().map(|_| 0..1).collect());
            out.push(shape.iter().map(|&n| n - 1..n).collect());
            for k in 1..6u64 {
                out.push(
                    shape
                        .iter()
                        .map(|&n| {
                            let a = (k * 7) % n;
                            let b = (k * 13 + 1) % n;
                            a.min(b)..a.max(b) + 1
                        })
                        .collect(),
                );
            }
        }
        out
    }

    fn hdf5(reader: &NetcdfReader) -> &Hdf5Probe {
        match reader.backing() {
            NetcdfBacking::Hdf5(probe) => probe,
            other => panic!("expected HDF5, got {}", other.label()),
        }
    }

    /// The object-header address of the dataset `name` in `bytes`.
    fn dataset(bytes: &[u8], probe: &Hdf5Probe, name: &str) -> u64 {
        list_all_children(bytes, probe)
            .expect("children")
            .into_iter()
            .find(|c| c.name.trim_start_matches('/') == name)
            .unwrap_or_else(|| panic!("no dataset {name}"))
            .object_header_address
    }

    /// The data layout of the dataset at `addr`.
    fn data_layout(bytes: &[u8], probe: &Hdf5Probe, addr: u64) -> DataLayout {
        let header = object_header::walk(bytes, addr, probe.offset_size, probe.length_size)
            .expect("object header");
        let body = header
            .messages
            .iter()
            .find(|m| m.msg_type == 0x0008)
            .expect("a layout message");
        layout::decode(&body.body, probe).expect("layout")
    }

    /// A chunked region reads the chunks it overlaps and no others: one batch
    /// naming exactly those, then those reads, whatever the chunk index.
    // One-axis regions are spelled `&[a..b]`, a region of one axis, which is what
    // the lint takes for a mistyped `Vec` of the range's values.
    #[allow(clippy::single_range_in_vec_init)]
    #[test]
    fn a_chunked_region_reads_only_the_chunks_it_overlaps() {
        type Case = (
            &'static [u8],
            &'static str,
            &'static [u64],
            &'static [&'static [Range<u64>]],
        );
        let cases: &[Case] = &[
            // A version-2 B-tree over a 4 x 4 grid of 2 x 2 chunks.
            (
                include_bytes!("../tests/fixtures/hdf5_v2_btree_index.h5"),
                "bt2_multi",
                &[2, 2],
                &[&[3..4, 0..8], &[5..6, 5..6], &[0..8, 0..8], &[1..5, 3..4]],
            ),
            // A version-1 B-tree, deflated, 4 x 4 chunks.
            (
                include_bytes!("../tests/fixtures/hdf5_v1_symboltable.h5"),
                "compressed",
                &[4, 4],
                &[&[0..1, 0..1], &[3..5, 3..5], &[7..8, 0..8]],
            ),
            // A fixed array.
            (
                include_bytes!("../tests/fixtures/hdf5_v4_chunk_index.h5"),
                "fixed_array",
                &[4, 4],
                &[&[6..7, 1..2], &[0..8, 4..5]],
            ),
            // Extensible arrays: through secondary blocks, and filtered.
            (
                include_bytes!("../tests/fixtures/hdf5_ea_chunk_index.h5"),
                "ea_secondary",
                &[4],
                &[&[1001..1002], &[3..9], &[0..1120]],
            ),
            (
                include_bytes!("../tests/fixtures/hdf5_ea_filtered.h5"),
                "ea_filtered_direct",
                &[4],
                &[&[597..600], &[100..101]],
            ),
            // An implicit index with ragged edge chunks.
            (
                include_bytes!("../tests/fixtures/hdf5_implicit_index.h5"),
                "implicit_partial",
                &[4, 4],
                &[&[4..5, 6..7], &[0..5, 0..1]],
            ),
            // A real NetCDF-4 file: GOES CMI, deflated 12 x 12 chunks.
            (
                include_bytes!("../tests/fixtures/goes16_abi_cmip.nc"),
                "CMI",
                &[12, 12],
                &[&[0..1, 0..24], &[13..14, 13..14]],
            ),
        ];
        for &(bytes, name, chunk, regions) in cases {
            let reader = NetcdfReader::from_bytes(bytes.to_vec()).expect("opens");
            let probe = hdf5(&reader);
            let addr = dataset(bytes, probe, name);
            assert!(
                matches!(data_layout(bytes, probe, addr), DataLayout::Chunked(_)),
                "{name} is not chunked, so this proves nothing"
            );
            for &region in regions {
                // A cold reader each time: the file's memo keeps decompressed
                // chunks, and a warm one would rightly leave them out of the plan.
                let cold = NetcdfReader::from_bytes(bytes.to_vec()).expect("opens");
                let probe = hdf5(&cold);
                let source = Recording::new(bytes);
                read_dataset_region(&source, addr, probe, "v", region)
                    .unwrap_or_else(|e| panic!("{name} {region:?}: {e}"));
                let overlapped: u64 = region
                    .iter()
                    .zip(chunk)
                    .map(|(r, &c)| (r.end - 1) / c - r.start / c + 1)
                    .product();
                let batches = source.prefetches();
                assert_eq!(batches.len(), 1, "{name} {region:?}");
                assert_eq!(
                    batches[0].len() as u64,
                    overlapped,
                    "{name} {region:?} planned {:?}",
                    batches[0]
                );
                let after = source.reads_after_batch();
                assert_eq!(
                    after, batches[0],
                    "{name} {region:?} read outside its batch"
                );
            }
        }
    }

    /// A contiguous region reads its runs, the region's bytes and no more, in
    /// one batch.
    #[test]
    fn a_contiguous_region_reads_its_own_bytes() {
        let mut checked = 0usize;
        for bytes in [
            &include_bytes!("../tests/fixtures/netcdf4_dimscale.nc")[..],
            &include_bytes!("../tests/fixtures/hdf5_v4_chunk_index.h5")[..],
            &include_bytes!("../tests/fixtures/rtofs_tripolar_arctic.nc")[..],
            &include_bytes!("../tests/fixtures/mirs_swath_n21.nc")[..],
            &include_bytes!("../tests/fixtures/oisst_avhrr_v2.nc")[..],
        ] {
            let reader = NetcdfReader::from_bytes(bytes.to_vec()).expect("opens");
            let probe = hdf5(&reader);
            for child in list_all_children(bytes, probe)
                .expect("children")
                .iter()
                .filter(|c| c.kind == ChildKind::Dataset)
            {
                let addr = child.object_header_address;
                if !matches!(
                    data_layout(bytes, probe, addr),
                    DataLayout::Contiguous {
                        address: Some(_),
                        ..
                    }
                ) {
                    continue;
                }
                let described =
                    crate::hdf5::dataset::describe(bytes, addr, probe).expect("describe");
                let shape = described.dataspace.dims;
                let elem = u64::from(described.datatype.size);
                for region in regions(&shape) {
                    let source = Recording::new(bytes);
                    if read_dataset_region(&source, addr, probe, "v", &region).is_err() {
                        break; // text
                    }
                    let batches = source.prefetches();
                    assert_eq!(batches.len(), 1, "{} {region:?}", child.name);
                    let elements: u64 = region.iter().map(|r| r.end - r.start).product();
                    assert_eq!(
                        batches[0].iter().map(|r| r.len).sum::<u64>(),
                        elements * elem,
                        "{} {region:?}",
                        child.name
                    );
                    assert_eq!(source.reads_after_batch(), batches[0], "{}", child.name);
                    checked += 1;
                }
            }
        }
        assert!(checked > 30, "only {checked} contiguous regions checked");
    }

    /// A filtered chunk read once is not read again while the file's memo holds
    /// it (#939): a second row of a chunk already read plans and reads nothing,
    /// and its values are unchanged. A chunk too small to be worth holding is read
    /// again, which is what keeps a file of a million tiny chunks from filling the
    /// memo (#939 review).
    #[test]
    fn a_held_chunk_is_not_read_again() {
        // `t2m(120, 721, 1440)`, deflated, one 4 MB chunk a time step.
        let bytes: &[u8] = include_bytes!("../tests/fixtures/netcdf4_large_sparse.nc");
        let reader = NetcdfReader::from_bytes(bytes.to_vec()).expect("opens");
        let probe = hdf5(&reader);
        let addr = dataset(bytes, probe, "t2m");
        let cold = |region: &[Range<u64>]| {
            let fresh = NetcdfReader::from_bytes(bytes.to_vec()).expect("opens");
            read_dataset_region(bytes, addr, hdf5(&fresh), "v", region).expect("reads")
        };

        let first = Recording::new(bytes);
        let row0 =
            read_dataset_region(&first, addr, probe, "v", &[7..8, 0..1, 0..1440]).expect("row 0");
        assert_eq!(first.prefetches()[0].len(), 1, "row 0 is in one chunk");
        assert_eq!(row0, cold(&[7..8, 0..1, 0..1440]));

        // Row 300 lies in the same chunk: nothing left to fetch.
        let second = Recording::new(bytes);
        let row300 = read_dataset_region(&second, addr, probe, "v", &[7..8, 300..301, 0..1440])
            .expect("row 300");
        assert!(
            second.prefetches().iter().all(Vec::is_empty),
            "{:?}",
            second.prefetches()
        );
        assert!(second.reads_after_batch().is_empty());
        assert_eq!(row300, cold(&[7..8, 300..301, 0..1440]));

        // The other stored step is its own chunk, read once.
        let third = Recording::new(bytes);
        let other = read_dataset_region(&third, addr, probe, "v", &[119..120, 5..6, 0..10])
            .expect("step 119");
        assert_eq!(third.prefetches()[0].len(), 1);
        assert_eq!(other, cold(&[119..120, 5..6, 0..10]));

        // A deflated 4 x 4 chunk of doubles, 128 bytes, is under the memo's floor:
        // the second row of it reads the chunk again.
        let small: &[u8] = include_bytes!("../tests/fixtures/hdf5_v1_symboltable.h5");
        let reader = NetcdfReader::from_bytes(small.to_vec()).expect("opens");
        let probe = hdf5(&reader);
        let addr = dataset(small, probe, "compressed");
        read_dataset_region(small, addr, probe, "v", &[0..1, 0..8]).expect("row 0");
        let again = Recording::new(small);
        read_dataset_region(&again, addr, probe, "v", &[1..2, 0..8]).expect("row 1");
        assert_eq!(
            again.prefetches()[0].len(),
            2,
            "small chunks are read again"
        );
    }
}

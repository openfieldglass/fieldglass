//! HDF5 dataset value decode (issue #121, under #33). Reads a dataset's numeric
//! elements into the same `Vec<Option<f64>>` surface the classic NetCDF path
//! produces: `Some(v)` for a present point, `None` where the element equals the
//! variable's `_FillValue` or `missing_value` *attribute*, or, with no
//! `_FillValue`, the type's netCDF default fill (mirroring how `libnetcdf`'s
//! tools mask, #2496), the stored type's in an `_Unsigned` variable (#2612). The
//! decode is decoupled from rendering — it yields the whole variable, or a
//! region of it (#939), in row-major (C) order, and reads only what that
//! region needs.
//!
//! Storage is read for the three Data Layout classes a NetCDF-4 file uses:
//! compact, contiguous, and chunked. Chunked datasets are located through their
//! chunk index — the version-1 B-tree of the legacy `libver=earliest` form, or
//! the version-4/5 single-chunk, fixed-array, extensible-array, and implicit
//! indexes of the "latest format".
//! Chunks pass back through the [`filter`](super::filter) pipeline
//! (deflate, shuffle, fletcher32, zstd, szip), must come back exactly one
//! chunk long, and are then scattered into place; any region with no
//! stored chunk reads as the dataset's Fill Value (message `0x0005`) default.
//!
//! Element bytes honor the datatype's byte order — unlike classic NetCDF
//! (always big-endian), HDF5 records it per type and NetCDF-4 writers normally
//! pick the host's little-endian order — and a fixed-point type's bit offset
//! and precision, through [`Datatype::element_bits`](super::datatype::Datatype::element_bits)
//! (#795).

use super::cache::{ExpandedKey, MIN_KEPT_CHUNK_BYTES};
use super::datatype::{Datatype, DatatypeClass};
use super::layout::{ChunkIndex, ChunkedLayout, DataLayout};
use super::object_header::{self, read_usize_le};
use super::shared::{self, SharedReads};
use super::source::{
    Cursor, Fields, FileCursor, check_btree_v1_level, past_limit, past_limit_stating, read_at,
    read_in_file, within_file,
};
use super::{Hdf5Probe, attribute, dataspace, filter::FilterPipeline, layout};
use crate::classic::{
    MaskSource, Masked, NcType, SHAPE_PAST_ANY_FILE, run_past_the_file, variable_fault,
};
use fieldglass_core::error::counted;
use std::collections::HashMap;
use std::ops::Range;

use fieldglass_core::FieldglassError;
use fieldglass_core::array::copy_block_elements;
use fieldglass_core::bytes::{ByteRange, ByteSource};

const MSG_DATASPACE: u16 = 0x0001;
const MSG_DATATYPE: u16 = 0x0003;
const MSG_FILL_VALUE: u16 = 0x0005;
const MSG_DATA_LAYOUT: u16 = 0x0008;
const MSG_FILTER_PIPELINE: u16 = 0x000B;

/// The data layout's address, as a fault names it.
const LAYOUT_ADDRESS: &str = "its data layout's address";

/// How a read refuses data that runs past the end of the file, in the words a
/// classic variable's is refused with (#2458). The place is the variable
/// alone: the reader knows no byte for an HDF5 field.
#[derive(Clone, Copy)]
struct PastEnd<'a> {
    /// The dataset, by the name the listing gives it.
    name: &'a str,
    /// The superblock's base address, which the file's addresses count from.
    base: u64,
    /// The file's size from the base address on.
    size: u64,
}

impl<'a> PastEnd<'a> {
    fn new<S: ByteSource + ?Sized>(source: &S, probe: &Hdf5Probe, name: &'a str) -> Self {
        Self {
            name,
            base: probe.base_address(),
            size: source.size(),
        }
    }

    /// `data` from `address`, which `field` states, is not all in the file.
    /// Both numbers are the file's own, so in `u128`: past a base address
    /// they can pass `u64`.
    fn data(&self, data: &str, address: u64, field: &str) -> FieldglassError {
        let base = u128::from(self.base);
        let words = run_past_the_file(
            data,
            base + u128::from(address),
            field,
            base + u128::from(self.size),
        );
        variable_fault(self.name, &words, None)
    }

    /// The dataset's `len` bytes from its data layout's `address`, `None`
    /// when they are more than a `u64` counts.
    fn whole(&self, len: Option<u64>, address: u64) -> FieldglassError {
        match len {
            Some(len) => self.data(
                &format!("its {} of data", counted(len, "byte")),
                address,
                LAYOUT_ADDRESS,
            ),
            None => variable_fault(self.name, SHAPE_PAST_ANY_FILE, None),
        }
    }

    /// The `len` bytes of an implicit index's chunks together, from its data
    /// layout's `address`, `None` when they are more than a `u64` counts.
    fn all_chunks(&self, len: Option<u64>, address: u64) -> FieldglassError {
        match len {
            Some(len) => self.data(
                &format!("the {} of its chunks", counted(len, "byte")),
                address,
                LAYOUT_ADDRESS,
            ),
            None => variable_fault(self.name, SHAPE_PAST_ANY_FILE, None),
        }
    }

    /// The stored chunk of `len` bytes at `address`, which the layout or
    /// index `index` places. The field named is the one the specification
    /// keeps a chunk's address in, for each kind of index.
    fn chunk(&self, index: &ChunkIndex, address: u64, len: u64) -> FieldglassError {
        let field = match index {
            // The one chunk is the dataset's data, at the layout's address.
            ChunkIndex::SingleChunk(_) => return self.whole(Some(len), address),
            ChunkIndex::Implicit(_) => "from its data layout's address",
            ChunkIndex::BTreeV1(_) => "its v1 B-tree child pointer",
            ChunkIndex::FixedArray(_) => "its Fixed Array element",
            ChunkIndex::ExtensibleArray(_) => "its Extensible Array element",
            ChunkIndex::V2Btree(_) => "its v2 B-tree record",
        };
        self.data(
            &format!("the {} of its chunk", counted(len, "byte")),
            address,
            field,
        )
    }
}

/// The bytes a dataset of `shape` holds, `None` past `u64`.
fn whole_bytes(shape: &[u64], elem: usize) -> Option<u64> {
    shape
        .iter()
        .try_fold(elem as u64, |acc, &d| acc.checked_mul(d))
}

/// B-tree v1 chunk-node signature.
const SIG_BTREE_V1: &[u8; 4] = b"TREE";
/// Upper bound on the nodes a chunk B-tree walk visits and the chunks it
/// collects, and on the chunk grid an array index is sized from.
///
/// A valid file can pass it, and so can a damaged count or a crafted tree, so
/// passing it is a limit of this reader, not damage ([`past_limit`], #2508).
/// A cycle cannot by itself drive the walk to the cap: each node is read
/// once, and a revisit at the wrong level is refused by
/// [`check_btree_v1_level`] as damage. An array index is checked for the
/// damage it can show (an entry count that disagrees with the grid, entries
/// that run past the end of the file) before its grid is held to the cap.
const MAX_BTREE_NODES: usize = 1 << 20;

/// Decode the dataset whose object header is at `object_header_address` into
/// row-major `Vec<Option<f64>>`. Numeric types widen to `f64`; string / `char`
/// datasets hold text, not numbers, and are rejected.
///
/// The whole dataset, held to the whole-variable budget. A caller that wants
/// part of it wants [`read_dataset_region`], which reads only that part.
pub(crate) fn read_dataset_values<S: ByteSource + ?Sized>(
    source: &S,
    object_header_address: u64,
    probe: &Hdf5Probe,
    name: &str,
) -> Result<Vec<Option<f64>>, FieldglassError> {
    read_dataset(source, object_header_address, probe, name, None)
}

/// Decode `region` of the dataset at `object_header_address`: one half-open
/// element range per dimension, the values in the region's C order (#939).
///
/// Reads only what the region needs. A chunked dataset reads and reverses the
/// filters of the chunks the region overlaps and no others; one the index does
/// not store reads as the fill value, as it does whole. A contiguous dataset
/// reads the runs of the region; a compact one is in its header already. So a
/// region costs the region plus the chunks it covers, whatever the dataset's
/// size, and is refused past
/// [`MAX_FIELD_POINTS`](fieldglass_core::MAX_FIELD_POINTS) elements, as one
/// field is.
///
/// Every value equals the one [`read_dataset_values`] returns at the same
/// position. The chunk index is checked over the records the region reads: a
/// record conflict elsewhere in the index fails a whole read and not this one,
/// the way a record outside the shape fails neither.
pub(crate) fn read_dataset_region<S: ByteSource + ?Sized>(
    source: &S,
    object_header_address: u64,
    probe: &Hdf5Probe,
    name: &str,
    region: &[Range<u64>],
) -> Result<Vec<Option<f64>>, FieldglassError> {
    read_dataset(source, object_header_address, probe, name, Some(region))
}

/// [`read_dataset_region`] over the shape the listing gives the variable,
/// `listed`, which may run past the dataset's own extent (#2433).
///
/// A NetCDF-4 unlimited dimension is as long as the longest variable on it,
/// so a variable written for fewer records is listed longer than its
/// dataset. netCDF-C reads it past its own extent as its fill value: the
/// dataset's Fill Value message when it defines one, else the netCDF default
/// fill for the type (`nc4_get_fill_value`). This does the same, and masks
/// that value as any other is masked, by the `_FillValue` and
/// `missing_value` attributes and, with no `_FillValue`, the default fill
/// (#2496). A type netCDF defines no default fill for, a half float, has no
/// value there, and reads as `None`.
///
/// A region inside the dataset's own extent is read as
/// [`read_dataset_region`] reads it, with the same result and the same
/// refusals. The listing gives each axis at least the dataset's extent, so
/// `listed`, asked for only when the region runs past that extent, is what
/// the rest is checked against.
pub(crate) fn read_dataset_region_listed<S: ByteSource + ?Sized>(
    source: &S,
    object_header_address: u64,
    probe: &Hdf5Probe,
    name: &str,
    listed: impl FnOnce() -> Vec<u64>,
    region: &[Range<u64>],
) -> Result<Vec<Option<f64>>, FieldglassError> {
    let prepared = prepare(source, object_header_address, probe)?;
    let own = prepared.dataspace.dims.as_slice();
    if own.len() != region.len() || region.iter().zip(own).all(|(r, &n)| r.end <= n) {
        return read_prepared(
            source,
            object_header_address,
            probe,
            name,
            prepared,
            Some(region),
        );
    }
    let total = crate::region::element_count(&listed(), region)?;
    let elem = element_width(&prepared.datatype)?;
    let fills = masked_values(source, object_header_address, probe, &prepared.datatype)?;
    let fill = match prepared.fill_default.as_deref() {
        // Through the decode a read makes, masked as it masks, which keeps
        // the element readers to one caller each: at `opt-level = "z"`, the
        // wasm build's, a second caller keeps them out of the per-element
        // loop (#2433).
        Some(bytes) if bytes.len() == elem => {
            decode_raw(&prepared.datatype, bytes, elem, 1, &fills)
                .ok()
                .and_then(|values| values.first().copied().flatten())
        }
        _ => prepared
            .datatype
            .nc_type
            .default_fill()
            .filter(|_| !fills.masks_default(prepared.datatype.nc_type)),
    };
    // The part of the region the dataset holds starts where the region does,
    // or is empty.
    let inner: Vec<Range<u64>> = region
        .iter()
        .zip(own)
        .map(|(r, &n)| r.start.min(n)..r.end.min(n))
        .collect();
    let mut out = vec![fill; total];
    if inner.iter().all(|r| r.start < r.end) {
        let values = read_prepared(
            source,
            object_header_address,
            probe,
            name,
            prepared,
            Some(&inner),
        )?;
        let lens: Vec<u64> = region.iter().map(|r| r.end - r.start).collect();
        let at: Vec<Range<u64>> = inner.iter().map(|r| 0..r.end - r.start).collect();
        let mut values = values.into_iter();
        for (offset, len) in crate::region::runs(&lens, &at)? {
            // Each run lies inside the region, whose count `out` holds.
            let run = usize::try_from(offset)
                .ok()
                .zip(usize::try_from(len).ok())
                .and_then(|(offset, len)| out.get_mut(offset..offset.checked_add(len)?))
                .ok_or_else(|| FieldglassError::Parse("a region run overran the region".into()))?;
            for (slot, value) in run.iter_mut().zip(values.by_ref()) {
                *slot = value;
            }
        }
    }
    Ok(out)
}

/// The refusal a read of the dataset whose object header is `header` would
/// meet in its filter pipeline, found from the header alone: a filter id
/// this build does not decode ([`FilterPipeline::check_reversible`], the
/// check a chunk read makes). An szip whose parameters the codec does not
/// take is damage, which the read reports (#1061).
/// `None` when the pipeline is one a read undoes, and whenever the header
/// cannot say for certain, which is left to the read (#1855).
///
/// A filter runs only on a chunk that is stored, so a pipeline is refused
/// only on a chunked dataset of at least one element whose chunk index holds
/// chunks: a dataset nothing has been written to reads as its fill value,
/// and still does. The chunks' own filter masks decide, as they do for the
/// read: a single chunk's from the layout message, and otherwise those of the
/// chunks the index's first block holds, read for a pipeline
/// [`FilterPipeline::may_refuse`] flags, so an ordinary file reads no index
/// here. A filter is taken to have run when any of those chunks ran it
/// (#1855): libhdf5 skips an optional filter it lacks on every chunk it
/// writes, and skips one that fails, as a compressor can on a chunk it cannot
/// shrink, on that chunk alone. The first block is the leftmost leaf of a
/// version-1 B-tree, the data block of an unpaged fixed array or the first
/// written page of a paged one, and the index block of an extensible array.
/// An index this does not read (a version-2 B-tree, an extensible array with
/// no chunk in its index block) is taken to have run every filter. An implicit index carrying a pipeline is
/// malformed, which the read reports, and a header, layout, pipeline or index
/// that does not parse, or whose index states a version the read refuses,
/// is the read's to report too: the variable is not named (#2291). Only an
/// [`FieldglassError::UnsupportedSection`] is returned, with the id of the
/// filter it names (#1136).
pub(crate) fn filter_refusal<S: ByteSource + ?Sized>(
    source: &S,
    header: &object_header::ObjectHeader,
    probe: &Hdf5Probe,
    extents: &[u64],
    shared: &mut SharedReads,
) -> Option<(FieldglassError, u16)> {
    // A shared pipeline is read through to the one it names, through the
    // traversal's `shared` (#2290); one that cannot be is the read's to
    // report.
    let mut body = |msg_type: u16| shared::find(source, probe, header, msg_type, shared)?.ok();
    // Most datasets carry no pipeline, or one that is all decoded, and those
    // are answered without an allocation (`may_refuse`), so an open of an
    // ordinary file costs what it did. Only a pipeline that may be refused is
    // decoded, and its layout read.
    let message = body(MSG_FILTER_PIPELINE)?;
    if !FilterPipeline::may_refuse(&message) || extents.contains(&0) {
        return None;
    }
    let pipeline = FilterPipeline::decode(&message).ok()?;
    let DataLayout::Chunked(chunked) = layout::decode(&body(MSG_DATA_LAYOUT)?, probe).ok()? else {
        return None;
    };
    let mask = match &chunked.index {
        ChunkIndex::SingleChunk(Some(single)) => single.filter_mask,
        ChunkIndex::BTreeV1(Some(_))
        | ChunkIndex::FixedArray(Some(_))
        | ChunkIndex::ExtensibleArray(Some(_))
        // An index a read refuses is the read's to report (#2291).
        | ChunkIndex::V2Btree(Some(_)) => first_block_mask(source, &chunked, probe).ok()?.unwrap_or(0),
        ChunkIndex::Implicit(_)
        | ChunkIndex::SingleChunk(None)
        | ChunkIndex::BTreeV1(None)
        | ChunkIndex::FixedArray(None)
        | ChunkIndex::ExtensibleArray(None)
        | ChunkIndex::V2Btree(None) => return None,
    };
    match pipeline.check_reversible(mask) {
        Err(e @ FieldglassError::UnsupportedSection(_)) => Some((e, pipeline.refused_id(mask)?)),
        _ => None,
    }
}

/// The filter mask of the allocated chunks in a multi-chunk index's first
/// block, ANDed, for [`filter_refusal`] (#1855): a bit is set only when every
/// one of those chunks skipped that filter. The block is the leftmost leaf of
/// a version-1 B-tree, the data block of an unpaged fixed array or the first
/// written page of a paged one (#2531), or the index block of an extensible
/// array, so this reads no more than one path of the index. `Ok(None)` when
/// there is no such block (a version-2 B-tree, a fixed array with no page
/// written) or it holds no allocated chunk. `Err` when the index is not
/// one a read takes: it does not parse, or a header or block states a version
/// other than the one the specification defines (#2291). The read refuses
/// such an index before it meets a filter, so its refusal, not a filter's, is
/// the one to give.
fn first_block_mask<S: ByteSource + ?Sized>(
    source: &S,
    chunked: &ChunkedLayout,
    probe: &Hdf5Probe,
) -> Result<Option<u32>, FieldglassError> {
    let o = probe.offset_size as usize;
    let l = probe.length_size as usize;
    let defined = |addr: u64| !object_header::is_undefined_address(addr, probe.offset_size);
    // The AND of the masks of the allocated elements `next` yields, `None`
    // when none is allocated.
    // `mask` with `elem`'s ANDed in when `elem` is allocated.
    let with = |mask: Option<u32>, elem: &ChunkElement| -> Option<u32> {
        if defined(elem.addr) {
            Some(mask.map_or(elem.filter_mask, |m| m & elem.filter_mask))
        } else {
            mask
        }
    };
    let and_of = |count: u64,
                  next: &mut dyn FnMut() -> Result<ChunkElement, FieldglassError>|
     -> Result<Option<u32>, FieldglassError> {
        let mut mask: Option<u32> = None;
        for _ in 0..count.min(MAX_BTREE_NODES as u64) {
            mask = with(mask, &next()?);
        }
        Ok(mask)
    };
    match chunked.index {
        // Down the leftmost path; every key of the leaf is an allocated chunk.
        ChunkIndex::BTreeV1(Some(root)) => {
            let rank = chunked.chunk_dims.len();
            let mut node = root;
            for _ in 0..64 {
                let mut cur = FileCursor::at(source, node)?;
                cur.tag(SIG_BTREE_V1)?;
                // The node type, not a version: 1 is a tree of raw data
                // chunks.
                if cur.byte()? != 1 {
                    return Err(FieldglassError::Parse(
                        "a chunk index B-tree node is not of raw data chunks".into(),
                    ));
                }
                let level = cur.byte()?;
                let entries = cur.u16()?;
                if entries == 0 {
                    return Ok(None);
                }
                cur.skip(2 * o)?; // left + right siblings
                let mut key = || -> Result<ChunkElement, FieldglassError> {
                    cur.skip(4)?; // chunk size
                    let filter_mask = cur.uint(4)? as u32;
                    cur.skip(8 * (rank + 1))?;
                    let addr = cur.uint(o)?;
                    Ok(ChunkElement {
                        addr,
                        size: 0,
                        filter_mask,
                    })
                };
                if level == 0 {
                    return and_of(u64::from(entries), &mut key);
                }
                node = key()?.addr;
            }
            Err(FieldglassError::Parse(
                "a chunk index B-tree is deeper than 64 levels".into(),
            ))
        }
        // The header and block are read as the read reads them, their
        // checksums checked before any field is taken (#2518).
        ChunkIndex::FixedArray(Some(header)) => {
            let header = FixedArrayHeader::read(source, header, o, l)?;
            if header.client_id == 0 {
                // Unfiltered elements carry no mask: every filter ran.
                return Ok(Some(0));
            }
            // In the read's order: an entry size no element measures, or
            // entries past the end of the file, are damage; more entries
            // than an index may hold is a limit (#2508). Its block is not
            // read here.
            let width = filtered_element_width(header.entry_size, o, true, "Fixed Array")?;
            header.entries_within_file(source, o)?;
            if header.num_entries > MAX_BTREE_NODES as u64 {
                return Err(past_limit_stating(
                    "chunks in one HDF5 Fixed Array chunk index",
                    MAX_BTREE_NODES as u64,
                    header.num_entries,
                ));
            }
            // The whole block, or of a paged one its first written page
            // (#2531).
            let mut mask: Option<u32> = None;
            header.read_entries(source, o, 1, |_, d| {
                mask = with(mask, &read_chunk_element(d, o, true, width, 0)?);
                Ok(())
            })?;
            Ok(mask)
        }
        ChunkIndex::ExtensibleArray(Some(header)) => {
            let header = ExtensibleArrayHeader::read(source, header, o, l)?;
            if header.client_id == 0 {
                return Ok(Some(0));
            }
            let width = filtered_element_width(header.element_size, o, true, "Extensible Array")?;
            let geometry = header.geometry()?;
            let mut ib = header.index_block(source, &geometry, o)?;
            and_of(header.idx_blk_elmts as u64, &mut || {
                read_chunk_element(&mut ib, o, true, width, 0)
            })
        }
        _ => Ok(None),
    }
}

/// Whether `datatype` is text, which a read of the dataset refuses before
/// it reads the data layout: a fixed-length string, or a NetCDF `char`.
pub(crate) fn holds_text(datatype: &Datatype) -> bool {
    matches!(datatype.class, DatatypeClass::FixedLengthString)
        || matches!(datatype.nc_type, NcType::Char)
}

/// What a read and a plan of one dataset both take from its object header:
/// the messages [`read_dataset`] decodes before it touches any data.
struct Prepared {
    /// The header the messages came from, held for as long as a read ran
    /// before this was split out, so the read allocates and frees as it did.
    _header: std::sync::Arc<object_header::ObjectHeader>,
    dataspace: dataspace::Dataspace,
    datatype: super::datatype::Datatype,
    data_layout: DataLayout,
    pipeline: FilterPipeline,
    fill_default: Option<Vec<u8>>,
}

/// Decode the messages a read of the dataset at `object_header_address`
/// needs, refusing a string dataset, which holds text rather than numbers,
/// and values stored in external files (#2444).
fn prepare<S: ByteSource + ?Sized>(
    source: &S,
    object_header_address: u64,
    probe: &Hdf5Probe,
) -> Result<Prepared, FieldglassError> {
    let header = probe.header(source, object_header_address)?;
    // A shared message is read through to the one it names (#2290).
    // One table and heap read for all of them, in a file whose messages
    // are in the shared message heap.
    let mut reads = SharedReads::default();
    let mut body =
        |msg_type: u16| shared::find(source, probe, &header, msg_type, &mut reads).transpose();

    let dataspace = dataspace::decode(
        &body(MSG_DATASPACE)?
            .ok_or_else(|| FieldglassError::Parse("dataset has no dataspace".into()))?,
        probe.length_size,
    )?;
    // Read past as the listing reads past it (#2413), which says so.
    let (datatype, _) = super::datatype::decode_repairing(
        &body(MSG_DATATYPE)?
            .ok_or_else(|| FieldglassError::Parse("dataset has no datatype".into()))?,
    )?;
    if holds_text(&datatype) {
        return Err(FieldglassError::UnsupportedSection(
            "HDF5 string dataset holds text, not numbers; value decode does not apply".into(),
        ));
    }
    let data_layout = layout::decode(
        &body(MSG_DATA_LAYOUT)?
            .ok_or_else(|| FieldglassError::Parse("dataset has no data layout".into()))?,
        probe,
    )?;
    // A layout that cannot hold the dataset is refused here, with the words
    // the listing left it out with (#2403).
    check_layout(&data_layout, &dataspace.dims, datatype.size as usize)?;
    // Values in external files are refused, not read as the fill value of
    // storage nothing was written to, which their contiguous layout with no
    // address would otherwise be taken for (#2444).
    if let Some(refused) = super::dataset::storage_refusal(&header) {
        return Err(refused);
    }
    let pipeline = match body(MSG_FILTER_PIPELINE)? {
        Some(b) => FilterPipeline::decode(&b)?,
        None => FilterPipeline::default(),
    };
    // A fill value that does not decode reads as none, as it did. One shared
    // through a record that cannot be read through fails the read here, not
    // taken for none.
    let fill_default = body(MSG_FILL_VALUE)?
        .and_then(|b| fill_value_default(&b).ok())
        .flatten();
    Ok(Prepared {
        _header: header,
        dataspace,
        datatype,
        data_layout,
        pipeline,
        fill_default,
    })
}

/// The element width of `datatype`, refused when it is zero.
fn element_width(datatype: &super::datatype::Datatype) -> Result<usize, FieldglassError> {
    let elem = datatype.size as usize;
    if elem == 0 {
        return Err(FieldglassError::Parse(
            "dataset element size is zero".into(),
        ));
    }
    Ok(elem)
}

/// The region a read covers and its element count: `region`, or for a whole
/// read (`None`) the region that covers every axis, which `whole` is filled
/// with.
///
/// A whole read is held to the whole-variable budget; a region read is held
/// to the one-field bound, and the dataset it is cut from need only have an
/// element count, so that every offset in it is a number.
fn read_region<'r>(
    shape: &[u64],
    elem: usize,
    region: Option<&'r [Range<u64>]>,
    whole: &'r mut Vec<Range<u64>>,
) -> Result<(&'r [Range<u64>], usize), FieldglassError> {
    match region {
        None => {
            let total = checked_total(shape, elem)?;
            *whole = shape.iter().map(|&n| 0..n).collect();
            Ok((whole.as_slice(), total))
        }
        Some(region) => {
            let total = crate::region::element_count(shape, region)?;
            if total > 0 {
                element_count_u64(shape)?;
            }
            Ok((region, total))
        }
    }
}

/// The byte ranges a read of the dataset at `object_header_address` fetches
/// for its data (#2059): the whole dataset when `region` is `None`, as
/// [`read_dataset_values`] reads it, or `region`, as
/// [`read_dataset_region`] does.
///
/// Built by the functions the read builds its own batch with, so it is that
/// batch: the runs of a contiguous dataset, and one range for each distinct
/// stored chunk the region overlaps, in the order the read fetches them.
/// Empty for a compact dataset, whose data is in its object header, for
/// storage nothing was written to, and for an empty region. The read leaves
/// out a decompressed chunk the file's memo still holds, so it fetches this
/// plan, or less.
///
/// Refused as the read refuses: a string dataset, a region of the wrong rank
/// or past the shape, a whole dataset past the whole-variable budget or a
/// region past the field cap, a layout or chunk index the read would
/// refuse, values stored in external files (#2444), or attributes the read
/// cannot list for their fill values. Walking the chunk index and listing
/// the attributes read through `source`, as the read does: only the data is
/// planned. A filter pipeline this build cannot undo
/// is not refused here; the read fetches these bytes and then refuses.
pub(crate) fn dataset_plan<S: ByteSource + ?Sized>(
    source: &S,
    object_header_address: u64,
    probe: &Hdf5Probe,
    name: &str,
    region: Option<&[Range<u64>]>,
) -> Result<Vec<ByteRange>, FieldglassError> {
    let past_end = PastEnd::new(source, probe, name);
    let prepared = prepare(source, object_header_address, probe)?;
    // The read lists the dataset's attributes for its fill values before it
    // fetches, and refuses where they are damaged; so is the plan.
    masked_values(source, object_header_address, probe, &prepared.datatype)?;
    let shape = prepared.dataspace.dims.as_slice();
    let elem = element_width(&prepared.datatype)?;
    let mut whole = Vec::new();
    let (region, total) = read_region(shape, elem, region, &mut whole)?;
    if total == 0 {
        return Ok(Vec::new());
    }
    match &prepared.data_layout {
        DataLayout::Compact { data } => {
            check_compact(data, shape, elem)?;
            Ok(Vec::new())
        }
        DataLayout::Contiguous { address, .. } => match address {
            Some(addr) => {
                check_contiguous_end(past_end, *addr, shape, region, elem)?;
                contiguous_runs(*addr, shape, region, elem)
            }
            None => Ok(Vec::new()),
        },
        DataLayout::Chunked(chunked) => {
            check_chunked(chunked, shape, elem)?;
            let Some(read) = chunk_records(
                source,
                chunked,
                shape,
                elem,
                &prepared.pipeline,
                probe,
                past_end,
            )?
            else {
                return Ok(Vec::new());
            };
            let chunks = region_chunks(&read, chunked, shape, region)?;
            let groups: Vec<&[&ChunkRecord]> = chunks
                .chunk_by(|a, b| read.storage(a) == read.storage(b))
                .collect();
            check_groups(
                source,
                &read,
                &groups,
                &prepared.pipeline,
                &chunked.index,
                past_end,
            )?;
            Ok(groups.iter().map(|g| stored_range(g)).collect())
        }
    }
}

/// [`read_dataset_values`] (`region` is `None`) or [`read_dataset_region`].
fn read_dataset<S: ByteSource + ?Sized>(
    source: &S,
    object_header_address: u64,
    probe: &Hdf5Probe,
    name: &str,
    region: Option<&[Range<u64>]>,
) -> Result<Vec<Option<f64>>, FieldglassError> {
    let prepared = prepare(source, object_header_address, probe)?;
    read_prepared(source, object_header_address, probe, name, prepared, region)
}

/// [`read_dataset`], from the messages [`prepare`] decoded.
fn read_prepared<S: ByteSource + ?Sized>(
    source: &S,
    object_header_address: u64,
    probe: &Hdf5Probe,
    name: &str,
    prepared: Prepared,
    region: Option<&[Range<u64>]>,
) -> Result<Vec<Option<f64>>, FieldglassError> {
    let Prepared {
        _header,
        dataspace,
        datatype,
        data_layout,
        pipeline,
        fill_default,
    } = prepared;

    // `_FillValue` and CF `missing_value` *attributes* drive masking, and
    // with no `_FillValue` the type's default fill, matching classic and the
    // netCDF tools (#2496).
    let fills = masked_values(source, object_header_address, probe, &datatype)?;

    let shape: Vec<u64> = dataspace.dims.clone();
    let elem = element_width(&datatype)?;
    let mut whole = Vec::new();
    let (region, total) = read_region(&shape, elem, region, &mut whole)?;
    if total == 0 {
        return Ok(Vec::new());
    }

    // Assemble the region's raw element bytes, then decode them uniformly.
    let raw = assemble_raw(
        source,
        object_header_address,
        &data_layout,
        &shape,
        region,
        elem,
        &pipeline,
        fill_default.as_deref(),
        probe,
        PastEnd::new(source, probe, name),
    )?;

    decode_raw(&datatype, &raw, elem, total, &fills)
}

/// Decode `total` elements of `elem` bytes of `datatype` from `raw`, masking
/// any that equal one of `fills`.
fn decode_raw(
    datatype: &Datatype,
    raw: &[u8],
    elem: usize,
    total: usize,
    fills: &Masked,
) -> Result<Vec<Option<f64>>, FieldglassError> {
    // Walk `raw` by the element width rather than indexing `off..off + elem`:
    // the stride and the bound are then the same value, so an assembly that
    // returned fewer bytes than `total * elem` is caught by the length check
    // below instead of panicking on the slice.
    //
    // Whether the type is packed is decided once here, not per element: each
    // branch gets its own copy of the loop with its reader inlined (#795).
    if matches!(datatype.nc_type, NcType::Int64 | NcType::UInt64) {
        // Masked on the element's own bits, which an `f64` cannot tell from
        // their neighbors past 2^53 (#2496).
        let signed = datatype.signed;
        decode_elements_bits(
            raw,
            elem,
            total,
            fills,
            |c| datatype.element_bits(c),
            |bits| {
                if signed {
                    bits as i64 as f64
                } else {
                    bits as f64
                }
            },
        )
    } else if datatype.is_packed() {
        decode_elements(raw, elem, total, fills, |c| datatype.read_packed_f64(c))
    } else {
        decode_elements(raw, elem, total, fills, |c| datatype.read_full_width_f64(c))
    }
}

/// [`decode_elements`] for a 64-bit integer type: `read` gives each
/// element's two's-complement bits, [`Masked::contains_bits`] masks them,
/// and `widen` makes the rest `f64`.
fn decode_elements_bits(
    raw: &[u8],
    elem: usize,
    total: usize,
    fills: &Masked,
    read: impl Fn(&[u8]) -> Option<u64>,
    widen: impl Fn(u64) -> f64,
) -> Result<Vec<Option<f64>>, FieldglassError> {
    let mut out = Vec::with_capacity(total);
    let n = (raw.len() / elem).min(total);
    for block in raw[..n * elem].chunks(elem.saturating_mul(fieldglass_core::cancel::STRIDE)) {
        fieldglass_core::cancel::check()?;
        for chunk in block.chunks_exact(elem) {
            let bits = read(chunk)
                .ok_or_else(|| FieldglassError::Parse("dataset element decode failed".into()))?;
            out.push(if fills.contains_bits(bits) {
                None
            } else {
                Some(widen(bits))
            });
        }
    }
    if out.len() != total {
        return Err(FieldglassError::Parse(format!(
            "dataset assembled {} of {}",
            out.len(),
            counted(total, "element")
        )));
    }
    Ok(out)
}

/// Decode `total` elements of `elem` bytes from `raw` with `read`, masking any
/// that equal one of `fills`. Generic over the reader so the per-element loop
/// is compiled once per reader, with no dispatch inside it.
fn decode_elements(
    raw: &[u8],
    elem: usize,
    total: usize,
    fills: &Masked,
    read: impl Fn(&[u8]) -> Option<f64>,
) -> Result<Vec<Option<f64>>, FieldglassError> {
    let mut out = Vec::with_capacity(total);
    // Checked once a block of `STRIDE` elements rather than inside the
    // per-element loop, which kept that loop measurably slower (#1527).
    let n = (raw.len() / elem).min(total);
    for block in raw[..n * elem].chunks(elem.saturating_mul(fieldglass_core::cancel::STRIDE)) {
        fieldglass_core::cancel::check()?;
        for chunk in block.chunks_exact(elem) {
            let v = read(chunk)
                .ok_or_else(|| FieldglassError::Parse("dataset element decode failed".into()))?;
            out.push(if fills.in_pair(v) { None } else { Some(v) });
        }
    }
    fills.mask_rest(&mut out);
    if out.len() != total {
        return Err(FieldglassError::Parse(format!(
            "dataset assembled {} of {}",
            out.len(),
            counted(total, "element")
        )));
    }
    Ok(out)
}

/// Total element count for `shape` of `elem`-byte elements, with the same
/// overflow and budget guards the classic path applies. A rank-0 (scalar)
/// dataset has one element.
///
/// The budget counts the stored bytes as well as the output, because
/// [`assemble_raw`] holds all of them while the output is built. The file's
/// size bounds neither: a chunked dataset that stores no chunks reads whole as
/// its fill value (#847).
fn checked_total(shape: &[u64], elem: usize) -> Result<usize, FieldglassError> {
    let total_u64 = element_count_u64(shape)?;
    fieldglass_core::whole_variable_read_bytes(total_u64, elem as u64)?;
    usize::try_from(total_u64)
        .map_err(|_| FieldglassError::Parse("dataset element count exceeds usize".into()))
}

/// The element count of `shape`, refused when it does not fit a `u64`. A
/// rank-0 (scalar) dataset has one element.
fn element_count_u64(shape: &[u64]) -> Result<u64, FieldglassError> {
    shape
        .iter()
        .try_fold(1u64, |acc, &d| acc.checked_mul(d))
        .ok_or_else(|| {
            FieldglassError::Parse(format!(
                "dataset shape {} overflows",
                fieldglass_core::error::shape_words(shape)
            ))
        })
}

/// Produce the raw element bytes of `region` of the dataset (`elem` bytes for
/// each of the region's elements, in its C order) for any layout class. Parts
/// with no stored data read as the fill default (or zero).
///
/// A whole read is the region covering every axis, and reads what it always
/// did: the compact bytes, the one contiguous run, every chunk.
#[allow(clippy::too_many_arguments)]
fn assemble_raw<S: ByteSource + ?Sized>(
    source: &S,
    object_header_address: u64,
    data_layout: &DataLayout,
    shape: &[u64],
    region: &[Range<u64>],
    elem: usize,
    pipeline: &FilterPipeline,
    fill_default: Option<&[u8]>,
    probe: &Hdf5Probe,
    past_end: PastEnd<'_>,
) -> Result<Vec<u8>, FieldglassError> {
    let lens: Vec<u64> = region.iter().map(|r| r.end - r.start).collect();
    let span = byte_span(&lens, elem)?;

    match data_layout {
        DataLayout::Compact { data } => {
            // The dataset is in its object header, so it is held whole however
            // little of it is asked for, and must be all there.
            let whole = check_compact(data, shape, elem)?;
            let mut raw = vec![0u8; span];
            copy_block_elements(
                &data[..whole],
                shape,
                &vec![0; shape.len()],
                region,
                &mut raw,
                elem,
            );
            Ok(raw)
        }
        DataLayout::Contiguous { address, .. } => {
            // The region's last byte is in the file, checked before the runs
            // or the buffer are built (#997). Both are bounded only by the
            // field cap, so a few-KB file declaring a large dataset would
            // otherwise allocate hundreds of megabytes before its first read
            // found the data missing.
            if let Some(addr) = address {
                check_contiguous_end(past_end, *addr, shape, region, elem)?;
            }
            let mut raw = fill_buffer(span, elem, fill_default);
            if let Some(addr) = address {
                // The region's runs, each one range, resolved in one batch
                // before any is read as ADR-0005 asks. A whole read is one run.
                let plan = contiguous_runs(*addr, shape, region, elem)?;
                source.prefetch(&plan)?;
                let mut at = 0usize;
                for range in &plan {
                    // Once a run (#1527).
                    fieldglass_core::cancel::check()?;
                    // Each run is part of the region, whose bytes fit `raw`.
                    let len = range.len as usize;
                    let data = read_in_file(source, range.start, len, || {
                        past_end.whole(whole_bytes(shape, elem), *addr)
                    })?;
                    let Some(to) = raw.get_mut(at..at + len) else {
                        return Err(FieldglassError::Parse(
                            "contiguous runs overran the region".into(),
                        ));
                    };
                    to.copy_from_slice(&data);
                    at += len;
                }
            }
            Ok(raw)
        }
        DataLayout::Chunked(chunked) => assemble_chunked(
            source,
            object_header_address,
            chunked,
            shape,
            region,
            elem,
            pipeline,
            fill_default,
            probe,
            past_end,
        ),
    }
}

/// Total byte size of a dataset (`product(shape) * elem`), overflow-checked.
fn byte_span(shape: &[u64], elem: usize) -> Result<usize, FieldglassError> {
    shape
        .iter()
        .try_fold(elem, |acc, &d| acc.checked_mul(usize::try_from(d).ok()?))
        .ok_or_else(|| FieldglassError::Parse("dataset byte size overflows usize".into()))
}

/// Refuse a data layout that cannot hold the dataset its dataspace and
/// datatype describe, `shape` of `elem`-byte elements (#2403). Checked when
/// the dataset is listed, which leaves it out, and before every read of it,
/// which refuses with the same words:
///
/// - a compact layout whose inline data is shorter than the dataset;
/// - a contiguous layout whose storage is allocated, and smaller than the
///   dataset. The format gives its size as "the size allocated to store the
///   raw data" (HDF5 file format specification 4.0, IV.A.3.i), so a read past
///   it would take another object's bytes as values. libhdf5 2.0.0 does not
///   check this field, and reads past it: a known divergence;
/// - a chunked layout whose rank or element size is not the dataset's.
///
/// A layout whose storage is not allocated reads as the fill value, so its
/// size is not checked.
pub(crate) fn check_layout(
    layout: &DataLayout,
    shape: &[u64],
    elem: usize,
) -> Result<(), FieldglassError> {
    match layout {
        DataLayout::Compact { data } => check_compact(data, shape, elem).map(drop),
        DataLayout::Contiguous {
            address: Some(_),
            size,
        } => {
            // In `u128`, so a shape whose size passes `u64` is refused as
            // larger than any storage rather than wrapped.
            let needed = shape
                .iter()
                .try_fold(elem as u128, |acc, &d| acc.checked_mul(u128::from(d)));
            match needed {
                Some(needed) if needed <= u128::from(*size) => Ok(()),
                _ => Err(FieldglassError::Parse(format!(
                    "contiguous storage of {counted_a} is smaller than the dataset, {}",
                    match needed {
                        Some(n) => counted_u128(n),
                        None => "past 2^128 bytes".to_string(),
                    },
                    counted_a = counted(*size, "byte"),
                ))),
            }
        }
        DataLayout::Contiguous { address: None, .. } => Ok(()),
        DataLayout::Chunked(chunked) => check_chunked(chunked, shape, elem),
    }
}

/// `n` bytes, worded as [`counted`] words a count.
fn counted_u128(n: u128) -> String {
    if n == 1 {
        "1 byte".to_string()
    } else {
        format!("{n} bytes")
    }
}

/// The bytes a compact dataset of `shape` holds, refused when its inline
/// `data` is shorter.
fn check_compact(data: &[u8], shape: &[u64], elem: usize) -> Result<usize, FieldglassError> {
    let whole = byte_span(shape, elem)?;
    if data.len() < whole {
        return Err(FieldglassError::Parse(format!(
            "compact dataset holds {counted_a}, needs {whole}",
            counted_a = counted(data.len(), "byte")
        )));
    }
    Ok(whole)
}

/// Refuse a `region` of the contiguous data at `addr` whose last byte is past
/// the end of `source`.
///
/// Checked before the runs or the read's buffer are built (#997). Both are
/// bounded only by the field cap, so a few-KB file declaring a large dataset
/// would otherwise allocate hundreds of megabytes before its first read found
/// the data missing.
fn check_contiguous_end(
    past_end: PastEnd<'_>,
    addr: u64,
    shape: &[u64],
    region: &[Range<u64>],
    elem: usize,
) -> Result<(), FieldglassError> {
    // An empty region ends at element 0, so at `addr`, and reads nothing.
    let end = crate::region::end(shape, region)
        .and_then(|n| n.checked_mul(elem as u64))
        .and_then(|n| addr.checked_add(n));
    if end.is_none_or(|end| end > past_end.size) {
        return Err(past_end.whole(whole_bytes(shape, elem), addr));
    }
    Ok(())
}

/// The byte ranges of `region` of the contiguous data at `addr`: one range
/// per run of the region, in its C order.
fn contiguous_runs(
    addr: u64,
    shape: &[u64],
    region: &[Range<u64>],
    elem: usize,
) -> Result<Vec<ByteRange>, FieldglassError> {
    let overflow = || FieldglassError::Parse("contiguous data offset overflows u64".into());
    let elem_u64 = elem as u64;
    crate::region::runs(shape, region)?
        .into_iter()
        .map(|(offset, len)| {
            let start = offset
                .checked_mul(elem_u64)
                .and_then(|o| addr.checked_add(o))
                .ok_or_else(overflow)?;
            let len = len.checked_mul(elem_u64).ok_or_else(overflow)?;
            Ok(ByteRange::new(start, len))
        })
        .collect()
}

/// A `span`-byte buffer pre-filled with the dataset's fill default, repeated per
/// element. Falls back to zeros when no usable fill default is present.
fn fill_buffer(span: usize, elem: usize, fill_default: Option<&[u8]>) -> Vec<u8> {
    match fill_default {
        Some(fill) if fill.len() == elem && fill.iter().any(|&b| b != 0) => {
            let mut raw = Vec::with_capacity(span);
            while raw.len() < span {
                raw.extend_from_slice(fill);
            }
            raw.truncate(span);
            raw
        }
        _ => vec![0u8; span],
    }
}

/// A chunked dataset's layout checked against its shape and element width,
/// before anything is allocated for it.
fn check_chunked(
    chunked: &ChunkedLayout,
    shape: &[u64],
    elem: usize,
) -> Result<(), FieldglassError> {
    let rank = shape.len();
    if chunked.chunk_dims.len() != rank {
        return Err(FieldglassError::Parse(format!(
            "chunk rank {} disagrees with dataset rank {rank}",
            chunked.chunk_dims.len()
        )));
    }
    if chunked.element_size as usize != elem {
        return Err(FieldglassError::Parse(format!(
            "chunk element size {} disagrees with datatype size {elem}",
            chunked.element_size
        )));
    }
    Ok(())
}

/// A chunked dataset's chunk records and what reading one takes: the shape
/// and decoded size of a chunk, and the filter-mask bits the pipeline has.
struct ChunkRead {
    chunk_shape: Vec<u64>,
    chunk_bytes: usize,
    pipeline_bits: u32,
    records: std::sync::Arc<Vec<ChunkRecord>>,
}

impl ChunkRead {
    /// A stored chunk: its address, stored size, and the filters it skipped
    /// among the pipeline's own (#888). Records at different origins that
    /// agree on this name one stored chunk.
    fn storage(&self, c: &ChunkRecord) -> (u64, u32, u32) {
        (c.address, c.size, c.filter_mask & self.pipeline_bits)
    }
}

/// Gather a chunked dataset's chunk records from whichever chunk index the
/// layout uses, or `None` when the index holds none, and the dataset reads
/// as all fill.
///
/// The four traversed indexes (B-tree v1/v2, fixed and extensible array) are
/// memoized on the probe by `(index address, rank)`: re-decoding a variable
/// must not re-walk its chunk index (#414). Single-chunk and implicit are
/// computed from the layout message itself, so there is nothing to remember.
fn chunk_records<S: ByteSource + ?Sized>(
    source: &S,
    chunked: &ChunkedLayout,
    shape: &[u64],
    elem: usize,
    pipeline: &FilterPipeline,
    probe: &Hdf5Probe,
    past_end: PastEnd<'_>,
) -> Result<Option<ChunkRead>, FieldglassError> {
    let osize = probe.offset_size;
    let rank = shape.len();
    // A zero chunk edge is malformed; reject it up front so the chunk-grid math
    // (which divides by each chunk edge) can't divide by zero.
    if chunked.chunk_dims.contains(&0) {
        return Err(FieldglassError::Parse(
            "chunked layout has a zero-length chunk dimension".into(),
        ));
    }
    let chunk_shape: Vec<u64> = chunked.chunk_dims.iter().map(|&d| u64::from(d)).collect();
    let chunk_bytes = chunk_byte_size(&chunk_shape, elem, !pipeline.filters.is_empty())?;

    // Every chunk index resolves to the same per-chunk record; only the way the
    // records are located differs.
    let records: std::sync::Arc<Vec<ChunkRecord>> = match &chunked.index {
        ChunkIndex::BTreeV1(None)
        | ChunkIndex::SingleChunk(None)
        | ChunkIndex::Implicit(None)
        | ChunkIndex::FixedArray(None)
        | ChunkIndex::ExtensibleArray(None)
        | ChunkIndex::V2Btree(None) => return Ok(None),
        ChunkIndex::BTreeV1(Some(addr)) => {
            probe.cache().chunk_records(source, *addr, rank, || {
                let max_entries = super::btree_k(source, probe)?.chunk_node_max();
                collect_chunks(source, *addr, rank, osize, max_entries)
            })?
        }
        ChunkIndex::SingleChunk(Some(single)) => {
            // Checked before it is narrowed, so a filtered size past 4 GiB is
            // too large, as a smaller one past the cap is below, rather than
            // a size that does not fit the record.
            // In the file first, so a size past the end of a buffer is
            // corrupt rather than too large (#1017).
            if let Some(stored) = single.filtered_size {
                within_file(source, single.address, stored, "filtered chunk")
                    .map_err(|_| past_end.whole(Some(stored), single.address))?;
                super::filter::check_stored_chunk_size(
                    pipeline,
                    single.filter_mask,
                    chunk_bytes,
                    stored,
                )?;
            }
            let size = single
                .filtered_size
                .unwrap_or(chunk_bytes as u64)
                .try_into()
                .map_err(|_| FieldglassError::Parse("single-chunk size exceeds u32".into()))?;
            std::sync::Arc::new(vec![ChunkRecord {
                address: single.address,
                size,
                filter_mask: single.filter_mask,
                offset: vec![0u64; rank],
            }])
        }
        ChunkIndex::Implicit(Some(base)) => {
            // An implicit index is only ever written for unfiltered chunks; a
            // filter pipeline on such a dataset is malformed, and treating its
            // full-size chunks as filtered would mis-decode them.
            if !pipeline.filters.is_empty() {
                return Err(FieldglassError::Parse(
                    "HDF5 implicit chunk index cannot carry a filter pipeline".into(),
                ));
            }
            std::sync::Arc::new(collect_implicit_chunks(
                source,
                *base,
                shape,
                &chunked.chunk_dims,
                chunk_bytes,
                past_end,
            )?)
        }
        ChunkIndex::FixedArray(Some(addr)) => {
            probe.cache().chunk_records(source, *addr, rank, || {
                collect_fixed_array_chunks(
                    source,
                    *addr,
                    shape,
                    &chunked.chunk_dims,
                    chunk_bytes,
                    probe.offset_size,
                    probe.length_size,
                )
            })?
        }
        ChunkIndex::ExtensibleArray(Some(addr)) => {
            probe.cache().chunk_records(source, *addr, rank, || {
                collect_extensible_array_chunks(
                    source,
                    *addr,
                    shape,
                    &chunked.chunk_dims,
                    chunk_bytes,
                    probe.offset_size,
                    probe.length_size,
                )
            })?
        }
        ChunkIndex::V2Btree(Some(addr)) => {
            probe.cache().chunk_records(source, *addr, rank, || {
                collect_v2_btree_chunks(
                    source,
                    *addr,
                    &chunked.chunk_dims,
                    chunk_bytes,
                    probe.offset_size,
                    probe.length_size,
                )
            })?
        }
    };
    let pipeline_bits = match pipeline.filters.len() {
        n if n >= 32 => u32::MAX,
        n => (1u32 << n) - 1,
    };
    Ok(Some(ChunkRead {
        chunk_shape,
        chunk_bytes,
        pipeline_bits,
        records,
    }))
}

/// The records of the chunks `region` overlaps, sorted so that records naming
/// one stored chunk sit together ([`ChunkRead::storage`]), in origin order
/// within each.
///
/// The one place in the HDF5 reader where ADR-0005's *strong* form holds:
/// once the chunk index has been walked, every chunk's address and size is
/// known, so the region is one batch resolve followed by reads. The walk that
/// produced the records could not be planned — that is the weak form, and
/// why the traversal issues none.
///
/// Records at different origins may name the same stored chunk: nothing in
/// the format forbids it, and libhdf5 reads such a file. Each stored chunk is
/// read and reversed once and placed at every origin that names it, so the
/// cost is the distinct stored chunks, not the records (#837). The sort is
/// stable, so a group keeps its records in origin order.
fn region_chunks<'r>(
    read: &'r ChunkRead,
    chunked: &ChunkedLayout,
    shape: &[u64],
    region: &[Range<u64>],
) -> Result<Vec<&'r ChunkRecord>, FieldglassError> {
    let mut chunks = chunks_in_region(
        &read.records,
        shape,
        region,
        &chunked.chunk_dims,
        read.pipeline_bits,
    )?;
    chunks.sort_by_key(|c| read.storage(c));
    Ok(chunks)
}

/// The bytes a read fetches for one stored chunk: the group of records that
/// name it, all at one address and of one stored size.
fn stored_range(group: &[&ChunkRecord]) -> ByteRange {
    ByteRange::new(group[0].address, u64::from(group[0].size))
}

/// Check the stored chunks `groups` names, one group of records per stored
/// chunk, before any is planned or read.
fn check_groups<S: ByteSource + ?Sized>(
    source: &S,
    read: &ChunkRead,
    groups: &[&[&ChunkRecord]],
    pipeline: &FilterPipeline,
    index: &ChunkIndex,
    past_end: PastEnd<'_>,
) -> Result<(), FieldglassError> {
    let pipeline_bits = read.pipeline_bits;
    let chunk_bytes = read.chunk_bytes;
    // A stored chunk is its address (#888). The filter mask is compared only
    // over the filters this pipeline has: `reverse` reads no other bit, so
    // masks that differ above them name the same decode. Records at one address
    // that still disagree, on stored size or on a filter actually applied,
    // would each decode the same bytes differently, and reading each is the
    // records-times-chunk-size cost again; the index is refused (ADR-0013).
    if let Some(pair) = groups
        .windows(2)
        .find(|pair| pair[0][0].address == pair[1][0].address)
    {
        let (a, b) = (pair[0][0], pair[1][0]);
        return Err(FieldglassError::Parse(format!(
            "chunk index names the stored chunk at {} twice with different storage \
             (size {} and {}, filter mask {:#x} and {:#x})",
            a.address,
            a.size,
            b.size,
            a.filter_mask & pipeline_bits,
            b.filter_mask & pipeline_bits
        )));
    }
    let filtered = !pipeline.filters.is_empty();
    // A chunk a filter will run on is decoded whole, so one too large to hold
    // is refused here, before any chunk is read or inflated (#970). Its
    // dimensions are the file's own and may dwarf the dataset: a 55 KB file
    // can declare a gigabyte chunk. A chunk every filter skipped is read at
    // its stored size, as an unfiltered one is, and an unstored one is fill,
    // so neither is refused.
    if filtered
        && groups
            .iter()
            .any(|g| g[0].filter_mask & pipeline_bits != pipeline_bits)
    {
        super::filter::check_chunk_size(&read.chunk_shape, chunk_bytes)?;
    }
    // A chunk no filter runs on is its stored bytes, so a stored size other
    // than one chunk's is refused here, before it is planned or read (#997).
    // A chunk a filter runs on is read whole at its stored size, so one stored
    // past what its pipeline could make of the decoded ceiling is refused here
    // too, once it is known to lie in the file: past the end of a buffer it
    // is corrupt, not too large (#1016, #1017). Without either check a size
    // the index states would be fetched, bounded only by the size the source
    // declares.
    for g in groups {
        let mask = g[0].filter_mask & pipeline_bits;
        if filtered && mask != pipeline_bits {
            let stored = u64::from(g[0].size);
            within_file(source, g[0].address, stored, "filtered chunk")
                .map_err(|_| past_end.chunk(index, g[0].address, stored))?;
            super::filter::check_stored_chunk_size(pipeline, mask, chunk_bytes, stored)?;
        } else if u64::from(g[0].size) != chunk_bytes as u64 {
            return Err(FieldglassError::Parse(format!(
                "chunk stored as {counted_a}, expected {chunk_bytes}",
                counted_a = counted(g[0].size, "byte")
            )));
        } else {
            // Read at its stored size too, so one past the end of the file is
            // refused before the batch is fetched, by the read and the plan
            // alike (#2059).
            let stored = u64::from(g[0].size);
            within_file(source, g[0].address, stored, "chunk")
                .map_err(|_| past_end.chunk(index, g[0].address, stored))?;
        }
    }
    Ok(())
}

/// Assemble `region` of a chunked dataset: gather its chunk records from
/// whichever chunk index the layout uses, reverse the filters of each chunk the
/// region overlaps, and copy its part of the region into the row-major output.
/// Unstored parts keep the fill default.
#[allow(clippy::too_many_arguments)]
fn assemble_chunked<S: ByteSource + ?Sized>(
    source: &S,
    object_header_address: u64,
    chunked: &ChunkedLayout,
    shape: &[u64],
    region: &[Range<u64>],
    elem: usize,
    pipeline: &FilterPipeline,
    fill_default: Option<&[u8]>,
    probe: &Hdf5Probe,
    past_end: PastEnd<'_>,
) -> Result<Vec<u8>, FieldglassError> {
    check_chunked(chunked, shape, elem)?;
    let lens: Vec<u64> = region.iter().map(|r| r.end - r.start).collect();
    let span = byte_span(&lens, elem)?;
    let mut raw = fill_buffer(span, elem, fill_default);

    // An unallocated index leaves the buffer as all fill.
    let Some(read) = chunk_records(source, chunked, shape, elem, pipeline, probe, past_end)? else {
        return Ok(raw);
    };
    let ChunkRead {
        chunk_bytes,
        pipeline_bits,
        ..
    } = read;
    let chunks = region_chunks(&read, chunked, shape, region)?;
    let groups: Vec<&[&ChunkRecord]> = chunks
        .chunk_by(|a, b| read.storage(a) == read.storage(b))
        .collect();
    check_groups(source, &read, &groups, pipeline, &chunked.index, past_end)?;
    let chunk_shape = &read.chunk_shape;
    let filtered = !pipeline.filters.is_empty();
    // A filtered chunk the file's memo still holds decompressed is not read
    // again (#939): a time scrub over chunks that span several planes would
    // otherwise inflate each chunk once per frame. Those are left out of the
    // plan, so the batch names exactly the chunks that will be read.
    // A chunk under the memo's floor is never held, so it is not looked up
    // either: a file of a million tiny chunks pays no lock per chunk.
    let memoized = filtered && chunk_bytes >= MIN_KEPT_CHUNK_BYTES;
    let key = |c: &ChunkRecord| -> ExpandedKey {
        (
            object_header_address,
            c.address,
            c.size,
            c.filter_mask & pipeline_bits,
        )
    };
    let held: Vec<Option<std::sync::Arc<Vec<u8>>>> = groups
        .iter()
        .map(|g| {
            memoized
                .then(|| probe.cache().expanded_chunk(source, key(g[0])))
                .flatten()
        })
        .collect();
    let plan: Vec<ByteRange> = groups
        .iter()
        .zip(&held)
        .filter(|(_, hit)| hit.is_none())
        .map(|(g, _)| stored_range(g))
        .collect();
    source.prefetch(&plan)?;

    for (group, hit) in groups.into_iter().zip(held) {
        // Once a chunk (#1527).
        fieldglass_core::cancel::check()?;
        let chunk = group[0];
        let expanded = match hit {
            Some(hit) => hit,
            None => {
                let stored = read_at(source, chunk.address, chunk.size as usize)?;
                let expanded = if filtered {
                    let mask = chunk.filter_mask & pipeline_bits;
                    pipeline.reverse(stored.into_owned(), mask, elem, chunk_bytes)?
                } else {
                    stored.into_owned()
                };
                // Exactly one chunk, not at least one: the copy reads only the
                // first `chunk_bytes`, so a longer result would be cut
                // silently, and a chunk that decodes to the wrong length is
                // corrupt whichever way it is wrong. This is also the check
                // that stands behind szip's size prefix when a
                // length-changing filter precedes it. A held chunk passed it
                // when it was kept.
                if expanded.len() != chunk_bytes {
                    return Err(FieldglassError::Parse(format!(
                        "chunk decoded to {counted_a}, expected {chunk_bytes}",
                        counted_a = counted(expanded.len(), "byte")
                    )));
                }
                let expanded = std::sync::Arc::new(expanded);
                if memoized {
                    probe
                        .cache()
                        .keep_expanded_chunk(source, key(chunk), &expanded);
                }
                expanded
            }
        };
        // Only the part of the chunk inside the region is walked, one
        // contiguous run along the last dimension at a time (#837): a chunk
        // may legally be far larger than the dataset, and the region lies
        // inside the shape, so the part past an edge is never copied.
        for record in group {
            copy_block_elements(
                &expanded,
                chunk_shape,
                &record.offset,
                region,
                &mut raw,
                elem,
            );
        }
    }
    Ok(raw)
}

/// The bytes one chunk of `chunk_shape` holds, at `elem` bytes an element.
///
/// A product past `usize` is a chunk no read here could hold. For a filtered
/// chunk, which is decoded whole, that is the same refusal
/// [`check_chunk_size`](super::filter::check_chunk_size) makes, a valid file
/// asked for too much: so on `wasm32`, where a chunk of 2^32 values already
/// overflows, it is still `FieldTooLarge` or `ChunkTooLarge` rather than a
/// parse error (#970). An unfiltered chunk is read at its stored size, so its
/// overflow stays a parse error, as before.
fn chunk_byte_size(
    chunk_shape: &[u64],
    elem: usize,
    filtered: bool,
) -> Result<usize, FieldglassError> {
    let elements = chunk_shape
        .iter()
        .try_fold(1usize, |acc, &d| acc.checked_mul(usize::try_from(d).ok()?));
    let Some(elements) = elements else {
        if filtered {
            // Past `usize`, so past the field cap on every target.
            fieldglass_core::array::field_element_count(chunk_shape)?;
        }
        return Err(FieldglassError::Parse(
            "chunk element count overflows usize".into(),
        ));
    };
    elements.checked_mul(elem).ok_or_else(|| {
        if filtered {
            let bytes = chunk_shape
                .iter()
                .fold(elem as u64, |acc, &d| acc.saturating_mul(d));
            super::filter::chunk_too_large(bytes)
        } else {
            FieldglassError::Parse("chunk byte size overflows usize".into())
        }
    })
}

/// One leaf entry of a version-1 chunk B-tree: where a chunk lives and the
/// element-space offset of its origin.
#[derive(Debug)]
pub(crate) struct ChunkRecord {
    address: u64,
    size: u32,
    filter_mask: u32,
    /// Element-space origin per dataset dimension (length `rank`).
    offset: Vec<u64>,
}

/// Walk the version-1 B-tree at `addr` (node type 1) and collect every leaf
/// chunk record. Iterative with an explicit work-list. Past
/// [`MAX_BTREE_NODES`] node names, or chunks collected, it stops with a
/// [`past_limit`] refusal, which says the file may be fine or damaged
/// (#2508); a node named by two parents counts twice. A node holding
/// more than `max_entries` (2K, Indexed Storage Internal Node K) is refused
/// (#920).
///
/// A child must sit one level below its parent, as
/// [`check_btree_v1_level`] holds it, which also ends every cycle (#2126).
///
/// Each node is read once. A node that a second parent names, at the level
/// that parent expects, is skipped: its records are already collected, and
/// the copies it would add are identical records, which ADR-0013 rule 1
/// reads once anyway. The walk is linear in the distinct nodes, not in the
/// paths to them, which a few shared nodes multiply into millions (#2126).
fn collect_chunks<S: ByteSource + ?Sized>(
    source: &S,
    addr: u64,
    rank: usize,
    osize: u8,
    max_entries: usize,
) -> Result<Vec<ChunkRecord>, FieldglassError> {
    let o = osize as usize;
    // Key = chunk size (4) + filter mask (4) + (rank+1) 8-byte offsets.
    let key_offsets = rank + 1;
    let mut out = Vec::new();
    // Each node to visit, with the level its parent expects it at. The root
    // may sit at any level.
    let mut pending: Vec<(u64, Option<u8>)> = vec![(addr, None)];
    // Every node already read, with its level.
    let mut read: HashMap<u64, u8> = HashMap::new();
    let mut visited = 0usize;
    while let Some((node_addr, expected)) = pending.pop() {
        visited += 1;
        if visited > MAX_BTREE_NODES {
            return Err(past_limit(
                "nodes named in one HDF5 chunk B-tree",
                MAX_BTREE_NODES as u64,
            ));
        }
        if let Some(&level) = read.get(&node_addr) {
            check_btree_v1_level("chunk B-tree", level, expected)?;
            continue;
        }
        let mut cur = FileCursor::at(source, node_addr)?;
        cur.tag(SIG_BTREE_V1)?;
        let node_type = cur.byte()?;
        if node_type != 1 {
            return Err(FieldglassError::Parse(format!(
                "expected B-tree v1 chunk node, got node type {node_type}"
            )));
        }
        let level = cur.byte()?;
        check_btree_v1_level("chunk B-tree", level, expected)?;
        read.insert(node_addr, level);
        let entries = cur.u16()? as usize;
        if entries > max_entries {
            return Err(FieldglassError::Parse(format!(
                "chunk B-tree node holds {entries} entries, more than 2K = {max_entries}"
            )));
        }
        cur.skip(2 * o)?; // left + right sibling addresses
        for _ in 0..entries {
            let size = cur.uint(4)? as u32;
            let filter_mask = cur.uint(4)? as u32;
            let mut offset = Vec::with_capacity(rank);
            for d in 0..key_offsets {
                let v = cur.uint(8)?;
                if d < rank {
                    offset.push(v);
                }
            }
            let child = cur.uint(o)?;
            if level == 0 {
                if out.len() >= MAX_BTREE_NODES {
                    return Err(past_limit(
                        "chunks in one HDF5 chunk B-tree",
                        MAX_BTREE_NODES as u64,
                    ));
                }
                out.push(ChunkRecord {
                    address: child,
                    size,
                    filter_mask,
                    offset,
                });
            } else {
                pending.push((child, Some(level - 1)));
            }
        }
    }
    Ok(out)
}

/// Collect chunk records from a version-4 Implicit index (chunk index type 2).
/// This index has no on-disk structure at all: for a fixed-shape, early-
/// allocated, unfiltered dataset libhdf5 allocates every chunk of the chunk grid
/// contiguously from `base`, in row-major chunk order. Chunk `i` therefore lives
/// at `base + i * chunk_bytes`, is exactly `chunk_bytes` long, and is always
/// present (no undefined-address holes and no per-chunk filter mask).
fn collect_implicit_chunks<S: ByteSource + ?Sized>(
    source: &S,
    base: u64,
    shape: &[u64],
    chunk_dims: &[u32],
    chunk_bytes: usize,
    past_end: PastEnd<'_>,
) -> Result<Vec<ChunkRecord>, FieldglassError> {
    // Row-major chunk grid: ceil(shape / chunk) per dimension. Every cell is an
    // allocated chunk, so every chunk lies in the file. A grid past the cap
    // whose chunks run past the file's end is damage, checked before the cap
    // (#1017, #2508). Inside the cap the chunks are checked one by one as they
    // are read, so a region clear of a cut chunk still reads.
    let (grid, stated) = chunk_grid(shape, chunk_dims);
    // Every chunk's bytes; `None` past `u64`, where `stated` saturates too.
    let all = stated
        .checked_mul(chunk_bytes as u64)
        .filter(|_| stated < u64::MAX);
    if stated > MAX_BTREE_NODES as u64 {
        within_file(
            source,
            base,
            all.unwrap_or(u64::MAX),
            "implicit chunk index's chunks",
        )
        .map_err(|_| past_end.all_chunks(all, base))?;
    }
    let grid_count = grid_within_limit(stated, "chunks in one HDF5 implicit chunk index")? as u64;

    let size = u32::try_from(chunk_bytes)
        .map_err(|_| FieldglassError::Parse("implicit chunk size exceeds u32".into()))?;
    let chunk_bytes = chunk_bytes as u64;

    let mut out = Vec::with_capacity(grid_count as usize);
    for i in 0..grid_count {
        let address = i
            .checked_mul(chunk_bytes)
            .and_then(|off| base.checked_add(off))
            .ok_or_else(|| past_end.all_chunks(all, base))?;
        out.push(ChunkRecord {
            address,
            size,
            filter_mask: 0,
            offset: chunk_offset_from_linear(i, &grid, chunk_dims),
        });
    }
    Ok(out)
}

/// The row-major chunk grid of a dataset, `ceil(shape / chunk)` per dimension,
/// and its cell count, saturated at `u64::MAX`. Nothing is sized from it
/// until [`grid_within_limit`] holds it to the cap.
fn chunk_grid(shape: &[u64], chunk_dims: &[u32]) -> (Vec<u64>, u64) {
    let grid: Vec<u64> = shape
        .iter()
        .zip(chunk_dims)
        .map(|(&s, &c)| s.div_ceil(u64::from(c)))
        .collect();
    let count = grid.iter().fold(1u64, |acc, &n| acc.saturating_mul(n));
    (grid, count)
}

/// A chunk grid's `count`, refused past [`MAX_BTREE_NODES`] chunks as a
/// [`past_limit_stating`] naming `what` and the count.
///
/// The three indexes computed from the grid rather than walked (implicit,
/// fixed and extensible array) take their record count from it, so it is the
/// number that sizes their allocations and loops. A whole read used to meet
/// the whole-variable budget first, which bounded the shape and with it the
/// grid; a region read does not, so the grid is bounded here, at the cap the
/// B-tree walk holds its record count to (#939 review). The cap is a `usize`,
/// so the count is exact on a 32-bit target.
///
/// The shape and the chunk dimensions are both stated, so a valid file and a
/// damaged one can each pass it, and the refusal says the file may be either
/// (#2508). Each index runs the checks that can show damage first.
fn grid_within_limit(count: u64, what: &'static str) -> Result<usize, FieldglassError> {
    if count > MAX_BTREE_NODES as u64 {
        return Err(past_limit_stating(what, MAX_BTREE_NODES as u64, count));
    }
    Ok(count as usize)
}

/// Fixed Array header / data-block signatures (v4 chunk index type 3).
const SIG_FIXED_ARRAY_HEADER: &[u8; 4] = b"FAHD";
const SIG_FIXED_ARRAY_DBLOCK: &[u8; 4] = b"FADB";

/// A Fixed Array header's fields (HDF5 file format specification 4.0, VII.C
/// "The Fixed Array Index"), read once the header's checksum is checked.
/// Shared by the read and the listing's filter probe, so neither takes a
/// field the checksum does not vouch for (#2518).
struct FixedArrayHeader {
    /// 0 for unfiltered chunks, 1 for filtered ones.
    client_id: u8,
    /// Bytes in one entry.
    entry_size: usize,
    /// Entries per data-block page, as a power of two.
    page_bits: u8,
    /// Entries in the array, one per chunk.
    num_entries: u64,
    /// The data block's address.
    dblock_addr: u64,
}

impl FixedArrayHeader {
    /// Refuse, as damage, a data block whose prefix (signature, version,
    /// client id, header address), entries and checksum run past the end of
    /// the file: the least it takes, paged or not, as a page adds a checksum
    /// to the entries it holds. Checked before the entry count meets the cap
    /// (#1017, #2508).
    fn entries_within_file<S: ByteSource + ?Sized>(
        &self,
        source: &S,
        o: usize,
    ) -> Result<(), FieldglassError> {
        let least = self
            .num_entries
            .checked_mul(self.entry_size as u64)
            .and_then(|n| n.checked_add(4 + 1 + 1 + o as u64 + 4))
            .unwrap_or(u64::MAX);
        within_file(source, self.dblock_addr, least, "Fixed Array data block")
    }

    /// Signature, version, client id, entry size, page bits, the entry count
    /// (`l`), the data block's address (`o`), then the checksum.
    fn read<S: ByteSource + ?Sized>(
        source: &S,
        addr: u64,
        o: usize,
        l: usize,
    ) -> Result<Self, FieldglassError> {
        let mut h = FileCursor::at(source, addr)?;
        let checksum = checked_block(&mut h, 8 + l + o, "Fixed Array header");
        h.tag(SIG_FIXED_ARRAY_HEADER)?;
        // Only version 0 is defined, so a higher one may be a newer edition.
        h.version("Fixed Array header", 0, 0)?;
        checksum?;
        let client_id = h.byte()?;
        if client_id > 1 {
            // Only 0 (unfiltered chunks) and 1 (filtered chunks) are defined for a
            // dataset-chunk Fixed Array (HDF5 file format specification 4.0, VII.C); anything
            // else is damage (#2340).
            return Err(FieldglassError::Parse(format!(
                "Fixed Array client id {client_id} is not one the format defines (0 or 1)"
            )));
        }
        Ok(Self {
            client_id,
            entry_size: h.byte()? as usize,
            page_bits: h.byte()?,
            num_entries: h.uint(l)?,
            dblock_addr: h.uint(o)?,
        })
    }

    /// Entries in one data-block page, `2^page_bits`, saturated.
    fn page_entries(&self) -> u64 {
        1u64.checked_shl(u32::from(self.page_bits))
            .unwrap_or(u64::MAX)
    }

    /// Whether the data block is paged: more entries than one page holds
    /// (libhdf5 `H5FA__dblock_alloc`).
    fn paged(&self) -> bool {
        self.num_entries > self.page_entries()
    }

    /// Refuse, as damage, a data block whose prefix is not one: its
    /// signature, version and client id, read without its checksum, which
    /// covers every entry. Checked before the entry count meets the cap, as
    /// a block that is not a data block shows damage at any count (#2508).
    fn check_data_block_prefix<S: ByteSource + ?Sized>(
        &self,
        source: &S,
    ) -> Result<(), FieldglassError> {
        let mut d = FileCursor::at(source, self.dblock_addr)?;
        d.tag(SIG_FIXED_ARRAY_DBLOCK)?;
        d.version("Fixed Array data block", 0, 0)?;
        check_client_id(&mut d, self.client_id, "Fixed Array data block")?;
        Ok(())
    }

    /// A cursor at the first element of the unpaged data block, once the
    /// block's checksum is checked: signature, version, client id, header
    /// address, the elements, then the checksum. The block's client id must
    /// be its header's (#2291).
    fn data_block<'s, S: ByteSource + ?Sized>(
        &self,
        source: &'s S,
        o: usize,
    ) -> Result<FileCursor<'s, S>, FieldglassError> {
        let elements = usize::try_from(self.num_entries)
            .ok()
            .and_then(|n| n.checked_mul(self.entry_size))
            .ok_or_else(|| FieldglassError::Parse("Fixed Array data block is too large".into()))?;
        let mut d = FileCursor::at(source, self.dblock_addr)?;
        let checksum = checked_block(&mut d, 6 + o + elements, "Fixed Array data block");
        d.tag(SIG_FIXED_ARRAY_DBLOCK)?;
        d.version("Fixed Array data block", 0, 0)?;
        checksum?;
        check_client_id(&mut d, self.client_id, "Fixed Array data block")?;
        d.skip(o)?; // header back-pointer address
        Ok(d)
    }

    /// Hand each entry the data block stores to `entry`, in order, with its
    /// index and a cursor at it, once the checksum that covers it is checked
    /// (#2518, #2531). The caller has held the entry count to the cap.
    ///
    /// An unpaged block is the prefix, the header address, every entry and a
    /// checksum ([`Self::data_block`]). A paged one (HDF5 file format
    /// specification 4.0, VII.C, "Fixed Array Data Block" and "Fixed Array
    /// Data Block Page") ends its prefix instead in a page-init bitmap, one
    /// bit per page, page 0 in the high bit of the first byte (libhdf5
    /// `H5VM_bit_get`), and a checksum of the prefix. The pages follow it in
    /// order, each of `2^page_bits` entries and the last of what remains,
    /// each followed by a checksum of its entries (libhdf5
    /// `H5FA__dblock_alloc`, `H5FA_get`). A page whose bit is clear was never
    /// written: it is skipped, its checksum unchecked and its entries unread,
    /// so its chunks are unallocated and read as fill, as libhdf5 reads them.
    ///
    /// At most `pages` written pages are read, an unpaged block counting as
    /// one: the filter probe reads the first.
    fn read_entries<'s, S, F>(
        &self,
        source: &'s S,
        o: usize,
        pages: usize,
        mut entry: F,
    ) -> Result<(), FieldglassError>
    where
        S: ByteSource + ?Sized,
        F: FnMut(u64, &mut FileCursor<'s, S>) -> Result<(), FieldglassError>,
    {
        if !self.paged() {
            let mut d = self.data_block(source, o)?;
            for i in 0..self.num_entries {
                entry(i, &mut d)?;
            }
            return Ok(());
        }
        let too_large = || FieldglassError::Parse("Fixed Array data block is too large".into());
        // Paged, so a page holds fewer entries than the array, which the cap
        // bounds: every size below fits.
        let per_page = self.page_entries();
        let npages = self.num_entries.div_ceil(per_page);
        let bitmap_len = usize::try_from(npages.div_ceil(8)).map_err(|_| too_large())?;
        let prefix = 6 + o + bitmap_len;
        let mut d = FileCursor::at(source, self.dblock_addr)?;
        let checksum = checked_block(&mut d, prefix, "Fixed Array data block");
        d.tag(SIG_FIXED_ARRAY_DBLOCK)?;
        d.version("Fixed Array data block", 0, 0)?;
        checksum?;
        check_client_id(&mut d, self.client_id, "Fixed Array data block")?;
        d.skip(o)?; // header back-pointer address
        let bitmap = d.take(bitmap_len)?.to_vec();
        let stride = per_page
            .checked_mul(self.entry_size as u64)
            .and_then(|n| n.checked_add(4))
            .ok_or_else(too_large)?;
        let first_page = self
            .dblock_addr
            .checked_add(prefix as u64 + 4)
            .ok_or_else(too_large)?;
        let mut read = 0;
        for page in 0..npages {
            if !page_initialized(&bitmap, page) {
                continue;
            }
            if read == pages {
                break;
            }
            read += 1;
            let first = page * per_page;
            let count = per_page.min(self.num_entries - first);
            let at = page
                .checked_mul(stride)
                .and_then(|off| first_page.checked_add(off))
                .ok_or_else(too_large)?;
            seek_forward(&mut d, at)?;
            let bytes = usize::try_from(count * self.entry_size as u64).map_err(|_| too_large())?;
            checked_block(&mut d, bytes, "Fixed Array data block page")?;
            for i in first..first + count {
                entry(i, &mut d)?;
            }
        }
        Ok(())
    }
}

/// Whether bit `bit` of a Fixed or Extensible Array page-init bitmap is set:
/// bit 0 is the high bit of the first byte (libhdf5 `H5VM_bit_get`). A bit
/// past the bitmap is clear.
fn page_initialized(bitmap: &[u8], bit: u64) -> bool {
    usize::try_from(bit / 8)
        .ok()
        .and_then(|i| bitmap.get(i))
        .is_some_and(|byte| byte & (0x80 >> (bit % 8)) != 0)
}

/// Move `cur` forward to `at`, inside the block it is reading, without
/// reading what lies between. The pages of a block are read in order, so
/// `at` is never behind the cursor; it would be a bug if it were.
fn seek_forward<S: ByteSource + ?Sized>(
    cur: &mut FileCursor<'_, S>,
    at: u64,
) -> Result<(), FieldglassError> {
    let ahead = at
        .checked_sub(cur.position())
        .and_then(|n| usize::try_from(n).ok())
        .ok_or_else(|| FieldglassError::Parse("a data block page lies behind the last".into()))?;
    cur.skip(ahead)
}

/// Collect chunk records from a version-4 Fixed Array index, used for
/// fixed-shape chunked datasets under the HDF5 "latest format". The array holds
/// one element per chunk in row-major chunk order; an element is a chunk address
/// (unfiltered) or address + on-disk size + filter mask (filtered). Each chunk's
/// element-space offset is computed from its linear position in the chunk grid.
fn collect_fixed_array_chunks<S: ByteSource + ?Sized>(
    source: &S,
    header_addr: u64,
    shape: &[u64],
    chunk_dims: &[u32],
    chunk_bytes: usize,
    osize: u8,
    lsize: u8,
) -> Result<Vec<ChunkRecord>, FieldglassError> {
    let o = osize as usize;
    let l = lsize as usize;

    let header = FixedArrayHeader::read(source, header_addr, o, l)?;

    // Row-major chunk grid: ceil(shape / chunk) per dimension. Its cell count
    // must match the array's entry count, and the entries must lie in the
    // file, both damage when they don't; only then is the count held to the
    // cap, before it sizes anything below (#939 review, #1017, #2508). The
    // count stays a u64 until the cap, so a 32-bit target meets the same
    // checks in the same order.
    let (grid, stated) = chunk_grid(shape, chunk_dims);
    if stated != header.num_entries {
        return Err(FieldglassError::Parse(format!(
            "Fixed Array holds {} {} but the chunk grid has {stated}",
            header.num_entries,
            if header.num_entries == 1 {
                "entry"
            } else {
                "entries"
            }
        )));
    }
    let filtered = header.client_id == 1;
    let size_width = filtered_element_width(header.entry_size, o, filtered, "Fixed Array")?;
    header.entries_within_file(source, o)?;
    // Past the cap, the data block's prefix is checked before the count is
    // refused, as a block that is not one is damage at any count. Under it,
    // `data_block` checks the same fields under the checksum, in the one
    // read it makes.
    if stated > MAX_BTREE_NODES as u64 {
        header.check_data_block_prefix(source)?;
    }
    let num_entries = grid_within_limit(stated, "chunks in one HDF5 Fixed Array chunk index")?;

    // Element layout (shared with the Extensible Array): unfiltered (client 0) =
    // address only; filtered (client 1) = address + on-disk chunk size + 4-byte
    // filter mask, as `size_width` above says. Each checksum is checked
    // before an entry it covers is read (#2518), and the entries of a page
    // never written are not read: their chunks stay fill (#2531).
    let mut out = Vec::with_capacity(num_entries);
    header.read_entries(source, o, usize::MAX, |i, d| {
        let elem = read_chunk_element(d, o, filtered, size_width, chunk_bytes)?;
        // `i` is under the entry count, which the cap holds to a `usize`.
        push_chunk_record(&mut out, &elem, i as usize, &grid, chunk_dims, osize)
    })?;
    Ok(out)
}

/// Extensible Array header / index / data / secondary-block signatures (v4
/// chunk index type 4).
const SIG_EXT_ARRAY_HEADER: &[u8; 4] = b"EAHD";
const SIG_EXT_ARRAY_INDEX: &[u8; 4] = b"EAIB";
const SIG_EXT_ARRAY_DATA: &[u8; 4] = b"EADB";
const SIG_EXT_ARRAY_SECONDARY: &[u8; 4] = b"EASB";

/// An Extensible Array header's fields (HDF5 file format specification 4.0,
/// VII.D "The Extensible Array Index"), read once the header's checksum is
/// checked, as [`FixedArrayHeader`]'s are.
struct ExtensibleArrayHeader {
    /// 0 for unfiltered chunks, 1 for filtered ones.
    client_id: u8,
    /// Bytes in one element.
    element_size: usize,
    /// Bits in the largest element count.
    max_nelmts_bits: usize,
    /// Elements in the index block.
    idx_blk_elmts: usize,
    /// Elements in the smallest data block.
    data_blk_min_elmts: usize,
    /// Data-block pointers in the smallest super block.
    sup_blk_min_data_ptrs: usize,
    /// Elements per data-block page, as a power of two.
    max_dblk_page_nelmts_bits: u32,
    /// The index block's address.
    index_block_addr: u64,
}

/// What an Extensible Array's header parameters make of its blocks, per the
/// libhdf5 layout (`H5EA__hdr_init`, `H5EA__iblock_alloc`).
struct ExtensibleArrayGeometry {
    /// Bytes of a block's offset field.
    arr_off_size: usize,
    /// Elements in one data-block page.
    dblk_page_nelmts: usize,
    /// Super blocks whose data blocks the index block names directly.
    nsblks_direct: usize,
    /// Data-block addresses in the index block.
    ndblk_addrs: usize,
    /// Secondary-block addresses in the index block.
    nsblk_addrs: usize,
}

impl ExtensibleArrayHeader {
    /// A 6-byte fixed run of parameters after the signature, version and
    /// client id, then six length-size statistics, then the index block's
    /// address, then the checksum.
    fn read<S: ByteSource + ?Sized>(
        source: &S,
        addr: u64,
        o: usize,
        l: usize,
    ) -> Result<Self, FieldglassError> {
        let mut h = FileCursor::at(source, addr)?;
        let checksum = checked_block(&mut h, 12 + 6 * l + o, "Extensible Array header");
        h.tag(SIG_EXT_ARRAY_HEADER)?;
        // Only version 0 is defined, so a higher one may be a newer edition.
        h.version("Extensible Array header", 0, 0)?;
        checksum?;
        let client_id = h.byte()?;
        if client_id > 1 {
            // Only 0 (unfiltered chunks) and 1 (filtered chunks) are defined for a
            // dataset-chunk Extensible Array (HDF5 file format specification 4.0, VII.D);
            // anything else is damage (#2340).
            return Err(FieldglassError::Parse(format!(
                "Extensible Array client id {client_id} is not one the format defines (0 or 1)"
            )));
        }
        let element_size = h.byte()? as usize;
        let max_nelmts_bits = h.byte()? as usize;
        let idx_blk_elmts = h.byte()? as usize;
        let data_blk_min_elmts = h.byte()? as usize;
        let sup_blk_min_data_ptrs = h.byte()? as usize;
        let max_dblk_page_nelmts_bits = u32::from(h.byte()?);
        h.skip(6 * l)?; // six length_size statistics (block/element counts and sizes)
        Ok(Self {
            client_id,
            element_size,
            max_nelmts_bits,
            idx_blk_elmts,
            data_blk_min_elmts,
            sup_blk_min_data_ptrs,
            max_dblk_page_nelmts_bits,
            index_block_addr: h.uint(o)?,
        })
    }

    /// The block geometry the parameters give, refusing parameters the
    /// format does not allow.
    fn geometry(&self) -> Result<ExtensibleArrayGeometry, FieldglassError> {
        if !self.data_blk_min_elmts.is_power_of_two()
            || !self.sup_blk_min_data_ptrs.is_power_of_two()
        {
            return Err(FieldglassError::Parse(
                "extensible array block parameters must be powers of two".into(),
            ));
        }
        if !(1..=64).contains(&self.max_nelmts_bits) {
            return Err(FieldglassError::Parse(format!(
                "extensible array max-nelmts bits {} out of range",
                self.max_nelmts_bits
            )));
        }
        let nsblks_direct = 2 * self.sup_blk_min_data_ptrs.trailing_zeros() as usize;
        let hdr_nsblks = 1 + self
            .max_nelmts_bits
            .checked_sub(self.data_blk_min_elmts.trailing_zeros() as usize)
            .ok_or_else(|| {
                FieldglassError::Parse("extensible array header is inconsistent".into())
            })?;
        Ok(ExtensibleArrayGeometry {
            arr_off_size: self.max_nelmts_bits.div_ceil(8),
            dblk_page_nelmts: 1usize
                .checked_shl(self.max_dblk_page_nelmts_bits)
                .unwrap_or(usize::MAX),
            nsblks_direct,
            ndblk_addrs: 2 * (self.sup_blk_min_data_ptrs - 1),
            nsblk_addrs: hdr_nsblks.saturating_sub(nsblks_direct),
        })
    }

    /// A cursor at the first element of the index block, once the block's
    /// checksum is checked: prefix, header address, the `idx_blk_elmts`
    /// elements, the data-block addresses, the secondary-block addresses,
    /// then the checksum. The parameters bound its length: at most 255
    /// elements of at most 20 bytes, and a few hundred addresses.
    fn index_block<'s, S: ByteSource + ?Sized>(
        &self,
        source: &'s S,
        geometry: &ExtensibleArrayGeometry,
        o: usize,
    ) -> Result<FileCursor<'s, S>, FieldglassError> {
        let mut ib = FileCursor::at(source, self.index_block_addr)?;
        let checksum = checked_block(
            &mut ib,
            6 + o
                + self.idx_blk_elmts * self.element_size
                + (geometry.ndblk_addrs + geometry.nsblk_addrs) * o,
            "Extensible Array index block",
        );
        ib.tag(SIG_EXT_ARRAY_INDEX)?;
        // HDF5 file format specification 3.0, VII.D "The Extensible Array
        // Index": the index, secondary and data blocks each define only version 0.
        ib.version("Extensible Array index block", 0, 0)?;
        checksum?;
        check_client_id(&mut ib, self.client_id, "Extensible Array index block")?;
        ib.skip(o)?; // header back-pointer
        Ok(ib)
    }
}

/// Collect chunk records from a version-4 Extensible Array index, used for a
/// chunked dataset with one unlimited dimension. The array stores one chunk
/// address per chunk in chunk order, spread across the index block (the first
/// `idx_blk_elmts`), then a doubling hierarchy of data blocks that are located
/// either directly from the index block (the first `nsblks_direct` super blocks)
/// or through a secondary block. Data blocks are read in order and their
/// elements assigned to consecutive chunks.
///
/// Both unfiltered (client id 0, address-only elements) and filtered (client id
/// 1, address + on-disk size + filter mask elements) arrays decode, and so do
/// paged data blocks (#2531): a data block a secondary block names that holds
/// more elements than one page is stored as pages, and the secondary block
/// says which were written (HDF5 file format specification 4.0, VII.D,
/// "Extensible Array Secondary Block" and "Extensible Array Data Block
/// Page"; libhdf5 `H5EA__lookup_elmt`).
fn collect_extensible_array_chunks<S: ByteSource + ?Sized>(
    source: &S,
    header_addr: u64,
    shape: &[u64],
    chunk_dims: &[u32],
    chunk_bytes: usize,
    osize: u8,
    lsize: u8,
) -> Result<Vec<ChunkRecord>, FieldglassError> {
    let o = osize as usize;
    let l = lsize as usize;

    let header = ExtensibleArrayHeader::read(source, header_addr, o, l)?;
    let filtered = header.client_id == 1;
    let element_size = header.element_size;
    let idx_blk_elmts = header.idx_blk_elmts;
    let data_blk_min_elmts = header.data_blk_min_elmts;

    // Element layout mirrors the Fixed Array: unfiltered (client 0) is an address
    // only (element_size == offset_size); filtered (client 1) is address + on-disk
    // chunk size + 4-byte filter mask.
    let size_width = filtered_element_width(element_size, o, filtered, "Extensible Array")?;
    let geometry = header.geometry()?;
    let ExtensibleArrayGeometry {
        arr_off_size,
        dblk_page_nelmts,
        nsblks_direct,
        ndblk_addrs,
        nsblk_addrs,
    } = geometry;

    // The chunk grid, as for the fixed array; the unlimited dimension is already
    // resolved to its current extent in `shape`. The array holds at most
    // 2^max_nelmts_bits elements, so a grid past that is damage, checked
    // before the grid meets the cap (#2508). Its data blocks may be
    // unallocated, so nothing bounds the grid by the file's size.
    let (grid, stated) = chunk_grid(shape, chunk_dims);
    if let Some(most) = 1u64.checked_shl(header.max_nelmts_bits as u32)
        && stated > most
    {
        return Err(FieldglassError::Parse(format!(
            "extensible array holds at most {most} elements but the chunk grid has {stated}"
        )));
    }
    // Index Block: prefix, the first `idx_blk_elmts` elements, then the direct
    // data-block addresses, then the secondary-block addresses. Its size is
    // the header's, not the grid's, so its signature, version and checksum
    // are checked before the grid meets the cap (#2508).
    let mut ib = header.index_block(source, &geometry, o)?;
    let grid_count = grid_within_limit(stated, "chunks in one HDF5 extensible array chunk index")?;
    let mut direct_elems = Vec::with_capacity(idx_blk_elmts);
    for _ in 0..idx_blk_elmts {
        direct_elems.push(read_chunk_element(
            &mut ib,
            o,
            filtered,
            size_width,
            chunk_bytes,
        )?);
    }
    let mut direct_dblk_addrs = Vec::with_capacity(ndblk_addrs);
    for _ in 0..ndblk_addrs {
        direct_dblk_addrs.push(ib.uint(o)?);
    }
    let mut sblk_addrs = Vec::with_capacity(nsblk_addrs);
    for _ in 0..nsblk_addrs {
        sblk_addrs.push(ib.uint(o)?);
    }

    let mut out = Vec::new();
    let mut chunk = 0usize;

    // The first `idx_blk_elmts` chunks are addressed directly in the index block.
    for elem in direct_elems.iter().take(grid_count) {
        push_chunk_record(&mut out, elem, chunk, &grid, chunk_dims, osize)?;
        chunk += 1;
    }

    // Then the doubling super-block hierarchy. Super block `s` holds
    // `2^(s/2)` data blocks of `data_blk_min_elmts * 2^((s+1)/2)` elements each.
    let mut s = 0usize;
    let mut direct_ord = 0usize; // running index into `direct_dblk_addrs`
    while chunk < grid_count {
        // `s` counts super blocks, and the `checked_shl` below fails once the
        // shift reaches 32 — so `s < 64` on every iteration that gets here and
        // the narrowing to `u32` is exact on any target.
        let ndblks_s = 1usize
            .checked_shl((s / 2) as u32)
            .ok_or_else(|| FieldglassError::Parse("extensible array is too large".into()))?;
        // libhdf5's H5EA_SBLK_DBLK_NELMTS: data_blk_min_elmts * 2^((s+1)/2).
        // `(s + 1) / 2` is exactly `s.div_ceil(2)` for a non-negative `s`.
        let dblk_nelmts_s = data_blk_min_elmts
            .checked_shl(s.div_ceil(2) as u32)
            .ok_or_else(|| FieldglassError::Parse("extensible array is too large".into()))?;
        // `checked_shl` only guards the shift width, not value overflow; a
        // zero result would stall the walk, so reject it explicitly. (Bounded
        // `grid_count` keeps this unreachable in practice, but the guard makes
        // termination hold by construction rather than incidentally.)
        if dblk_nelmts_s == 0 {
            return Err(FieldglassError::Parse(
                "extensible array data-block element count overflowed".into(),
            ));
        }
        // A data block of more elements than a page is paged, and its pages
        // that were written are marked in its secondary block's bitmap. The
        // index block keeps no bitmap, so one of its data blocks cannot be
        // paged: libhdf5's debug build refuses such a header at creation
        // (`H5EA__hdr_create`, under `#ifndef NDEBUG`), and its lookup
        // cannot read a paged index-block data block (`H5EA__lookup_elmt`
        // hands back the block's elements, which a paged block does not
        // hold).
        let paged = dblk_nelmts_s > dblk_page_nelmts;
        if paged && s < nsblks_direct {
            return Err(FieldglassError::Parse(format!(
                "extensible array data blocks in the index block hold {dblk_nelmts_s} elements, \
                 more than a page of {dblk_page_nelmts}, but the index block has no page bitmap"
            )));
        }
        // Both are powers of two, so the pages divide the block.
        let npages = if paged {
            dblk_nelmts_s / dblk_page_nelmts
        } else {
            0
        };

        // This super block's data-block addresses: directly from the index block
        // for the first `nsblks_direct` super blocks, else via a secondary block.
        let (dblk_addrs, page_init): (Vec<u64>, Vec<u8>) = if s < nsblks_direct {
            let end = direct_ord + ndblks_s;
            let slice = direct_dblk_addrs
                .get(direct_ord..end)
                .ok_or_else(|| {
                    FieldglassError::Parse(
                        "extensible array direct data-block slot out of range".into(),
                    )
                })?
                .to_vec();
            direct_ord = end;
            (slice, Vec::new())
        } else {
            let slot = s - nsblks_direct;
            let sblk_addr = *sblk_addrs.get(slot).ok_or_else(|| {
                FieldglassError::Parse("extensible array secondary-block slot out of range".into())
            })?;
            if object_header::is_undefined_address(sblk_addr, osize) {
                // Whole super block unallocated: skip its chunks (they stay
                // fill) without fabricating sentinel addresses, whose width
                // would otherwise have to match the file's offset size.
                chunk = chunk.saturating_add(ndblks_s.saturating_mul(dblk_nelmts_s));
                s += 1;
                continue;
            }
            read_ea_secondary_dblk_addrs(
                source,
                sblk_addr,
                ndblks_s,
                o,
                arr_off_size,
                header.client_id,
                npages.div_ceil(8),
            )?
        };

        for (k, &dblk_addr) in dblk_addrs.iter().enumerate() {
            if chunk >= grid_count {
                break;
            }
            if object_header::is_undefined_address(dblk_addr, osize) {
                // Unwritten data block: its chunks stay fill.
                chunk = chunk.saturating_add(dblk_nelmts_s);
                continue;
            }
            if paged {
                chunk = read_ea_paged_data_block(
                    source,
                    &EaPagedBlock {
                        addr: dblk_addr,
                        o,
                        arr_off_size,
                        client_id: header.client_id,
                        element_size,
                        page_nelmts: dblk_page_nelmts,
                        npages,
                        page_init: &page_init,
                        first_bit: k.checked_mul(npages).ok_or_else(|| {
                            FieldglassError::Parse("extensible array is too large".into())
                        })?,
                    },
                    chunk,
                    grid_count,
                    |chunk, db| {
                        let elem = read_chunk_element(db, o, filtered, size_width, chunk_bytes)?;
                        push_chunk_record(&mut out, &elem, chunk, &grid, chunk_dims, osize)
                    },
                )?;
                continue;
            }
            // Data Block: prefix, header back-pointer, block offset, then the
            // elements (chunk addresses).
            // The checksum follows all of the block's elements, so the block
            // is read whole even when the dataset ends inside it.
            let mut db = FileCursor::at(source, dblk_addr)?;
            let elements = dblk_nelmts_s.checked_mul(element_size).ok_or_else(|| {
                FieldglassError::Parse("extensible array data block is too large".into())
            })?;
            let checksum = checked_block(
                &mut db,
                (6 + o + arr_off_size).saturating_add(elements),
                "Extensible Array data block",
            );
            db.tag(SIG_EXT_ARRAY_DATA)?;
            db.version("Extensible Array data block", 0, 0)?;
            checksum?;
            check_client_id(&mut db, header.client_id, "Extensible Array data block")?;
            db.skip(o + arr_off_size)?; // header addr + block offset
            for _ in 0..dblk_nelmts_s {
                if chunk >= grid_count {
                    break;
                }
                let elem = read_chunk_element(&mut db, o, filtered, size_width, chunk_bytes)?;
                push_chunk_record(&mut out, &elem, chunk, &grid, chunk_dims, osize)?;
                chunk += 1;
            }
        }
        s += 1;
    }
    Ok(out)
}

/// v2 B-tree chunk-index B-tree type IDs: type 10 indexes non-filtered dataset
/// chunks and type 11 filtered ones (libhdf5 `H5B2_CDSET_ID` /
/// `H5B2_CDSET_FILT_ID`).
const BTREE_V2_TYPE_CHUNK_UNFILTERED: u8 = 10;
const BTREE_V2_TYPE_CHUNK_FILTERED: u8 = 11;

/// Collect chunk records from a version-4 v2 B-tree index (chunk index type 5),
/// which libhdf5 selects for a chunked dataset with more than one unlimited
/// dimension. Unlike the Fixed and Extensible Arrays — where a chunk's grid
/// position is implied by its element's ordinal — each v2 B-tree record carries
/// the chunk's *scaled* (chunk-grid) coordinate explicitly, so the chunk's
/// element-space origin is `scaled[d] * chunk_dims[d]`. The records reuse the
/// shared v2 B-tree reader ([`super::heap::btree_v2_records`]); their two shapes
/// match the Fixed / Extensible Array element prefix — type 10 = address only,
/// type 11 = address + on-disk size + filter mask — followed by one 8-byte scaled
/// offset per dataset dimension.
fn collect_v2_btree_chunks<S: ByteSource + ?Sized>(
    source: &S,
    header_addr: u64,
    chunk_dims: &[u32],
    chunk_bytes: usize,
    osize: u8,
    lsize: u8,
) -> Result<Vec<ChunkRecord>, FieldglassError> {
    let o = osize as usize;
    let rank = chunk_dims.len();
    // A chunk record is the chunk's address, then (filtered, type 11) a
    // 1-8 byte stored size and a 4-byte filter mask, then one 8-byte scaled
    // offset per dimension (#895).
    let layout = |t: u8, size: usize| {
        let fixed = o.saturating_add(rank.saturating_mul(8));
        match t {
            BTREE_V2_TYPE_CHUNK_UNFILTERED if size == fixed => Ok(()),
            BTREE_V2_TYPE_CHUNK_FILTERED
                if size
                    .checked_sub(fixed.saturating_add(4))
                    .is_some_and(|w| (1..=8).contains(&w)) =>
            {
                Ok(())
            }
            BTREE_V2_TYPE_CHUNK_UNFILTERED | BTREE_V2_TYPE_CHUNK_FILTERED => {
                Err(FieldglassError::Parse(format!(
                    "B-tree v2 type {t} chunk records are {counted_a}, which no rank-{rank} \
                     record measures",
                    counted_a = counted(size, "byte")
                )))
            }
            other => Err(FieldglassError::Parse(format!(
                "B-tree v2 type {other} is not one the format uses for a chunk index (10 or 11)"
            ))),
        }
    };
    let (btree_type, records) = super::heap::btree_v2_records(
        source,
        header_addr,
        osize,
        lsize,
        super::heap::BTreeRole::Chunks,
        &layout,
    )?;
    let filtered = match btree_type {
        BTREE_V2_TYPE_CHUNK_UNFILTERED => false,
        BTREE_V2_TYPE_CHUNK_FILTERED => true,
        other => {
            return Err(FieldglassError::Parse(format!(
                "B-tree v2 type {other} is not one the format uses for a chunk index (10 or 11)"
            )));
        }
    };
    // One 8-byte scaled offset per dataset dimension trails every record.
    let scaled_bytes = rank
        .checked_mul(8)
        .ok_or_else(|| FieldglassError::Parse("chunk rank overflows a record size".into()))?;

    let mut out = Vec::with_capacity(records.len());
    for record in &records {
        // The on-disk chunk-size field of a *filtered* record takes up whatever
        // the record has left after the address, 4-byte filter mask, and scaled
        // offsets. libhdf5 sizes that field from the chunk byte size, and its
        // width has varied across versions, so derive it from the record width
        // the B-tree header advertised rather than recomputing the formula. An
        // unfiltered record is an address followed straight by the scaled offsets.
        let size_width = if filtered {
            record
                .len()
                .checked_sub(o + 4 + scaled_bytes)
                .filter(|&w| (1..=8).contains(&w))
                .ok_or_else(|| {
                    FieldglassError::Parse(format!(
                        "filtered v2 B-tree chunk record is {counted_a}, too small for rank {rank}",
                        counted_a = counted(record.len(), "byte")
                    ))
                })?
        } else {
            if record.len() != o + scaled_bytes {
                return Err(FieldglassError::Parse(format!(
                    "unfiltered v2 B-tree chunk record is {counted_a}, expected {}",
                    o + scaled_bytes,
                    counted_a = counted(record.len(), "byte")
                )));
            }
            0
        };

        let mut cur = Cursor::over(record);
        let elem = read_chunk_element(&mut cur, o, filtered, size_width, chunk_bytes)?;
        // A v2 B-tree only ever records written chunks, but skip a stray
        // undefined address rather than fabricate a chunk at the sentinel.
        if object_header::is_undefined_address(elem.addr, osize) {
            continue;
        }
        let mut offset = Vec::with_capacity(rank);
        for &cd in chunk_dims {
            let scaled = cur.uint(8)?;
            offset.push(scaled.checked_mul(cd as u64).ok_or_else(|| {
                FieldglassError::Parse("v2 B-tree chunk offset overflows".into())
            })?);
        }
        let size = u32::try_from(elem.size)
            .map_err(|_| FieldglassError::Parse("chunk size exceeds u32".into()))?;
        out.push(ChunkRecord {
            address: elem.addr,
            size,
            filter_mask: elem.filter_mask,
            offset,
        });
    }
    Ok(out)
}

/// The on-disk width of the chunk-size field inside a *filtered* chunk-index
/// element — the same layout for a Fixed Array entry and an Extensible Array
/// element: the element/entry byte size (`field_size`) minus the chunk address
/// (`o`) and the 4-byte filter mask. Returns 0 for an unfiltered index, whose
/// element is an address only and must therefore be exactly `o` bytes wide.
/// `label` names the index in the error message.
fn filtered_element_width(
    field_size: usize,
    o: usize,
    filtered: bool,
    label: &str,
) -> Result<usize, FieldglassError> {
    if filtered {
        field_size
            .checked_sub(o + 4)
            .filter(|&w| (1..=8).contains(&w))
            .ok_or_else(|| {
                FieldglassError::Parse(format!(
                    "{label} filtered element size {field_size} too small for a chunk element"
                ))
            })
    } else if field_size == o {
        Ok(0)
    } else {
        Err(FieldglassError::Parse(format!(
            "{label} unfiltered element size {field_size} != offset size {o}"
        )))
    }
}

/// One chunk-index element: the chunk's file address plus, for a filtered index,
/// its on-disk byte size and filter mask. An unfiltered element is address-only
/// and carries the full uncompressed chunk byte size with a zero mask.
struct ChunkElement {
    addr: u64,
    size: u64,
    filter_mask: u32,
}

/// Read one chunk-index element from `cur` (a Fixed Array entry or an Extensible
/// Array element, whose element layout is identical). An unfiltered element is
/// just a chunk address (its size is the full chunk byte size); a filtered
/// element is address + on-disk size (`size_width` bytes) + 4-byte filter mask.
fn read_chunk_element(
    cur: &mut impl Fields,
    o: usize,
    filtered: bool,
    size_width: usize,
    chunk_bytes: usize,
) -> Result<ChunkElement, FieldglassError> {
    let addr = cur.uint(o)?;
    let (size, filter_mask) = if filtered {
        (cur.uint(size_width)?, cur.uint(4)? as u32)
    } else {
        (chunk_bytes as u64, 0)
    };
    Ok(ChunkElement {
        addr,
        size,
        filter_mask,
    })
}

/// Push one chunk record at linear chunk index `chunk`, skipping an unwritten
/// (undefined) address so the chunk stays fill.
fn push_chunk_record(
    out: &mut Vec<ChunkRecord>,
    elem: &ChunkElement,
    chunk: usize,
    grid: &[u64],
    chunk_dims: &[u32],
    osize: u8,
) -> Result<(), FieldglassError> {
    if object_header::is_undefined_address(elem.addr, osize) {
        return Ok(());
    }
    let size = u32::try_from(elem.size)
        .map_err(|_| FieldglassError::Parse("chunk size exceeds u32".into()))?;
    out.push(ChunkRecord {
        address: elem.addr,
        size,
        filter_mask: elem.filter_mask,
        offset: chunk_offset_from_linear(chunk as u64, grid, chunk_dims),
    });
    Ok(())
}

/// Read the `ndblks` data-block addresses from an Extensible Array secondary
/// block, and the page-init bitmap that precedes them when its data blocks
/// are paged: `page_init_len` bytes per data block, 0 when they are not
/// (libhdf5 `H5EA_SBLOCK_SIZE`).
fn read_ea_secondary_dblk_addrs<S: ByteSource + ?Sized>(
    source: &S,
    addr: u64,
    ndblks: usize,
    o: usize,
    arr_off_size: usize,
    client_id: u8,
    page_init_len: usize,
) -> Result<(Vec<u64>, Vec<u8>), FieldglassError> {
    let too_large =
        || FieldglassError::Parse("Extensible Array secondary block is too large".into());
    let bitmap_len = ndblks.checked_mul(page_init_len).ok_or_else(too_large)?;
    let len = ndblks
        .checked_mul(o)
        .and_then(|n| n.checked_add(bitmap_len))
        .and_then(|n| n.checked_add(6 + o + arr_off_size))
        .ok_or_else(too_large)?;
    let mut c = FileCursor::at(source, addr)?;
    let checksum = checked_block(&mut c, len, "Extensible Array secondary block");
    c.tag(SIG_EXT_ARRAY_SECONDARY)?;
    c.version("Extensible Array secondary block", 0, 0)?;
    checksum?;
    check_client_id(&mut c, client_id, "Extensible Array secondary block")?;
    c.skip(o + arr_off_size)?; // header addr + block offset
    let bitmap = c.take(bitmap_len)?.to_vec();
    let mut out = Vec::with_capacity(ndblks);
    for _ in 0..ndblks {
        out.push(c.uint(o)?);
    }
    Ok((out, bitmap))
}

/// A paged Extensible Array data block, as [`read_ea_paged_data_block`]
/// reads it.
struct EaPagedBlock<'b> {
    /// The data block's address.
    addr: u64,
    /// Bytes of a file address.
    o: usize,
    /// Bytes of a block's offset field.
    arr_off_size: usize,
    /// The header's client id, which the block must state.
    client_id: u8,
    /// Bytes in one element.
    element_size: usize,
    /// Elements in one page.
    page_nelmts: usize,
    /// Pages in the block.
    npages: usize,
    /// The secondary block's page-init bitmap, for all its data blocks.
    page_init: &'b [u8],
    /// The bit of this block's first page: its place among the secondary
    /// block's data blocks times `npages`.
    first_bit: usize,
}

/// Read a paged Extensible Array data block whose first element is chunk
/// `chunk`, handing each element of a written page to `element` with its
/// chunk index, until `grid_count`; returns the chunk index after the
/// block (#2531).
///
/// The block (HDF5 file format specification 4.0, VII.D, "Extensible Array
/// Data Block" and "Extensible Array Data Block Page") is the prefix, the
/// header address and block offset, and a checksum of those, with no
/// elements; its pages follow in order, each of `page_nelmts` elements and a
/// checksum of its own. Whether a page was written is bit `first_bit + p` of
/// the secondary block's bitmap, the bits of its data blocks packed one after
/// another (libhdf5 `H5EA__lookup_elmt`). A page never written is not read,
/// and its chunks stay fill, as libhdf5 reads them.
fn read_ea_paged_data_block<'s, S, F>(
    source: &'s S,
    block: &EaPagedBlock<'_>,
    mut chunk: usize,
    grid_count: usize,
    mut element: F,
) -> Result<usize, FieldglassError>
where
    S: ByteSource + ?Sized,
    F: FnMut(usize, &mut FileCursor<'s, S>) -> Result<(), FieldglassError>,
{
    let too_large = || FieldglassError::Parse("extensible array data block is too large".into());
    let prefix = 6 + block.o + block.arr_off_size;
    let mut db = FileCursor::at(source, block.addr)?;
    let checksum = checked_block(&mut db, prefix, "Extensible Array data block");
    db.tag(SIG_EXT_ARRAY_DATA)?;
    db.version("Extensible Array data block", 0, 0)?;
    checksum?;
    check_client_id(&mut db, block.client_id, "Extensible Array data block")?;
    let page_bytes = block
        .page_nelmts
        .checked_mul(block.element_size)
        .ok_or_else(too_large)?;
    let stride = page_bytes.checked_add(4).ok_or_else(too_large)? as u64;
    let first_page = block
        .addr
        .checked_add(prefix as u64 + 4)
        .ok_or_else(too_large)?;
    for p in 0..block.npages {
        if chunk >= grid_count {
            break;
        }
        let bit = block.first_bit.checked_add(p).ok_or_else(too_large)?;
        if !page_initialized(block.page_init, bit as u64) {
            chunk = chunk.saturating_add(block.page_nelmts);
            continue;
        }
        let at = (p as u64)
            .checked_mul(stride)
            .and_then(|off| first_page.checked_add(off))
            .ok_or_else(too_large)?;
        seek_forward(&mut db, at)?;
        checked_block(&mut db, page_bytes, "Extensible Array data block page")?;
        for _ in 0..block.page_nelmts {
            if chunk >= grid_count {
                break;
            }
            element(chunk, &mut db)?;
            chunk += 1;
        }
    }
    Ok(chunk)
}

/// Read a Fixed or Extensible Array block's client id and refuse, as
/// damage, one that is not its header's: a block of filtered elements under
/// an unfiltered header, or the reverse, would be read at the wrong element
/// width (#2291, #2508).
fn check_client_id<S: ByteSource + ?Sized>(
    cur: &mut FileCursor<'_, S>,
    header: u8,
    what: &str,
) -> Result<(), FieldglassError> {
    if cur.byte()? != header {
        return Err(FieldglassError::Parse(format!(
            "{what} client id disagrees with its header"
        )));
    }
    Ok(())
}

/// Check the lookup3 checksum a Fixed or Extensible Array block keeps at
/// `checksum_at`, after everything it covers (HDF5 file format specification
/// 3.0, VII.C and VII.D; libhdf5 `H5FA__cache_*_verify_chksum`,
/// `H5EA__cache_*_verify_chksum`).
///
/// Peeks the block from `cur`'s position, which fills the window its fields
/// are then read from, so it costs no read of its own. The caller holds the
/// result until the signature and version are checked, whose errors say
/// more.
fn checked_block<S: ByteSource + ?Sized>(
    cur: &mut FileCursor<'_, S>,
    checksum_at: usize,
    what: &str,
) -> Result<(), FieldglassError> {
    let image = cur.peek_up_to(checksum_at.saturating_add(4))?;
    object_header::verify_lookup3(image, checksum_at, what)
}

/// Element-space origin of the chunk at row-major linear index `i` within a
/// chunk grid of dimensions `grid`, given the chunk edge lengths `chunk_dims`.
fn chunk_offset_from_linear(mut i: u64, grid: &[u64], chunk_dims: &[u32]) -> Vec<u64> {
    let mut coord = vec![0u64; grid.len()];
    for d in (0..grid.len()).rev() {
        coord[d] = i % grid[d];
        i /= grid[d];
    }
    coord
        .iter()
        .zip(chunk_dims)
        .map(|(&c, &cd)| c * cd as u64)
        .collect()
}

/// Check every chunk record against the chunk grid and keep the ones that
/// overlap `region` of the dataset's current shape, each chunk once (#837,
/// ADR-0013, #939).
///
/// An index names each chunk once, by its element-space origin, which is a
/// multiple of the chunk edge in every dimension: a v1 B-tree's keys are
/// strictly ordered, and a v2 B-tree's records carry the chunk-grid coordinate.
/// Four cases depart from that, and each is settled against libhdf5:
///
/// - **Records identical in origin, address, size and filter mask** are read
///   once. libhdf5 reads the value they all name. Reading each copy is how one
///   16 KB deflate stream that inflates to 16 MB was inflated per record.
/// - **Records at one origin naming different storage** are refused. The value
///   is ambiguous: libhdf5's answer depends on the records' order and on its
///   tree search, and this is the one case where the reader diverges from it.
/// - **A record whose origin lies outside the shape** is skipped without being
///   read, as libhdf5 never looks such a chunk up.
/// - **An origin inside the shape but off the chunk grid** is refused, as
///   libhdf5 refuses it.
///
/// Records at *different* origins naming the same storage are legal, and the
/// caller groups them so that chunk is read once.
///
/// A record whose chunk does not overlap the region is skipped unread before
/// any of this, as one past the shape is: a whole read's region is the shape,
/// so for it the two are the same rule. A region read therefore judges only the
/// records it reads.
fn chunks_in_region<'a>(
    chunks: &'a [ChunkRecord],
    shape: &[u64],
    region: &[Range<u64>],
    chunk_dims: &[u32],
    pipeline_bits: u32,
) -> Result<Vec<&'a ChunkRecord>, FieldglassError> {
    let mut kept = Vec::with_capacity(chunks.len());
    for chunk in chunks {
        if chunk.offset.len() != chunk_dims.len() {
            return Err(FieldglassError::Parse(format!(
                "chunk record has {} for a rank-{} dataset",
                counted(chunk.offset.len(), "offset"),
                chunk_dims.len()
            )));
        }
        if !chunk.offset.iter().zip(shape).all(|(&o, &s)| o < s) {
            continue;
        }
        // The chunk's box against the region's, axis by axis.
        let overlaps = chunk
            .offset
            .iter()
            .zip(chunk_dims)
            .zip(region)
            .all(|((&o, &c), r)| {
                r.start < r.end && o < r.end && o.saturating_add(u64::from(c)) > r.start
            });
        if !overlaps {
            continue;
        }
        if let Some(d) =
            (0..chunk_dims.len()).find(|&d| chunk.offset[d] % u64::from(chunk_dims[d]) != 0)
        {
            return Err(FieldglassError::Parse(format!(
                "chunk record origin {} is not on the chunk grid (dimension {d}, chunk edge {})",
                origin_words(&chunk.offset),
                chunk_dims[d]
            )));
        }
        kept.push(chunk);
    }
    kept.sort_unstable_by(|a, b| a.offset.cmp(&b.offset));
    // Storage compared as the caller's grouping compares it: the filter mask
    // only over the pipeline's own filters (#888).
    let same_storage = |a: &ChunkRecord, b: &ChunkRecord| {
        (a.address, a.size, a.filter_mask & pipeline_bits)
            == (b.address, b.size, b.filter_mask & pipeline_bits)
    };
    if let Some(pair) = kept
        .windows(2)
        .find(|pair| pair[0].offset == pair[1].offset && !same_storage(pair[0], pair[1]))
    {
        return Err(FieldglassError::Parse(format!(
            "chunk index names two different chunks at origin {}",
            origin_words(&pair[0].offset)
        )));
    }
    kept.dedup_by(|a, b| a.offset == b.offset);
    Ok(kept)
}

/// A chunk origin's coordinates for a message, `(0, 4)`.
fn origin_words(origin: &[u64]) -> String {
    let coordinates: Vec<String> = origin.iter().map(ToString::to_string).collect();
    format!("({})", coordinates.join(", "))
}

/// Decode the Fill Value message (`0x0005`) into the raw fill-element bytes, if
/// the message both defines and stores a fill value. Versions 1–3 are handled.
fn fill_value_default(body: &[u8]) -> Result<Option<Vec<u8>>, FieldglassError> {
    let version = *body
        .first()
        .ok_or_else(|| FieldglassError::Parse("empty fill value message".into()))?;
    let (defined, size_pos) = match version {
        1 | 2 => {
            // version, space-allocation time, fill-write time, fill-defined flag,
            // then (if defined) size + value.
            let defined = *body.get(3).unwrap_or(&0);
            if version == 2 && defined == 0 {
                return Ok(None);
            }
            (true, 4)
        }
        3 => {
            // version, flags. Bit 5 (0x20) set ⇒ a fill value is defined.
            let flags = *body.get(1).unwrap_or(&0);
            if flags & 0x20 == 0 {
                return Ok(None);
            }
            (true, 2)
        }
        // HDF5 file format specification 4.0, IV.A.3.f "The Data Storage -
        // Fill Value Message": versions 1 to 3 are defined; 0 is not a version.
        other => {
            return Err(super::version_out_of_range(
                "fill value message",
                other,
                1,
                3,
            ));
        }
    };
    if !defined {
        return Ok(None);
    }
    let size = read_usize_le(body, size_pos, 4)?;
    if size == 0 {
        return Ok(None);
    }
    let start = size_pos + 4;
    let end = start
        .checked_add(size)
        .filter(|&e| e <= body.len())
        .ok_or_else(|| FieldglassError::Parse("fill value runs past the message".into()))?;
    Ok(Some(body[start..end].to_vec()))
}

/// The values that mask a point: the `_FillValue` and the CF
/// `missing_value` *attributes*, on a `float` the nearest `float` to one
/// that is none (#2700), and, when there is no `_FillValue` or it is no
/// value of the dataset's type, the default fill of that type
/// (#2496), the stored type's for one that states `_Unsigned = "true"`
/// (#2612), with a sentinel
/// stated as an unsigned value taken as the stored value it stands for
/// (#2550, #2596). A `_FillValue` read as the nearest `float` is used, not
/// the default fill. The rule is
/// [`Masked::of_variable`], which the classic path shares. The dataset's
/// Fill Value message plays no part, whether it defines a value or says the dataset is never filled
/// (`H5D_FILL_TIME_NEVER`, netCDF's `NC_NOFILL`): `ncdump` and netCDF4-python
/// mask the default fill of a variable made with `NC_NOFILL`, and of an h5py
/// dataset whose message holds another value.
fn masked_values<S: ByteSource + ?Sized>(
    source: &S,
    object_header_address: u64,
    probe: &Hdf5Probe,
    datatype: &Datatype,
) -> Result<Masked, FieldglassError> {
    let attrs = attribute::list_numeric_attributes(
        source,
        object_header_address,
        probe,
        &Masked::ATTRIBUTES,
    )?;
    // Use the typed first element, not the rendered display string: the display
    // text is rounded to a few decimals, so reparsing it would not bit-match the
    // decoded value and float sentinels would silently fail to mask.
    Ok(Masked::of_variable(
        datatype.nc_type,
        attrs.iter().map(|a| MaskSource {
            name: &a.name,
            nc_type: a.nc_type(),
            values: &a.values,
            display: &a.value,
        }),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use fieldglass_core::testing::Declared;

    /// The kind of error `result` is: `"decode"` for damage, `"unsupported"`
    /// for a valid structure this build does not read.
    fn kind<T: std::fmt::Debug>(result: Result<T, FieldglassError>) -> &'static str {
        match result.unwrap_err().kind() {
            FieldglassError::Parse(_) => "decode",
            FieldglassError::UnsupportedSection(_) => "unsupported",
            other => panic!("{other:?}"),
        }
    }

    /// Fill value message versions 1 to 3 are defined (IV.A.3.f); 0 is not a
    /// version, and 4 and above may be a newer edition (#1061).
    #[test]
    fn a_fill_value_message_version_follows_the_specification() {
        assert_eq!(kind(fill_value_default(&[0, 0, 0, 0, 0, 0])), "decode");
        for v in [4u8, 255] {
            assert_eq!(kind(fill_value_default(&[v, 0, 0, 0, 0, 0])), "unsupported");
        }
        assert!(fill_value_default(&[3, 0]).is_ok());
    }

    /// Fixed Array header and Extensible Array header: only version 0 is
    /// defined (VII.C, VII.D), so a higher one is `unsupported` and nothing
    /// is below it (#1061).
    #[test]
    fn an_array_index_version_above_zero_is_unsupported() {
        let block = |sig: &[u8; 4], v: u8| {
            let mut b = sig.to_vec();
            b.push(v);
            b.extend_from_slice(&[0u8; 64]);
            b
        };
        for v in [1u8, 255] {
            let fa = block(SIG_FIXED_ARRAY_HEADER, v);
            let r = collect_fixed_array_chunks(&fa, 0, &[1], &[1], 4, 8, 8);
            assert_eq!(kind(r), "unsupported", "FAHD {v}");
            let ea = block(SIG_EXT_ARRAY_HEADER, v);
            let r = collect_extensible_array_chunks(&ea, 0, &[1], &[1], 4, 8, 8);
            assert_eq!(kind(r), "unsupported", "EAHD {v}");
        }
        // The Fixed Array data block carries its own version byte.
        for v in [1u8, 255] {
            let mut fa = b"FAHD".to_vec();
            fa.extend_from_slice(&[0, 0, 8, 0]); // version, client, entry size, page bits
            fa.extend_from_slice(&1u64.to_le_bytes()); // entries
            fa.extend_from_slice(&64u64.to_le_bytes()); // data block address
            let sum = object_header::checksum_lookup3(&fa);
            fa.extend_from_slice(&sum.to_le_bytes());
            fa.resize(64, 0);
            fa.extend_from_slice(b"FADB");
            fa.push(v);
            fa.resize(128, 0);
            let r = collect_fixed_array_chunks(&fa, 0, &[1], &[1], 4, 8, 8);
            assert_eq!(kind(r), "unsupported", "FADB {v}");
        }
    }

    /// The listing's filter probe refuses a filtered Fixed Array that counts
    /// more entries than a chunk index may hold, as the read does, without
    /// reading its data block (#2518): the block's checksum would otherwise
    /// be looked for past every entry the count states. In a 4 KiB file the
    /// entries run past its end, which is damage; over a source that declares
    /// the room, the count is the limit (#2508).
    #[test]
    fn the_probe_refuses_a_fixed_array_past_the_index_cap_unread() {
        use fieldglass_core::testing::Recording;
        let mut fa = b"FAHD".to_vec();
        // Version, client (filtered), entry size (address, 4-byte size,
        // mask), page bits.
        fa.extend_from_slice(&[0, 1, 16, 63]);
        fa.extend_from_slice(&(1u64 << 40).to_le_bytes()); // entries
        fa.extend_from_slice(&64u64.to_le_bytes()); // data block address
        let sum = object_header::checksum_lookup3(&fa);
        fa.extend_from_slice(&sum.to_le_bytes());
        fa.resize(64, 0);
        fa.extend_from_slice(b"FADB");
        fa.extend_from_slice(&[0, 1]);
        fa.resize(4096, 0);
        let source = Recording::new(fa.as_slice());
        let chunked = ChunkedLayout {
            chunk_dims: vec![1],
            element_size: 4,
            index: ChunkIndex::FixedArray(Some(0)),
        };
        let err = first_block_mask(&source, &chunked, &Hdf5Probe::new(0, 8, 8))
            .expect_err("more entries than the file holds");
        assert!(
            err.to_string()
                .contains("Fixed Array data block runs past end of file"),
            "{err}"
        );
        assert!(
            source
                .reads()
                .iter()
                .all(|r| r.end().is_some_and(|e| e <= 64)),
            "{:?}",
            source.reads()
        );
        let source = Recording::new(Declared::new(fa.as_slice(), u64::MAX / 2));
        let err = first_block_mask(&source, &chunked, &Hdf5Probe::new(0, 8, 8))
            .expect_err("more entries than an index holds");
        assert_eq!(
            grid_limit::<()>(Err(err)),
            Some(("chunks in one HDF5 Fixed Array chunk index", Some(1 << 40)))
        );
        assert!(
            source
                .reads()
                .iter()
                .all(|r| r.end().is_some_and(|e| e <= 64)),
            "{:?}",
            source.reads()
        );
    }

    /// A filtered chunk too large to address is refused as too large, not as
    /// a corrupt file, on 64-bit and 32-bit targets alike (#970). An
    /// unfiltered one keeps its parse error.
    #[test]
    fn a_filtered_chunk_past_usize_is_too_large_not_corrupt() {
        use fieldglass_core::array::ArrayError;
        let too_large = |r: Result<usize, FieldglassError>| {
            matches!(
                r,
                Err(FieldglassError::Array(
                    ArrayError::FieldTooLarge { .. } | ArrayError::ChunkTooLarge { .. }
                ))
            )
        };
        let max = u64::from(u32::MAX);
        // Past `u64` in values: past `usize` everywhere.
        let past_u64 = [max, max, max];
        assert!(matches!(
            chunk_byte_size(&past_u64, 4, true),
            Err(FieldglassError::Array(ArrayError::FieldTooLarge {
                elements: u64::MAX,
                ..
            }))
        ));
        assert!(matches!(
            chunk_byte_size(&past_u64, 4, false),
            Err(FieldglassError::Parse(_))
        ));
        // Fits `u64` in values, past it in bytes on 64-bit; past `usize` in
        // values already on 32-bit.
        assert!(too_large(chunk_byte_size(&[max, max], 8, true)));
        assert!(matches!(
            chunk_byte_size(&[max, max], 8, false),
            Err(FieldglassError::Parse(_))
        ));
        // 2^32 values: the wasm32 case. Overflows there, and is a plain size
        // on 64-bit, where `check_chunk_size` refuses it before any read.
        let wasm = [1 << 16, 1 << 16];
        #[cfg(target_pointer_width = "32")]
        assert!(too_large(chunk_byte_size(&wasm, 4, true)));
        #[cfg(target_pointer_width = "64")]
        {
            assert_eq!(chunk_byte_size(&wasm, 4, true).unwrap(), 1 << 34);
            assert!(too_large(
                super::super::filter::check_chunk_size(&wasm, 1 << 34).map(|()| 0)
            ));
        }
        assert_eq!(chunk_byte_size(&[4, 8], 8, true).unwrap(), 256);
    }

    /// The element-by-element walk `scatter_chunk` replaced (#837): every
    /// element of the chunk, placed when it lands inside the shape.
    fn scatter_reference(
        raw: &mut [u8],
        chunk: &[u8],
        shape: &[u64],
        chunk_dims: &[u32],
        origin: &[u64],
        elem: usize,
    ) {
        let rank = shape.len();
        let chunk_elems: usize = chunk_dims.iter().map(|&d| d as usize).product();
        let mut coord = vec![0usize; rank];
        for c in 0..chunk_elems {
            let mut rem = c;
            for d in (0..rank).rev() {
                coord[d] = rem % chunk_dims[d] as usize;
                rem /= chunk_dims[d] as usize;
            }
            let mut ds_index = 0u64;
            let mut in_bounds = true;
            for d in 0..rank {
                let ds_coord = origin[d] + coord[d] as u64;
                if ds_coord >= shape[d] {
                    in_bounds = false;
                    break;
                }
                ds_index = ds_index * shape[d] + ds_coord;
            }
            if in_bounds {
                let (src, dst) = (c * elem, ds_index as usize * elem);
                raw[dst..dst + elem].copy_from_slice(&chunk[src..src + elem]);
            }
        }
    }

    #[test]
    fn clipped_scatter_places_what_the_element_walk_placed() {
        // Ranks 1-3, interior, edge and oversized chunks, origins on and past
        // the shape, one- and four-byte elements.
        let cases: &[(&[u64], &[u32])] = &[
            (&[7], &[3]),
            (&[1], &[16]),
            (&[5, 4], &[2, 3]),
            (&[3, 2], &[8, 8]),
            (&[4, 3, 5], &[2, 2, 3]),
            (&[2, 1, 3], &[1, 4, 2]),
        ];
        for &(shape, chunk_dims) in cases {
            for elem in [1usize, 4] {
                let n: usize = shape.iter().product::<u64>() as usize;
                let chunk_elems: usize = chunk_dims.iter().map(|&d| d as usize).product();
                let chunk: Vec<u8> = (0..chunk_elems * elem)
                    .map(|i| (i % 251) as u8 + 1)
                    .collect();
                let grid: Vec<u64> = shape
                    .iter()
                    .zip(chunk_dims)
                    .map(|(&s, &c)| s.div_ceil(u64::from(c)) + 1)
                    .collect();
                for i in 0..grid.iter().product::<u64>() {
                    let origin = chunk_offset_from_linear(i, &grid, chunk_dims);
                    let mut got = vec![0u8; n * elem];
                    let mut want = vec![0u8; n * elem];
                    let chunk_shape: Vec<u64> = chunk_dims.iter().map(|&d| u64::from(d)).collect();
                    let whole: Vec<Range<u64>> = shape.iter().map(|&n| 0..n).collect();
                    copy_block_elements(&chunk, &chunk_shape, &origin, &whole, &mut got, elem);
                    scatter_reference(&mut want, &chunk, shape, chunk_dims, &origin, elem);
                    assert_eq!(
                        got, want,
                        "shape {shape:?} chunk {chunk_dims:?} origin {origin:?}"
                    );
                }
            }
        }
    }

    fn record(offset: &[u64]) -> ChunkRecord {
        ChunkRecord {
            address: 4096,
            size: 16,
            filter_mask: 0,
            offset: offset.to_vec(),
        }
    }

    /// [`chunks_in_region`] for a whole read, whose region is the shape.
    fn chunks_in_shape<'a>(
        chunks: &'a [ChunkRecord],
        shape: &[u64],
        chunk_dims: &[u32],
        pipeline_bits: u32,
    ) -> Result<Vec<&'a ChunkRecord>, FieldglassError> {
        let whole: Vec<Range<u64>> = shape.iter().map(|&n| 0..n).collect();
        chunks_in_region(chunks, shape, &whole, chunk_dims, pipeline_bits)
    }

    /// A region keeps exactly the chunks whose boxes it overlaps, and judges
    /// only those: a conflict in a chunk it does not read is not its failure.
    #[test]
    fn a_region_keeps_the_chunks_it_overlaps() {
        let (shape, dims) = ([10u64, 6], [4u32, 3]);
        let grid: Vec<ChunkRecord> = [[0, 0], [0, 3], [4, 0], [4, 3], [8, 0], [8, 3]]
            .iter()
            .map(|o| record(o))
            .collect();
        let origins = |region: &[Range<u64>]| -> Vec<Vec<u64>> {
            chunks_in_region(&grid, &shape, region, &dims, 1)
                .unwrap()
                .iter()
                .map(|c| c.offset.clone())
                .collect()
        };
        // One row inside the second chunk row: two chunks.
        assert_eq!(origins(&[5..6, 0..6]), [vec![4, 0], vec![4, 3]]);
        // A region ending exactly on a chunk boundary does not pull in the next.
        assert_eq!(origins(&[0..4, 0..3]), [vec![0, 0]]);
        // One cell at the far corner: the ragged edge chunk.
        assert_eq!(origins(&[9..10, 5..6]), [vec![8, 3]]);
        // An empty range overlaps nothing.
        assert!(origins(&[3..3, 0..6]).is_empty());

        let mut conflicting = grid.iter().map(|c| record(&c.offset)).collect::<Vec<_>>();
        let mut other = record(&[8, 3]);
        other.address += 64;
        conflicting.push(other);
        assert!(chunks_in_region(&conflicting, &shape, &[0..4, 0..6], &dims, 1).is_ok());
        assert!(chunks_in_region(&conflicting, &shape, &[8..10, 3..6], &dims, 1).is_err());
    }

    #[test]
    fn chunk_records_are_held_to_the_grid() {
        let (shape, dims) = ([10u64, 6], [4u32, 3]);
        // Every cell once, plus one past the shape: the last is skipped unread.
        let chunks = vec![
            record(&[0, 0]),
            record(&[0, 3]),
            record(&[4, 0]),
            record(&[4, 3]),
            record(&[8, 0]),
            record(&[8, 3]),
            record(&[12, 0]),
        ];
        let kept = chunks_in_shape(&chunks, &shape, &dims, 1).expect("a valid index");
        assert_eq!(kept.len(), 6);

        // The same record twice, wherever the repeat sits, is read once.
        let dup = vec![record(&[4, 3]), record(&[0, 0]), record(&[4, 3])];
        let kept = chunks_in_shape(&dup, &shape, &dims, 1).expect("identical copies");
        let origins: Vec<&[u64]> = kept.iter().map(|c| c.offset.as_slice()).collect();
        assert_eq!(origins, [&[0u64, 0][..], &[4, 3]]);

        // Two records at one origin naming different storage are refused.
        for differ in [
            |r: &mut ChunkRecord| r.address += 64,
            |r: &mut ChunkRecord| r.size += 1,
            |r: &mut ChunkRecord| r.filter_mask = 1,
        ] {
            let mut other = record(&[4, 3]);
            differ(&mut other);
            let conflict = vec![record(&[4, 3]), record(&[0, 0]), other];
            let err = chunks_in_shape(&conflict, &shape, &dims, 1).expect_err("ambiguous");
            assert!(err.to_string().contains("two different chunks"), "{err}");
        }

        // Masks that differ only above the pipeline's filters name the same
        // stored chunk (#888); over a filter the pipeline has, they conflict.
        let mut masked = record(&[4, 3]);
        masked.filter_mask = 2;
        let pair = vec![record(&[4, 3]), masked];
        assert_eq!(chunks_in_shape(&pair, &shape, &dims, 1).unwrap().len(), 1);
        let err = chunks_in_shape(&pair, &shape, &dims, 3).expect_err("filter 1 differs");
        assert!(err.to_string().contains("two different chunks"), "{err}");

        // An origin off the chunk grid is refused inside the shape, and
        // skipped unread outside it like any other record there.
        let off = vec![record(&[2, 0])];
        let err = chunks_in_shape(&off, &shape, &dims, 1).expect_err("off the grid");
        assert!(err.to_string().contains("not on the chunk grid"), "{err}");
        let off_outside = vec![record(&[0, 0]), record(&[13, 1])];
        assert_eq!(
            chunks_in_shape(&off_outside, &shape, &dims, 1)
                .unwrap()
                .len(),
            1
        );

        // A conflict that lies wholly outside the shape is never read, so it is
        // skipped like any other record there.
        let mut far = record(&[12, 0]);
        far.address += 64;
        let outside = vec![record(&[0, 0]), record(&[12, 0]), far];
        assert_eq!(
            chunks_in_shape(&outside, &shape, &dims, 1).unwrap().len(),
            1
        );
    }

    /// The `what` and the stated count of a chunk-grid limit, or `None` for
    /// any other error.
    fn grid_limit<T: std::fmt::Debug>(
        result: Result<T, FieldglassError>,
    ) -> Option<(&'static str, Option<u64>)> {
        match result.unwrap_err() {
            FieldglassError::Array(fieldglass_core::array::ArrayError::ListingMayBeTooLarge {
                what,
                limit,
                stated,
                ..
            }) if limit == MAX_BTREE_NODES as u64 => Some((what, stated)),
            _ => None,
        }
    }

    /// The grid cap passes exactly `MAX_BTREE_NODES` chunks and refuses one
    /// more, naming the count (#2508).
    #[test]
    fn the_chunk_grid_cap_is_inclusive() {
        let most = MAX_BTREE_NODES as u64;
        assert_eq!(grid_within_limit(most, "chunks").unwrap(), MAX_BTREE_NODES);
        assert_eq!(
            grid_limit(grid_within_limit(most + 1, "chunks")),
            Some(("chunks", Some(most + 1)))
        );
    }

    /// A Fixed Array header: unfiltered, 8-byte entries, non-paged, holding
    /// `entries` with its data block at 64.
    fn fixed_array(entries: u64) -> Vec<u8> {
        let mut fa = b"FAHD".to_vec();
        fa.extend_from_slice(&[0, 0, 8, 63]); // version, client, entry size, page bits
        fa.extend_from_slice(&entries.to_le_bytes());
        fa.extend_from_slice(&64u64.to_le_bytes()); // data block address
        let sum = object_header::checksum_lookup3(&fa);
        fa.extend_from_slice(&sum.to_le_bytes());
        fa.resize(64, 0);
        fa.extend_from_slice(b"FADB");
        fa.resize(128, 0);
        fa
    }

    /// A Fixed Array whose entry count disagrees with its grid is damage, and
    /// so is one whose entries run past the end of the file, even when the
    /// grid is past the cap. One that agrees and fits, over a source that
    /// declares the room, is the limit (#2508).
    #[test]
    fn a_fixed_array_is_checked_for_damage_before_its_grid_meets_the_cap() {
        let big = MAX_BTREE_NODES as u64 + 1;
        let fa = fixed_array(5);
        let r = collect_fixed_array_chunks(&fa[..], 0, &[big], &[1], 4, 8, 8);
        assert_eq!(kind(r), "decode", "the count disagrees with the grid");
        let fa = fixed_array(big);
        let r = collect_fixed_array_chunks(&fa[..], 0, &[big], &[1], 4, 8, 8);
        assert_eq!(kind(r), "decode", "the entries run past the file");
        let declared = Declared::new(&fa[..], 1 << 40);
        let r = collect_fixed_array_chunks(&declared, 0, &[big], &[1], 4, 8, 8);
        assert_eq!(
            grid_limit(r),
            Some(("chunks in one HDF5 Fixed Array chunk index", Some(big)))
        );
    }

    /// Each kind of chunk index names the field that holds a chunk's
    /// address. A version-2 B-tree cut before its chunks end loses its nodes
    /// first in the files the tests have, so it is pinned here (#2458).
    #[test]
    fn each_chunk_index_names_the_field_holding_the_address() {
        let past_end = PastEnd {
            name: "v",
            base: 0,
            size: 64,
        };
        for (index, field) in [
            (ChunkIndex::BTreeV1(None), "its v1 B-tree child pointer"),
            (ChunkIndex::FixedArray(None), "its Fixed Array element"),
            (
                ChunkIndex::ExtensibleArray(None),
                "its Extensible Array element",
            ),
            (ChunkIndex::V2Btree(None), "its v2 B-tree record"),
        ] {
            assert_eq!(
                past_end.chunk(&index, 100, 16).to_string(),
                format!(
                    "parse error: variable \"v\": the 16 bytes of its chunk at offset 100 \
                     ({field}) run past the end of the 64-byte file (at variable \"v\")"
                )
            );
        }
    }

    /// The implicit index's faults that no file in the tests reaches: a grid
    /// past the cap, an address whose chunks end past `u64`, and chunks of
    /// more bytes than `u64` counts (#2458).
    #[test]
    fn an_implicit_index_past_the_file_is_worded_as_a_variable_is() {
        let past_end = PastEnd {
            name: "v",
            base: 0,
            size: 64,
        };
        let small = [0u8; 64];
        let said = |r: Result<Vec<ChunkRecord>, FieldglassError>| {
            r.map(|c| c.len()).expect_err("past the file").to_string()
        };
        let words =
            |detail: &str| format!("parse error: variable \"v\": {detail} (at variable \"v\")");
        let data = |bytes: &str, at: u64| {
            words(&format!(
                "the {bytes} of its chunks at offset {at} (its data layout's address) run past the \
                 end of the 64-byte file"
            ))
        };
        let big = MAX_BTREE_NODES as u64 + 1;
        assert_eq!(
            said(collect_implicit_chunks(
                &small[..],
                0,
                &[big],
                &[1],
                1,
                past_end
            )),
            data(&format!("{big} bytes"), 0)
        );
        let near = u64::MAX - 1;
        assert_eq!(
            said(collect_implicit_chunks(
                &small[..],
                near,
                &[8],
                &[1],
                4,
                past_end
            )),
            data("32 bytes", near)
        );
        let shape = words("its shape gives more bytes than any file can hold");
        // The last has a chunk count past `u64`, at one byte a chunk.
        for (dims, bytes) in [
            ([1u64 << 62, 1], 8),
            ([1 << 40, 1 << 40], 8),
            ([1 << 40, 1 << 40], 1),
        ] {
            assert_eq!(
                said(collect_implicit_chunks(
                    &small[..],
                    0,
                    &dims,
                    &[1, 1],
                    bytes,
                    past_end
                )),
                shape
            );
        }
    }

    /// An implicit index allocates every chunk, so a grid whose chunks run
    /// past the end of the file is damage; one that fits, over a source that
    /// declares the room, is the limit (#2508).
    #[test]
    fn an_implicit_index_past_the_file_is_damage_before_the_cap() {
        let big = MAX_BTREE_NODES as u64 + 1;
        let small = [0u8; 64];
        let past_end = PastEnd {
            name: "v",
            base: 0,
            size: 64,
        };
        let r = collect_implicit_chunks(&small[..], 0, &[big], &[1], 1, past_end);
        assert_eq!(kind(r), "decode");
        let declared = Declared::new(&small[..], 1 << 40);
        let r = collect_implicit_chunks(&declared, 0, &[big], &[1], 1, past_end);
        assert_eq!(
            grid_limit(r),
            Some(("chunks in one HDF5 implicit chunk index", Some(big)))
        );
    }

    /// An Extensible Array header of `max_nelmts_bits`, unfiltered.
    fn extensible_array(max_nelmts_bits: u8) -> Vec<u8> {
        let mut ea = b"EAHD".to_vec();
        // version, client, element size, max-nelmts bits, index block
        // elements, data block minimum, super block minimum, page bits
        ea.extend_from_slice(&[0, 0, 8, max_nelmts_bits, 4, 16, 4, 10]);
        ea.extend_from_slice(&[0; 6 * 8]); // statistics
        ea.extend_from_slice(&128u64.to_le_bytes()); // index block address
        let sum = object_header::checksum_lookup3(&ea);
        ea.extend_from_slice(&sum.to_le_bytes());
        ea.resize(256, 0);
        ea
    }

    /// [`extensible_array`] with its index block at 128: no elements or
    /// addresses set, and its checksum right when `sound`.
    fn extensible_array_indexed(max_nelmts_bits: u8, sound: bool) -> Vec<u8> {
        extensible_array_indexed_as(max_nelmts_bits, sound, 0)
    }

    /// [`extensible_array_indexed`] whose index block states `client_id`.
    fn extensible_array_indexed_as(max_nelmts_bits: u8, sound: bool, client_id: u8) -> Vec<u8> {
        let mut ea = extensible_array(max_nelmts_bits);
        let header = ExtensibleArrayHeader::read(&ea[..], 0, 8, 8).unwrap();
        let geometry = header.geometry().unwrap();
        let at = 6
            + 8
            + header.idx_blk_elmts * header.element_size
            + (geometry.ndblk_addrs + geometry.nsblk_addrs) * 8;
        ea.truncate(128);
        ea.extend_from_slice(b"EAIB");
        ea.extend_from_slice(&[0, client_id]); // version, client id
        ea.extend_from_slice(&0u64.to_le_bytes()); // header address
        ea.resize(128 + at, 0);
        let sum = object_header::checksum_lookup3(&ea[128..]) ^ u32::from(!sound);
        ea.extend_from_slice(&sum.to_le_bytes());
        ea
    }

    /// An Extensible Array holds at most 2^max_nelmts_bits elements, so a
    /// grid past that is damage, and so is a damaged index block, whose size
    /// the header sets. One sound, within its elements and past the cap is
    /// the limit (#2508).
    #[test]
    fn an_extensible_array_past_what_it_can_hold_is_damage_before_the_cap() {
        let big = MAX_BTREE_NODES as u64 + 1;
        let ea = extensible_array_indexed(20, true);
        let r = collect_extensible_array_chunks(&ea[..], 0, &[big], &[1], 4, 8, 8);
        assert_eq!(kind(r), "decode", "2^20 elements at most");
        let ea = extensible_array_indexed(32, false);
        let r = collect_extensible_array_chunks(&ea[..], 0, &[big], &[1], 4, 8, 8);
        assert_eq!(kind(r), "decode", "the index block's checksum is wrong");
        let ea = extensible_array_indexed(32, true);
        let r = collect_extensible_array_chunks(&ea[..], 0, &[big], &[1], 4, 8, 8);
        assert_eq!(
            grid_limit(r),
            Some(("chunks in one HDF5 extensible array chunk index", Some(big)))
        );
    }

    /// An Extensible Array index block whose client id is not its header's
    /// is damage, under the cap and past it, even with its checksum right
    /// (#2508).
    #[test]
    fn an_extensible_array_index_block_of_another_client_is_damage() {
        let ea = extensible_array_indexed_as(32, true, 1);
        for n in [5, MAX_BTREE_NODES as u64 + 1] {
            let err = collect_extensible_array_chunks(&ea[..], 0, &[n], &[1], 4, 8, 8)
                .expect_err("client 1 under a client-0 header");
            assert!(
                err.to_string()
                    .contains("Extensible Array index block client id disagrees"),
                "{n}: {err}"
            );
        }
    }

    /// An Extensible Array, unfiltered, of `page_bits` pages, whose index
    /// block at 128 holds no chunk: every element and address undefined,
    /// and its checksum right.
    fn extensible_array_paged_at(page_bits: u8) -> Vec<u8> {
        let mut ea = b"EAHD".to_vec();
        ea.extend_from_slice(&[0, 0, 8, 32, 4, 16, 4, page_bits]);
        ea.extend_from_slice(&[0; 6 * 8]); // statistics
        ea.extend_from_slice(&128u64.to_le_bytes()); // index block address
        let sum = object_header::checksum_lookup3(&ea);
        ea.extend_from_slice(&sum.to_le_bytes());
        ea.resize(128, 0);
        let header = ExtensibleArrayHeader::read(&ea[..], 0, 8, 8).unwrap();
        let geometry = header.geometry().unwrap();
        ea.extend_from_slice(b"EAIB");
        ea.extend_from_slice(&[0, 0]); // version, client id
        ea.extend_from_slice(&0u64.to_le_bytes()); // header address
        let slots = header.idx_blk_elmts + geometry.ndblk_addrs + geometry.nsblk_addrs;
        for _ in 0..slots {
            ea.extend_from_slice(&u64::MAX.to_le_bytes());
        }
        let sum = object_header::checksum_lookup3(&ea[128..]);
        ea.extend_from_slice(&sum.to_le_bytes());
        ea
    }

    /// The index block keeps no page bitmap, so a header whose pages are
    /// smaller than the data blocks the index block names is damage
    /// (#2531). With pages of 16 elements, super block 1's data blocks of
    /// 32 are paged; with pages of 32 none of the index block's are, and an
    /// array of no written chunk reads as fill.
    #[test]
    fn an_index_block_data_block_cannot_be_paged() {
        let ea = extensible_array_paged_at(4);
        let err = collect_extensible_array_chunks(&ea[..], 0, &[40], &[1], 4, 8, 8)
            .expect_err("pages of 16");
        assert!(
            matches!(&err, FieldglassError::Parse(m) if m.contains("no page bitmap")),
            "{err}"
        );
        // Super block 0's data blocks hold 16, a page's worth: not paged.
        let records = collect_extensible_array_chunks(&ea[..], 0, &[20], &[1], 4, 8, 8)
            .expect("only super block 0");
        assert!(records.is_empty());
        let ea = extensible_array_paged_at(5);
        let records =
            collect_extensible_array_chunks(&ea[..], 0, &[40], &[1], 4, 8, 8).expect("pages of 32");
        assert!(records.is_empty());
    }

    /// A filtered Fixed Array of six 16-byte entries in pages of two (page
    /// bits 1), its data block at 64: pages whose bit `bitmap` sets hold
    /// entries at address 4096 + i; entry `i` of page `p` has filter mask
    /// `1 << p`, the second of a page also bit 4. The others are left zero,
    /// as libhdf5 leaves a page it never wrote.
    fn fixed_array_paged(bitmap: u8) -> Vec<u8> {
        let mut fa = b"FAHD".to_vec();
        fa.extend_from_slice(&[0, 1, 16, 1]); // version, client, entry size, page bits
        fa.extend_from_slice(&6u64.to_le_bytes());
        fa.extend_from_slice(&64u64.to_le_bytes());
        let sum = object_header::checksum_lookup3(&fa);
        fa.extend_from_slice(&sum.to_le_bytes());
        fa.resize(64, 0);
        fa.extend_from_slice(b"FADB");
        fa.extend_from_slice(&[0, 1]);
        fa.extend_from_slice(&0u64.to_le_bytes()); // header address
        fa.push(bitmap);
        let sum = object_header::checksum_lookup3(&fa[64..]);
        fa.extend_from_slice(&sum.to_le_bytes());
        for page in 0..3u8 {
            let start = fa.len();
            for i in 0..2u64 {
                let entry = u64::from(page) * 2 + i;
                if bitmap & (0x80 >> page) != 0 {
                    fa.extend_from_slice(&(4096 + entry).to_le_bytes());
                    fa.extend_from_slice(&8u32.to_le_bytes()); // stored size
                    let mask = (1u32 << page) | ((i as u32) << 4);
                    fa.extend_from_slice(&mask.to_le_bytes());
                } else {
                    fa.extend_from_slice(&[0; 16]);
                }
            }
            let sum = object_header::checksum_lookup3(&fa[start..]);
            let sum = if bitmap & (0x80 >> page) != 0 { sum } else { 0 };
            fa.extend_from_slice(&sum.to_le_bytes());
        }
        fa
    }

    /// The listing's filter probe reads a paged Fixed Array's first written
    /// page, and only that page (#2531): the AND of its two chunks' masks,
    /// which a second page would clear. A Fixed Array with no page written
    /// holds no chunk to read.
    #[test]
    fn the_filter_probe_reads_a_paged_fixed_arrays_first_written_page() {
        let chunked = ChunkedLayout {
            chunk_dims: vec![1],
            element_size: 4,
            index: ChunkIndex::FixedArray(Some(0)),
        };
        let probe = Hdf5Probe::new(0, 8, 8);
        // Pages 1 and 2 written: page 1's masks are 0b10 and 0b1_0010.
        let fa = fixed_array_paged(0b0110_0000);
        assert_eq!(
            first_block_mask(&fa[..], &chunked, &probe).unwrap(),
            Some(0b10)
        );
        // Pages 0 and 2.
        let fa = fixed_array_paged(0b1010_0000);
        assert_eq!(
            first_block_mask(&fa[..], &chunked, &probe).unwrap(),
            Some(0b1)
        );
        // Page 2 alone.
        let fa = fixed_array_paged(0b0010_0000);
        assert_eq!(
            first_block_mask(&fa[..], &chunked, &probe).unwrap(),
            Some(0b100)
        );
        let fa = fixed_array_paged(0);
        assert_eq!(first_block_mask(&fa[..], &chunked, &probe).unwrap(), None);
        // The read takes the same pages: 2 and 3, then 4 and 5.
        let fa = fixed_array_paged(0b0110_0000);
        let records = collect_fixed_array_chunks(&fa[..], 0, &[6], &[1], 4, 8, 8).unwrap();
        let read: Vec<(u64, u32, Vec<u64>)> = records
            .iter()
            .map(|r| (r.address, r.filter_mask, r.offset.clone()))
            .collect();
        assert_eq!(
            read,
            [
                (4098, 0b10, vec![2]),
                (4099, 0b1_0010, vec![3]),
                (4100, 0b100, vec![4]),
                (4101, 0b1_0100, vec![5]),
            ]
        );
    }

    /// A Fixed Array of exactly one page of entries is not paged: its data
    /// block holds the entries itself (libhdf5 pages only past a page).
    #[test]
    fn a_fixed_array_of_one_pages_worth_is_not_paged() {
        let mut fa = b"FAHD".to_vec();
        fa.extend_from_slice(&[0, 0, 8, 1]); // version, client, entry size, page bits
        fa.extend_from_slice(&2u64.to_le_bytes());
        fa.extend_from_slice(&64u64.to_le_bytes());
        let sum = object_header::checksum_lookup3(&fa);
        fa.extend_from_slice(&sum.to_le_bytes());
        fa.resize(64, 0);
        fa.extend_from_slice(b"FADB");
        fa.extend_from_slice(&[0, 0]);
        fa.extend_from_slice(&0u64.to_le_bytes()); // header address
        fa.extend_from_slice(&5000u64.to_le_bytes());
        fa.extend_from_slice(&5004u64.to_le_bytes());
        let sum = object_header::checksum_lookup3(&fa[64..]);
        fa.extend_from_slice(&sum.to_le_bytes());
        let records = collect_fixed_array_chunks(&fa[..], 0, &[2], &[1], 4, 8, 8).unwrap();
        let addresses: Vec<u64> = records.iter().map(|r| r.address).collect();
        assert_eq!(addresses, [5000, 5004]);
    }

    /// An Extensible Array whose super block 0 is reached through a
    /// secondary block (one data-block pointer per super block, so the index
    /// block names no data block) with data blocks of 16 elements in pages
    /// of 8. Its secondary block at 512 names one data block at 1024, whose
    /// pages `bitmap` marks; page `p` holds elements at 8192 + 8p + i.
    fn extensible_array_paged_secondary(bitmap: u8) -> Vec<u8> {
        let mut ea = b"EAHD".to_vec();
        // version, client, element size, max-nelmts bits, index block
        // elements, data block minimum, super block minimum, page bits
        ea.extend_from_slice(&[0, 0, 8, 32, 4, 16, 1, 3]);
        ea.extend_from_slice(&[0; 6 * 8]); // statistics
        ea.extend_from_slice(&128u64.to_le_bytes()); // index block address
        let sum = object_header::checksum_lookup3(&ea);
        ea.extend_from_slice(&sum.to_le_bytes());
        ea.resize(128, 0);
        let header = ExtensibleArrayHeader::read(&ea[..], 0, 8, 8).unwrap();
        let geometry = header.geometry().unwrap();
        assert_eq!((geometry.nsblks_direct, geometry.ndblk_addrs), (0, 0));
        ea.extend_from_slice(b"EAIB");
        ea.extend_from_slice(&[0, 0]);
        ea.extend_from_slice(&0u64.to_le_bytes()); // header address
        for _ in 0..header.idx_blk_elmts {
            ea.extend_from_slice(&u64::MAX.to_le_bytes());
        }
        ea.extend_from_slice(&512u64.to_le_bytes()); // super block 0
        for _ in 1..geometry.nsblk_addrs {
            ea.extend_from_slice(&u64::MAX.to_le_bytes());
        }
        let sum = object_header::checksum_lookup3(&ea[128..]);
        ea.extend_from_slice(&sum.to_le_bytes());
        ea.resize(512, 0);
        ea.extend_from_slice(b"EASB");
        ea.extend_from_slice(&[0, 0]);
        ea.extend_from_slice(&0u64.to_le_bytes()); // header address
        ea.extend_from_slice(&[0; 4]); // block offset
        ea.push(bitmap); // one data block of two pages: one byte
        ea.extend_from_slice(&1024u64.to_le_bytes());
        let sum = object_header::checksum_lookup3(&ea[512..]);
        ea.extend_from_slice(&sum.to_le_bytes());
        ea.resize(1024, 0);
        ea.extend_from_slice(b"EADB");
        ea.extend_from_slice(&[0, 0]);
        ea.extend_from_slice(&0u64.to_le_bytes()); // header address
        ea.extend_from_slice(&[0; 4]); // block offset
        let sum = object_header::checksum_lookup3(&ea[1024..]);
        ea.extend_from_slice(&sum.to_le_bytes());
        for page in 0..2u64 {
            let start = ea.len();
            for i in 0..8u64 {
                if bitmap & (0x80 >> page) != 0 {
                    ea.extend_from_slice(&(8192 + 8 * page + i).to_le_bytes());
                } else {
                    ea.extend_from_slice(&[0; 8]);
                }
            }
            let sum = object_header::checksum_lookup3(&ea[start..]);
            ea.extend_from_slice(&sum.to_le_bytes());
        }
        ea
    }

    /// A paged data block in the first super block a secondary block names
    /// reads its written pages, each at its place in the block, and leaves
    /// the rest as fill (#2531).
    #[test]
    fn a_paged_data_block_in_the_first_secondary_super_block_reads() {
        let first = |records: Vec<ChunkRecord>| -> Vec<(u64, u64)> {
            records.iter().map(|r| (r.offset[0], r.address)).collect()
        };
        let ea = extensible_array_paged_secondary(0b0100_0000);
        let records = collect_extensible_array_chunks(&ea[..], 0, &[20], &[1], 4, 8, 8).unwrap();
        let want: Vec<(u64, u64)> = (0..8).map(|i| (12 + i, 8200 + i)).collect();
        assert_eq!(first(records), want, "page 1 alone");
        // The array ends inside page 0: element 4 + 2 is the last.
        let ea = extensible_array_paged_secondary(0b1100_0000);
        let records = collect_extensible_array_chunks(&ea[..], 0, &[7], &[1], 4, 8, 8).unwrap();
        assert_eq!(first(records), [(4, 8192), (5, 8193), (6, 8194)]);
    }

    /// An Extensible Array with one data-block pointer per super block, data
    /// blocks from 16 elements and pages of 16, so super block 4 holds four
    /// data blocks of 64 elements in four pages each. Only that super block
    /// is allocated: its secondary block at 512 names data block 3 alone, at
    /// 1024, and its bitmap (four bytes, one per data block) sets bits 13 and
    /// 15, data block 3's pages 1 and 3. Page `p` of that block holds
    /// elements at 9000 + 16p + i.
    fn extensible_array_fourth_block_paged() -> Vec<u8> {
        let mut ea = b"EAHD".to_vec();
        ea.extend_from_slice(&[0, 0, 8, 32, 4, 16, 1, 4]);
        ea.extend_from_slice(&[0; 6 * 8]); // statistics
        ea.extend_from_slice(&128u64.to_le_bytes()); // index block address
        let sum = object_header::checksum_lookup3(&ea);
        ea.extend_from_slice(&sum.to_le_bytes());
        ea.resize(128, 0);
        let header = ExtensibleArrayHeader::read(&ea[..], 0, 8, 8).unwrap();
        let geometry = header.geometry().unwrap();
        ea.extend_from_slice(b"EAIB");
        ea.extend_from_slice(&[0, 0]);
        ea.extend_from_slice(&0u64.to_le_bytes()); // header address
        for _ in 0..header.idx_blk_elmts {
            ea.extend_from_slice(&u64::MAX.to_le_bytes());
        }
        for slot in 0..geometry.nsblk_addrs {
            let addr = if slot == 4 { 512 } else { u64::MAX };
            ea.extend_from_slice(&addr.to_le_bytes());
        }
        let sum = object_header::checksum_lookup3(&ea[128..]);
        ea.extend_from_slice(&sum.to_le_bytes());
        ea.resize(512, 0);
        ea.extend_from_slice(b"EASB");
        ea.extend_from_slice(&[0, 0]);
        ea.extend_from_slice(&0u64.to_le_bytes()); // header address
        ea.extend_from_slice(&240u32.to_le_bytes()); // block offset
        // Bits 12 to 15 are data block 3's pages, packed into byte 1.
        ea.extend_from_slice(&[0, 0b0000_0101, 0, 0]);
        for k in 0..4u64 {
            let addr = if k == 3 { 1024 } else { u64::MAX };
            ea.extend_from_slice(&addr.to_le_bytes());
        }
        let sum = object_header::checksum_lookup3(&ea[512..]);
        ea.extend_from_slice(&sum.to_le_bytes());
        ea.resize(1024, 0);
        ea.extend_from_slice(b"EADB");
        ea.extend_from_slice(&[0, 0]);
        ea.extend_from_slice(&0u64.to_le_bytes()); // header address
        ea.extend_from_slice(&432u32.to_le_bytes()); // block offset
        let sum = object_header::checksum_lookup3(&ea[1024..]);
        ea.extend_from_slice(&sum.to_le_bytes());
        for page in 0..4u64 {
            let start = ea.len();
            for i in 0..16u64 {
                if page % 2 == 1 {
                    ea.extend_from_slice(&(9000 + 16 * page + i).to_le_bytes());
                } else {
                    ea.extend_from_slice(&[0; 8]);
                }
            }
            let sum = object_header::checksum_lookup3(&ea[start..]);
            let sum = if page % 2 == 1 { sum } else { 0 };
            ea.extend_from_slice(&sum.to_le_bytes());
        }
        ea
    }

    /// The fourth data block of a super block, in four pages: its page-init
    /// bits follow the other blocks' in one run, not a byte per block, and
    /// its pages 1 and 3 hold chunks 436 + 16 to 436 + 31 and 436 + 48 to
    /// 436 + 63 (#2531).
    #[test]
    fn a_fourth_data_block_of_four_pages_reads_its_written_pages() {
        let ea = extensible_array_fourth_block_paged();
        let records = collect_extensible_array_chunks(&ea[..], 0, &[500], &[1], 4, 8, 8).unwrap();
        let got: Vec<(u64, u64)> = records.iter().map(|r| (r.offset[0], r.address)).collect();
        let want: Vec<(u64, u64)> = [1u64, 3]
            .iter()
            .flat_map(|&p| (0..16).map(move |i| (436 + 16 * p + i, 9000 + 16 * p + i)))
            .collect();
        assert_eq!(got, want);
    }

    /// Bit 0 of a page-init bitmap is the high bit of its first byte, and a
    /// bit past the bitmap is clear (libhdf5 `H5VM_bit_get`).
    #[test]
    fn page_init_bits_run_from_the_high_bit() {
        let bitmap = [0b1000_0001, 0b0100_0000];
        let set: Vec<u64> = (0..24).filter(|&b| page_initialized(&bitmap, b)).collect();
        assert_eq!(set, [0, 7, 9]);
        assert!(!page_initialized(&bitmap, u64::MAX));
    }

    /// [`fixed_array`] of `entries` whose data block is sound: unwritten
    /// entries and the block's checksum.
    fn fixed_array_sealed(entries: u64) -> Vec<u8> {
        let mut fa = fixed_array(entries);
        fa.truncate(64);
        fa.extend_from_slice(b"FADB");
        fa.extend_from_slice(&[0, 0]); // version, client id
        fa.extend_from_slice(&0u64.to_le_bytes()); // header address
        for _ in 0..entries {
            fa.extend_from_slice(&u64::MAX.to_le_bytes());
        }
        let sum = object_header::checksum_lookup3(&fa[64..]);
        fa.extend_from_slice(&sum.to_le_bytes());
        fa
    }

    /// A sound Fixed Array under the cap is read in two reads, its header
    /// and its data block: the prefix check past the cap costs it none
    /// (#2508).
    #[test]
    fn a_fixed_array_under_the_cap_reads_its_header_and_its_block_once() {
        use fieldglass_core::testing::Recording;
        let fa = fixed_array_sealed(2);
        let source = Recording::new(fa.as_slice());
        let records = collect_fixed_array_chunks(&source, 0, &[2], &[1], 4, 8, 8).unwrap();
        assert!(records.is_empty(), "both entries are unwritten");
        assert_eq!(
            source.reads(),
            [ByteRange::new(0, 64), ByteRange::new(64, 34)]
        );
    }

    /// Past the cap, a data block of a version this reader doesn't know is
    /// unsupported, and one of another client is damage, not the limit
    /// (#2508).
    #[test]
    fn a_fixed_array_data_block_prefix_is_read_before_the_cap() {
        let big = MAX_BTREE_NODES as u64 + 1;
        let mut fa = fixed_array(big);
        fa[68] = 1; // version
        let declared = Declared::new(&fa[..], 1 << 40);
        let r = collect_fixed_array_chunks(&declared, 0, &[big], &[1], 4, 8, 8);
        assert_eq!(kind(r), "unsupported", "data block version 1");
        let mut fa = fixed_array(big);
        fa[69] = 1; // client id, under a client-0 header
        let declared = Declared::new(&fa[..], 1 << 40);
        let err =
            collect_fixed_array_chunks(&declared, 0, &[big], &[1], 4, 8, 8).expect_err("client 1");
        assert!(
            err.to_string()
                .contains("Fixed Array data block client id disagrees"),
            "{err}"
        );
    }

    /// A Fixed Array data block whose signature is not one is damage at any
    /// count, so it is refused before the count meets the cap, even over a
    /// source that declares room for every entry (#2508).
    #[test]
    fn a_fixed_array_data_block_that_is_not_one_is_damage_before_the_cap() {
        let big = MAX_BTREE_NODES as u64 + 1;
        let mut fa = fixed_array(big);
        fa[64..68].copy_from_slice(b"XXXX");
        let declared = Declared::new(&fa[..], 1 << 40);
        let r = collect_fixed_array_chunks(&declared, 0, &[big], &[1], 4, 8, 8);
        assert_eq!(kind(r), "decode");
    }

    /// A Fixed Array data block takes at least its 6-byte prefix, its
    /// header address, its entries and its 4-byte checksum: a file of
    /// exactly that holds it, and one byte less is damage (#2508).
    #[test]
    fn a_fixed_array_data_block_must_fit_its_prefix_entries_and_checksum() {
        let mut fa = fixed_array(2);
        let least = 64 + 4 + 1 + 1 + 8 + 2 * 8 + 4;
        fa.resize(least, 0);
        let header = FixedArrayHeader::read(&fa[..], 0, 8, 8).unwrap();
        assert!(header.entries_within_file(&fa[..], 8).is_ok());
        assert_eq!(
            kind::<()>(header.entries_within_file(&fa[..least - 1], 8)),
            "decode"
        );
    }
}

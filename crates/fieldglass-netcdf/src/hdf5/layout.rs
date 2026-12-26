//! HDF5 Data Layout message (`0x0008`) decoder (issue #121, under #33). Tells
//! value decode *where* and *how* a dataset's raw elements are stored:
//!
//! * **Compact** — the elements live inline in the message body itself (tiny
//!   datasets).
//! * **Contiguous** — one unbroken run of elements at a file address.
//! * **Chunked** — the elements are split into fixed-size chunks, each stored
//!   (and optionally filtered) separately and located through a chunk index.
//!
//! Versions **3**, **4**, and **5** of the message are decoded. Version 3 is the
//! layout `libhdf5` has written since 1.6; its chunked form indexes the chunks
//! with a **version-1 B-tree** (node type 1). Version 4 is what libhdf5 ≥ 1.10
//! writes under the "latest format", and its chunked form selects among five
//! chunk indexes — single chunk, implicit, fixed array, extensible array, and v2
//! B-tree. Version 5 is what libhdf5 2.0 writes for a **filtered** chunked
//! dataset; its chunked class is encoded byte-for-byte like version 4, so both
//! share one parser. This decoder handles four of the five chunk indexes:
//! **single chunk** (whole dataset is one chunk), **fixed array** (fixed-shape
//! multi-chunk), and **extensible array** (one unlimited dimension), each for
//! both filtered and unfiltered chunks, plus **implicit** (fixed-shape,
//! early-allocated, unfiltered chunks stored contiguously with no on-disk
//! index). The v2-B-tree index is recognized and rejected with a clear per-index
//! error rather than mis-read — it remains a tracked follow-up (#216).
//!
//! Reference: HDF5 file format specification version 3, "Data Layout Message"
//! (version 4 chunked storage property description) and "The Fixed Array Index".

use super::Hdf5Probe;
use super::object_header::{is_undefined_address, read_uint_le, read_usize_le};
use fieldglass_core::FieldglassError;

// Layout class codes (the byte after the version).
const CLASS_COMPACT: u8 = 0;
const CLASS_CONTIGUOUS: u8 = 1;
const CLASS_CHUNKED: u8 = 2;
const CLASS_VIRTUAL: u8 = 3;

/// Upper bound on a chunked dataset's rank — guards a corrupt dimensionality
/// byte. Real chunked datasets top out at a handful of dimensions.
const MAX_CHUNK_RANK: usize = 32;

/// Where a dataset's raw elements live and how they're stored.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub(crate) enum DataLayout {
    /// Elements stored inline in the layout message body.
    Compact {
        /// The elements themselves, inline in the layout message.
        data: Vec<u8>,
    },
    /// One contiguous run at `address`; `size` bytes. `address` is `None` when
    /// the storage is unallocated (undefined-address sentinel) — the dataset
    /// reads entirely as its fill value.
    Contiguous {
        /// Byte offset of the run, or `None` when storage is unallocated.
        address: Option<u64>,
        /// Length of the run in bytes.
        size: u64,
    },
    /// Chunked storage, located through a chunk index (see [`ChunkIndex`]).
    Chunked(ChunkedLayout),
}

/// A chunked dataset's geometry and chunk-index location.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ChunkedLayout {
    /// Chunk edge lengths in elements, in dataset dimension order. Excludes the
    /// trailing element-size pseudo-dimension carried on disk.
    pub chunk_dims: Vec<u32>,
    /// Element size in bytes (the trailing on-disk chunk dimension).
    pub element_size: u32,
    /// How (and where) the chunks are indexed.
    pub index: ChunkIndex,
}

/// The chunk index that locates a chunked dataset's chunks. Version-3 messages
/// always use a version-1 B-tree; version-4 messages select among several — of
/// which single chunk, implicit, fixed array, extensible array, and v2 B-tree
/// are decoded here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ChunkIndex {
    /// Version-1 B-tree (node type 1) at the given address. `None` when no chunk
    /// has been written yet (undefined-address sentinel) — the dataset reads
    /// entirely as its fill value.
    BTreeV1(Option<u64>),
    /// The whole dataset is a single chunk, stored inline in the layout message
    /// (v4 chunk index type 1). `None` when the chunk is unallocated.
    SingleChunk(Option<SingleChunk>),
    /// Fixed-shape, early-allocated, unfiltered dataset with an Implicit index
    /// (v4 chunk index type 2): the chunks are stored contiguously in row-major
    /// chunk order with no on-disk index structure, so the value is the base
    /// address of that contiguous chunk array. `None` when unallocated.
    Implicit(Option<u64>),
    /// Fixed-shape dataset indexed by a Fixed Array (v4 chunk index type 3); the
    /// address is that of the "FAHD" header. `None` when unallocated.
    FixedArray(Option<u64>),
    /// Unlimited-dimension dataset indexed by an Extensible Array (v4 chunk index
    /// type 4); the address is that of the "EAHD" header. `None` when unallocated.
    ExtensibleArray(Option<u64>),
    /// Dataset indexed by a version-2 B-tree (v4 chunk index type 5), which
    /// libhdf5 selects for a chunked dataset with more than one unlimited
    /// dimension; the address is that of the "BTHD" header. `None` when
    /// unallocated.
    V2Btree(Option<u64>),
}

/// The inline location of a single-chunk dataset's one chunk (v4 index type 1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SingleChunk {
    /// File address of the chunk's raw (possibly filtered) bytes.
    pub address: u64,
    /// On-disk filtered byte size when the chunk is filtered; `None` for an
    /// unfiltered chunk, whose size is the full uncompressed chunk byte size.
    pub filtered_size: Option<u64>,
    /// Filter mask (which filters were skipped for this chunk); 0 when unfiltered.
    pub filter_mask: u32,
}

/// Decode a Data Layout message body.
pub(crate) fn decode(body: &[u8], probe: &Hdf5Probe) -> Result<DataLayout, FieldglassError> {
    let version = *body
        .first()
        .ok_or_else(|| FieldglassError::Parse("empty data layout message".into()))?;
    // HDF5 file format specification 4.0, IV.A.3.i "The Data Layout Message":
    // versions 1 to 5 are defined, so 0 is damage. A version above 5 may be
    // defined by a newer edition: valid, and not readable by this build
    // (orchestrator decision, #1061). Versions 1 and 2 are defined and not
    // read here.
    if !(1..=5).contains(&version) {
        return Err(super::version_out_of_range(
            "data layout message",
            version,
            1,
            5,
        ));
    }
    if version < 3 {
        return Err(refuse_v1_v2(body, version, probe));
    }
    let class = *body
        .get(1)
        .ok_or_else(|| FieldglassError::Parse("truncated data layout message".into()))?;
    // The chunked layout differs between message versions; compact and
    // contiguous share one encoding across all of them. Version 5 (written by
    // libhdf5 2.0 for a filtered chunked dataset) encodes the chunked class
    // byte-for-byte like version 4 — only the version number differs — so both
    // route through the same parser.
    if class == CLASS_CHUNKED {
        return if version == 3 {
            decode_chunked(body, probe)
        } else {
            decode_chunked_v4(body, probe)
        };
    }

    let osize = probe.offset_size as usize;
    let lsize = probe.length_size as usize;

    match class {
        CLASS_COMPACT => {
            // size (2 bytes) then `size` bytes of inline data.
            let size = read_usize_le(body, 2, 2)?;
            let start = 4usize;
            let end = start
                .checked_add(size)
                .filter(|&e| e <= body.len())
                .ok_or_else(|| {
                    FieldglassError::Parse("compact layout data overruns the message".into())
                })?;
            Ok(DataLayout::Compact {
                data: body[start..end].to_vec(),
            })
        }
        CLASS_CONTIGUOUS => {
            // address (offset_size) then size (length_size).
            let raw_addr = read_uint_le(body, 2, osize)?;
            let size = read_uint_le(body, 2 + osize, lsize)?;
            let address = if is_undefined_address(raw_addr, probe.offset_size) {
                None
            } else {
                Some(raw_addr)
            };
            Ok(DataLayout::Contiguous { address, size })
        }
        // CLASS_CHUNKED is dispatched above (its encoding is version-specific).
        // Class 3 is a virtual dataset: valid from message version 4, and not
        // read here (#1061). Specification 4.0, IV.A.3.i: the classes of a
        // version 3 message are 0 to 2, and "Virtual: This is only supported
        // for version 4 of the Data Layout message" (version 5 "is identical
        // to version 4" for it). So class 3 at version 3 is damage (#2563),
        // as libhdf5's `H5O__layout_decode` has it.
        CLASS_VIRTUAL if version < 4 => Err(FieldglassError::Parse(format!(
            "HDF5 virtual dataset layout (class 3) in a version {version} data \
             layout message, which the format defines from version 4"
        ))),
        CLASS_VIRTUAL => {
            // The properties are the address of a global heap collection
            // (offset_size) and an index into it (4 bytes). A message too
            // short to hold them is damage, not a dataset to name as virtual.
            if body.len() < 2 + osize + 4 {
                return Err(FieldglassError::Parse(
                    "truncated virtual dataset layout message".into(),
                ));
            }
            Err(FieldglassError::UnsupportedSection(
                "HDF5 virtual dataset layout (class 3) is not read".into(),
            ))
        }
        other => Err(FieldglassError::Parse(format!(
            "HDF5 data layout class {other} is none the format defines (0 to 3)"
        ))),
    }
}

/// Whether `body`, a data layout message [`decode`] refused as unsupported,
/// was refused as a virtual dataset's (#2444): class 3 at message version 4
/// or 5.
pub(crate) fn is_virtual(body: &[u8]) -> bool {
    matches!(body, [4..=5, CLASS_VIRTUAL, ..])
}

/// The refusal of `body`, a version 1 or 2 data layout message: `Parse` when
/// it is damaged, and otherwise `UnsupportedSection`, as those versions are
/// not read (#2578).
///
/// Specification 4.0, IV.A.3.i, "Data Layout Message (Versions 1 and 2)": an
/// 8-byte head (version, dimensionality, layout class, five reserved bytes),
/// then a data address for contiguous and chunked storage, one 4-byte entry
/// per dimensionality, and for compact storage a 4-byte data size and the
/// data. The classes are 0 to 2. Compact and contiguous storage store d
/// entries, d being the dataspace rank, and chunked storage d + 1, so a
/// chunked message needs a dimensionality of at least 1. A dimensionality of
/// 0 for the other two is a scalar dataspace, and valid.
///
/// libhdf5's `H5O__layout_decode` refuses the same damage. It also refuses a
/// compact or contiguous message of dimensionality 0 ("dimensionality is out
/// of range") and a chunked one of dimensionality 1 ("bad dimensions for
/// chunked storage"). The specification allows both, so they are refused
/// here as not read, not as damage: a known divergence, recorded in the
/// fixtures' NOTICE.md.
fn refuse_v1_v2(body: &[u8], version: u8, probe: &Hdf5Probe) -> FieldglassError {
    let truncated =
        || FieldglassError::Parse(format!("truncated version {version} data layout message"));
    let &[_, dimensionality, class, ..] = body else {
        return truncated();
    };
    // The class and dimensionality are checked even in a message cut short
    // after them.
    if class > CLASS_CHUNKED {
        return FieldglassError::Parse(format!(
            "HDF5 data layout class {class} in a version {version} data layout \
             message, whose classes are 0 to 2"
        ));
    }
    if class == CLASS_CHUNKED && dimensionality == 0 {
        return FieldglassError::Parse(format!(
            "chunked layout dimensionality 0 in a version {version} data layout \
             message, which stores the chunk's dimensions and the element size"
        ));
    }
    let address = if class == CLASS_COMPACT {
        0
    } else {
        u64::from(probe.offset_size)
    };
    // The 8-byte head, the address, and the dimensions.
    let mut need = 8 + address + 4 * u64::from(dimensionality);
    if class == CLASS_COMPACT {
        let Ok(at) = usize::try_from(need) else {
            return truncated();
        };
        let Ok(size) = read_uint_le(body, at, 4) else {
            return truncated();
        };
        need += 4 + size;
    }
    if (body.len() as u64) < need {
        return truncated();
    }
    FieldglassError::UnsupportedSection(format!(
        "HDF5 data layout message version {version} is not read \
         (only versions 3, 4, and 5 are)"
    ))
}

/// Decode the version-3 chunked layout: dimensionality, B-tree address, then the
/// chunk dimension array (the last entry is the element size, not a real
/// dimension).
fn decode_chunked(body: &[u8], probe: &Hdf5Probe) -> Result<DataLayout, FieldglassError> {
    // Both widths come off the probe here rather than being passed alongside
    // it: the function already reads `probe.offset_size` for the
    // undefined-address test, so a separate `osize` parameter was a second
    // spelling of the same field that a caller could get wrong.
    let osize = probe.offset_size as usize;
    // dimensionality (1) includes the trailing element-size pseudo-dimension.
    let dimensionality = *body
        .get(2)
        .ok_or_else(|| FieldglassError::Parse("truncated chunked layout message".into()))?
        as usize;
    if !(1..=MAX_CHUNK_RANK + 1).contains(&dimensionality) {
        return Err(FieldglassError::Parse(format!(
            "chunked layout dimensionality {dimensionality} out of range"
        )));
    }
    let raw_addr = read_uint_le(body, 3, osize)?;
    let btree_address = if is_undefined_address(raw_addr, probe.offset_size) {
        None
    } else {
        Some(raw_addr)
    };

    // `dimensionality` 4-byte sizes: the first rank are chunk dims, the last is
    // the element size in bytes.
    let mut dims = Vec::with_capacity(dimensionality);
    let mut pos = 3 + osize;
    for _ in 0..dimensionality {
        dims.push(read_uint_le(body, pos, 4)? as u32);
        pos += 4;
    }
    let element_size = dims
        .pop()
        .expect("dimensionality >= 1 guarantees an element-size entry");

    Ok(DataLayout::Chunked(ChunkedLayout {
        chunk_dims: dims,
        element_size,
        index: ChunkIndex::BTreeV1(btree_address),
    }))
}

// Version-4 chunk index type codes (the byte after the encoded chunk dims).
const V4_INDEX_SINGLE_CHUNK: u8 = 1;
const V4_INDEX_IMPLICIT: u8 = 2;
const V4_INDEX_FIXED_ARRAY: u8 = 3;
const V4_INDEX_EXTENSIBLE_ARRAY: u8 = 4;
const V4_INDEX_V2_BTREE: u8 = 5;

/// Flags bit 1 of the v4 chunked property description: a filtered chunk under
/// the Single Chunk index. (Bit 0 is `DONT_FILTER_PARTIAL_BOUND_CHUNKS`; the
/// spec prose mislabels this gate as bit 0, but libhdf5 uses bit 1.)
const V4_FLAG_SINGLE_INDEX_WITH_FILTER: u8 = 0b10;

/// Decode the version-4 (and structurally identical version-5) chunked layout
/// property description: flags, dimensionality, the encoded chunk dimensions,
/// then a chunk-index-type byte selecting how the chunks are located. Single
/// Chunk (type 1), Implicit (type 2), Fixed Array (type 3), Extensible Array
/// (type 4), and v2 B-tree (type 5) are all decoded.
fn decode_chunked_v4(body: &[u8], probe: &Hdf5Probe) -> Result<DataLayout, FieldglassError> {
    let osize = probe.offset_size as usize;
    let lsize = probe.length_size as usize;
    // version(1) class(1) flags(1) dimensionality(1) dim_encoded_len(1) ...
    let flags = *body
        .get(2)
        .ok_or_else(|| FieldglassError::Parse("truncated v4 chunked layout".into()))?;
    let dimensionality = *body
        .get(3)
        .ok_or_else(|| FieldglassError::Parse("truncated v4 chunked layout".into()))?
        as usize;
    if !(1..=MAX_CHUNK_RANK + 1).contains(&dimensionality) {
        return Err(FieldglassError::Parse(format!(
            "v4 chunked layout dimensionality {dimensionality} out of range"
        )));
    }
    let dim_encoded_len = *body
        .get(4)
        .ok_or_else(|| FieldglassError::Parse("truncated v4 chunked layout".into()))?
        as usize;
    if !(1..=8).contains(&dim_encoded_len) {
        return Err(FieldglassError::Parse(format!(
            "v4 chunked dimension-size encoded length {dim_encoded_len} out of range"
        )));
    }

    // `dimensionality` encoded chunk dims, the last of which is the element size.
    let mut dims = Vec::with_capacity(dimensionality);
    let mut pos = 5usize;
    for _ in 0..dimensionality {
        // The encoded width can be up to 8 bytes; a chunk edge is a u32, so
        // reject an out-of-range value rather than silently truncating it.
        let dim = u32::try_from(read_uint_le(body, pos, dim_encoded_len)?)
            .map_err(|_| FieldglassError::Parse("v4 chunk dimension exceeds u32".into()))?;
        dims.push(dim);
        pos += dim_encoded_len;
    }
    let element_size = dims
        .pop()
        .expect("dimensionality >= 1 guarantees an element-size entry");

    let index_type = *body
        .get(pos)
        .ok_or_else(|| FieldglassError::Parse("truncated v4 chunked layout".into()))?;
    pos += 1;

    let index = match index_type {
        V4_INDEX_SINGLE_CHUNK => {
            let filtered = flags & V4_FLAG_SINGLE_INDEX_WITH_FILTER != 0;
            let (filtered_size, filter_mask) = if filtered {
                // Size of filtered chunk (length_size) then filter mask (4).
                let size = read_uint_le(body, pos, lsize)?;
                pos += lsize;
                let mask = read_uint_le(body, pos, 4)? as u32;
                pos += 4;
                (Some(size), mask)
            } else {
                (None, 0)
            };
            let raw_addr = read_uint_le(body, pos, osize)?;
            if is_undefined_address(raw_addr, probe.offset_size) {
                ChunkIndex::SingleChunk(None)
            } else {
                ChunkIndex::SingleChunk(Some(SingleChunk {
                    address: raw_addr,
                    filtered_size,
                    filter_mask,
                }))
            }
        }
        V4_INDEX_FIXED_ARRAY => {
            // Page Bits (1) then the Fixed Array header address (offset_size).
            pos += 1;
            let raw_addr = read_uint_le(body, pos, osize)?;
            if is_undefined_address(raw_addr, probe.offset_size) {
                ChunkIndex::FixedArray(None)
            } else {
                ChunkIndex::FixedArray(Some(raw_addr))
            }
        }
        V4_INDEX_IMPLICIT => {
            // No index-specific parameters and no on-disk index structure: the
            // base address of the contiguous chunk array follows the index-type
            // byte directly. Every chunk is allocated (early allocation), so an
            // undefined base address means the whole dataset is unwritten.
            let raw_addr = read_uint_le(body, pos, osize)?;
            if is_undefined_address(raw_addr, probe.offset_size) {
                ChunkIndex::Implicit(None)
            } else {
                ChunkIndex::Implicit(Some(raw_addr))
            }
        }
        V4_INDEX_EXTENSIBLE_ARRAY => {
            // Index-specific info: max bits, index-block elements, min data-block
            // pointers, min data-block elements, and data-block page bits — five
            // bytes that duplicate fields the header restates, so skip them and
            // read the header address. The authoritative values come from the
            // "EAHD" header itself at decode time.
            pos += 5;
            let raw_addr = read_uint_le(body, pos, osize)?;
            if is_undefined_address(raw_addr, probe.offset_size) {
                ChunkIndex::ExtensibleArray(None)
            } else {
                ChunkIndex::ExtensibleArray(Some(raw_addr))
            }
        }
        V4_INDEX_V2_BTREE => {
            // Node size (4), split percent (1), merge percent (1) — all restated
            // by the "BTHD" header this reader reads authoritatively — then the v2
            // B-tree header address.
            pos += 6;
            let raw_addr = read_uint_le(body, pos, osize)?;
            if is_undefined_address(raw_addr, probe.offset_size) {
                ChunkIndex::V2Btree(None)
            } else {
                ChunkIndex::V2Btree(Some(raw_addr))
            }
        }
        other => {
            return Err(FieldglassError::Parse(format!(
                "HDF5 chunk index type {other} is not one the format defines (1 to 5)"
            )));
        }
    };

    Ok(DataLayout::Chunked(ChunkedLayout {
        chunk_dims: dims,
        element_size,
        index,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn probe() -> Hdf5Probe {
        Hdf5Probe::new(0, 8, 8)
    }

    #[test]
    fn decodes_contiguous() {
        // version 3, class 1, address = 0x200, size = 40.
        let mut body = vec![3u8, CLASS_CONTIGUOUS];
        body.extend_from_slice(&0x200u64.to_le_bytes());
        body.extend_from_slice(&40u64.to_le_bytes());
        let layout = decode(&body, &probe()).unwrap();
        assert_eq!(
            layout,
            DataLayout::Contiguous {
                address: Some(0x200),
                size: 40
            }
        );
    }

    #[test]
    fn contiguous_undefined_address_is_none() {
        let mut body = vec![3u8, CLASS_CONTIGUOUS];
        body.extend_from_slice(&u64::MAX.to_le_bytes());
        body.extend_from_slice(&40u64.to_le_bytes());
        match decode(&body, &probe()).unwrap() {
            DataLayout::Contiguous { address, .. } => assert_eq!(address, None),
            other => panic!("expected contiguous, got {other:?}"),
        }
    }

    #[test]
    fn decodes_compact_inline_data() {
        let mut body = vec![3u8, CLASS_COMPACT];
        body.extend_from_slice(&4u16.to_le_bytes());
        body.extend_from_slice(&[1, 2, 3, 4]);
        assert_eq!(
            decode(&body, &probe()).unwrap(),
            DataLayout::Compact {
                data: vec![1, 2, 3, 4]
            }
        );
    }

    #[test]
    fn decodes_chunked_2d() {
        // version 3, class 2, dimensionality 3 (2 dims + element size),
        // B-tree address 0x400, chunk dims [5, 5], element size 4.
        let mut body = vec![3u8, CLASS_CHUNKED, 3];
        body.extend_from_slice(&0x400u64.to_le_bytes());
        body.extend_from_slice(&5u32.to_le_bytes());
        body.extend_from_slice(&5u32.to_le_bytes());
        body.extend_from_slice(&4u32.to_le_bytes());
        match decode(&body, &probe()).unwrap() {
            DataLayout::Chunked(c) => {
                assert_eq!(c.chunk_dims, vec![5, 5]);
                assert_eq!(c.element_size, 4);
                assert_eq!(c.index, ChunkIndex::BTreeV1(Some(0x400)));
            }
            other => panic!("expected chunked, got {other:?}"),
        }
    }

    #[test]
    fn decodes_v4_single_chunk_unfiltered() {
        // version 4, class 2, flags 0, dimensionality 3 (2 dims + element size),
        // dim_encoded_len 1, dims [4,4,4], index type 1 (single chunk),
        // address 0x800. Mirrors a real libhdf5 whole-dataset-as-one-chunk file.
        let mut body = vec![4u8, CLASS_CHUNKED, 0, 3, 1, 4, 4, 4, V4_INDEX_SINGLE_CHUNK];
        body.extend_from_slice(&0x800u64.to_le_bytes());
        match decode(&body, &probe()).unwrap() {
            DataLayout::Chunked(c) => {
                assert_eq!(c.chunk_dims, vec![4, 4]);
                assert_eq!(c.element_size, 4);
                assert_eq!(
                    c.index,
                    ChunkIndex::SingleChunk(Some(SingleChunk {
                        address: 0x800,
                        filtered_size: None,
                        filter_mask: 0,
                    }))
                );
            }
            other => panic!("expected chunked, got {other:?}"),
        }
    }

    #[test]
    fn decodes_v4_single_chunk_filtered() {
        // flags bit 1 set (SINGLE_INDEX_WITH_FILTER): a size (length_size) and a
        // 4-byte filter mask precede the address.
        let mut body = vec![
            4u8,
            CLASS_CHUNKED,
            V4_FLAG_SINGLE_INDEX_WITH_FILTER,
            3,
            1,
            4,
            4,
            4,
            V4_INDEX_SINGLE_CHUNK,
        ];
        body.extend_from_slice(&37u64.to_le_bytes()); // filtered size
        body.extend_from_slice(&0u32.to_le_bytes()); // filter mask
        body.extend_from_slice(&0x800u64.to_le_bytes()); // address
        match decode(&body, &probe()).unwrap() {
            DataLayout::Chunked(c) => assert_eq!(
                c.index,
                ChunkIndex::SingleChunk(Some(SingleChunk {
                    address: 0x800,
                    filtered_size: Some(37),
                    filter_mask: 0,
                }))
            ),
            other => panic!("expected chunked, got {other:?}"),
        }
    }

    #[test]
    fn decodes_v4_fixed_array() {
        // index type 3 (fixed array): a page-bits byte then the FAHD header
        // address.
        let mut body = vec![
            4u8,
            CLASS_CHUNKED,
            0,
            3,
            1,
            4,
            4,
            4,
            V4_INDEX_FIXED_ARRAY,
            10,
        ];
        body.extend_from_slice(&0x1bfu64.to_le_bytes());
        match decode(&body, &probe()).unwrap() {
            DataLayout::Chunked(c) => assert_eq!(c.index, ChunkIndex::FixedArray(Some(0x1bf))),
            other => panic!("expected chunked, got {other:?}"),
        }
    }

    #[test]
    fn decodes_v4_extensible_array() {
        // Real libhdf5 extensible-array layout message (1-D unlimited dataset,
        // chunk edge 4, element size 4): index type 4, five bytes of index info,
        // then the "EAHD" header address (0x1bf).
        let body = vec![
            4u8,
            CLASS_CHUNKED,
            0,
            2,
            1,
            4,
            4,
            V4_INDEX_EXTENSIBLE_ARRAY,
            0x20,
            0x04,
            0x04,
            0x10,
            0x0a,
        ];
        let mut body = body;
        body.extend_from_slice(&0x1bfu64.to_le_bytes());
        match decode(&body, &probe()).unwrap() {
            DataLayout::Chunked(c) => {
                assert_eq!(c.chunk_dims, vec![4]);
                assert_eq!(c.element_size, 4);
                assert_eq!(c.index, ChunkIndex::ExtensibleArray(Some(0x1bf)));
            }
            other => panic!("expected chunked, got {other:?}"),
        }
    }

    #[test]
    fn decodes_v4_implicit() {
        // Real libhdf5 implicit-index layout message (2-D 8×8 dataset in 4×4
        // chunks, element size 4): dimensionality 3, dims [4,4,4], index type 2,
        // then the base address of the contiguous chunk array (0x800) with no
        // intervening page-bits byte.
        let mut body = vec![4u8, CLASS_CHUNKED, 0, 3, 1, 4, 4, 4, V4_INDEX_IMPLICIT];
        body.extend_from_slice(&0x800u64.to_le_bytes());
        match decode(&body, &probe()).unwrap() {
            DataLayout::Chunked(c) => {
                assert_eq!(c.chunk_dims, vec![4, 4]);
                assert_eq!(c.element_size, 4);
                assert_eq!(c.index, ChunkIndex::Implicit(Some(0x800)));
            }
            other => panic!("expected chunked, got {other:?}"),
        }
    }

    /// A chunk index type the format does not define is damage, and says so
    /// (#2340). HDF5 file format specification 4.0, IV.A.3.i: types 1 to 5.
    #[test]
    fn a_chunk_index_type_the_format_does_not_define_is_called_so() {
        for kind in [0u8, 6, 255] {
            let mut body = vec![4u8, CLASS_CHUNKED, 0, 3, 1, 4, 4, 4, kind];
            body.extend_from_slice(&[0; 16]);
            let err = decode(&body, &probe()).unwrap_err();
            assert!(
                matches!(&err, FieldglassError::Parse(m)
                    if *m == format!("HDF5 chunk index type {kind} is not one the format defines (1 to 5)")),
                "{kind}: {err:?}"
            );
        }
    }

    #[test]
    fn decodes_v4_implicit_unallocated() {
        // An undefined base address (all-0xFF) means every chunk is unwritten.
        let mut body = vec![4u8, CLASS_CHUNKED, 0, 3, 1, 4, 4, 4, V4_INDEX_IMPLICIT];
        body.extend_from_slice(&u64::MAX.to_le_bytes());
        match decode(&body, &probe()).unwrap() {
            DataLayout::Chunked(c) => assert_eq!(c.index, ChunkIndex::Implicit(None)),
            other => panic!("expected chunked, got {other:?}"),
        }
    }

    #[test]
    fn decodes_v4_v2_btree() {
        // libhdf5 v2-B-tree layout message (2-D dataset in 2×2 chunks, element
        // size 4): dimensionality 3, dims [2,2,4], index type 5, then node size
        // (4), split percent (1), merge percent (1) — all restated by the "BTHD"
        // header — then the header address (0x1000).
        let mut body = vec![4u8, CLASS_CHUNKED, 0, 3, 1, 2, 2, 4, V4_INDEX_V2_BTREE];
        body.extend_from_slice(&2048u32.to_le_bytes()); // node size
        body.push(100); // split percent
        body.push(40); // merge percent
        body.extend_from_slice(&0x1000u64.to_le_bytes());
        match decode(&body, &probe()).unwrap() {
            DataLayout::Chunked(c) => {
                assert_eq!(c.chunk_dims, vec![2, 2]);
                assert_eq!(c.element_size, 4);
                assert_eq!(c.index, ChunkIndex::V2Btree(Some(0x1000)));
            }
            other => panic!("expected chunked, got {other:?}"),
        }
    }

    #[test]
    fn decodes_v4_v2_btree_unallocated() {
        // An undefined header address (all-0xFF) means no chunk has been written.
        let mut body = vec![4u8, CLASS_CHUNKED, 0, 3, 1, 2, 2, 4, V4_INDEX_V2_BTREE];
        body.extend_from_slice(&2048u32.to_le_bytes());
        body.push(100);
        body.push(40);
        body.extend_from_slice(&u64::MAX.to_le_bytes());
        match decode(&body, &probe()).unwrap() {
            DataLayout::Chunked(c) => assert_eq!(c.index, ChunkIndex::V2Btree(None)),
            other => panic!("expected chunked, got {other:?}"),
        }
    }

    #[test]
    fn rejects_unknown_message_version() {
        // Versions 3, 4, and 5 are decoded; 6 is beyond the reader's range.
        let body = vec![6u8, CLASS_CONTIGUOUS];
        assert!(matches!(
            decode(&body, &probe()),
            Err(FieldglassError::UnsupportedSection(_))
        ));
    }

    /// A virtual dataset layout is valid and not read; a class past it is not
    /// a layout class (#1061).
    #[test]
    fn a_virtual_layout_is_unsupported_and_an_undefined_class_is_corrupt() {
        let err = decode(&virtual_body(4), &probe()).unwrap_err();
        assert!(
            matches!(err, FieldglassError::UnsupportedSection(_)),
            "{err:?}"
        );
        let err = decode(&[4u8, 4, 0, 0], &probe()).unwrap_err();
        assert!(matches!(err, FieldglassError::Parse(_)), "{err:?}");
    }

    /// A virtual layout message as libhdf5 writes one with 8-byte offsets:
    /// version, class, a global heap address and a 4-byte index.
    fn virtual_body(version: u8) -> [u8; 14] {
        let mut body = [0u8; 14];
        body[0] = version;
        body[1] = CLASS_VIRTUAL;
        body
    }

    /// `is_virtual` names the layouts `decode` refuses as a virtual
    /// dataset's, and no other (#2444).
    #[test]
    fn is_virtual_names_exactly_the_virtual_refusal() {
        for version in 4..=5 {
            assert!(is_virtual(&virtual_body(version)));
            let err = decode(&virtual_body(version), &probe()).unwrap_err();
            assert!(
                matches!(err, FieldglassError::UnsupportedSection(_)),
                "{err:?}"
            );
            assert!(err.to_string().contains("virtual dataset"), "{err}");
        }
        // A version the format gives no virtual class, or one not read,
        // another class, and too short to say.
        for body in [
            &virtual_body(2)[..],
            &virtual_body(3),
            &virtual_body(6),
            &[4, CLASS_CONTIGUOUS, 0, 0],
            &[4, 4, 0, 0],
            &[4],
            &[],
        ] {
            assert!(!is_virtual(body), "{body:?}");
            if let Err(e @ FieldglassError::UnsupportedSection(_)) = decode(body, &probe()) {
                assert!(!e.to_string().contains("virtual"), "{body:?}: {e}");
            }
        }
    }

    /// Class 3 at message version 3 is damage (#2563), and so is a virtual
    /// layout cut short of its heap address and index.
    #[test]
    fn a_virtual_layout_at_version_3_or_cut_short_is_corrupt() {
        let short = &virtual_body(4)[..13];
        for body in [&virtual_body(3)[..], short, &[4, CLASS_VIRTUAL]] {
            let err = decode(body, &probe()).unwrap_err();
            assert!(
                matches!(err, FieldglassError::Parse(_)),
                "{body:?}: {err:?}"
            );
        }
    }

    /// A version 1 or 2 message: version, dimensionality, class, five
    /// reserved bytes, then a contiguous address and one dimension.
    fn v1_v2_body(version: u8, class: u8) -> [u8; 20] {
        let mut body = [0u8; 20];
        body[0] = version;
        body[1] = 1;
        body[2] = class;
        body
    }

    /// At versions 1 and 2 the class is the third byte, and only 0 to 2 are
    /// defined: class 3 and above is damage (#2578), and so is a message
    /// too short to hold a class. The defined classes are still not read.
    #[test]
    fn a_version_1_or_2_layout_class_the_format_lacks_is_corrupt() {
        for version in 1..=2 {
            for class in [CLASS_VIRTUAL, 4, 112, 255] {
                let err = decode(&v1_v2_body(version, class), &probe()).unwrap_err();
                assert!(
                    matches!(err, FieldglassError::Parse(_)),
                    "version {version} class {class}: {err:?}"
                );
                assert!(!is_virtual(&v1_v2_body(version, class)));
            }
            for class in [CLASS_COMPACT, CLASS_CONTIGUOUS, CLASS_CHUNKED] {
                let err = decode(&v1_v2_body(version, class), &probe()).unwrap_err();
                assert!(
                    matches!(err, FieldglassError::UnsupportedSection(_)),
                    "version {version} class {class}: {err:?}"
                );
            }
            for body in [&[version][..], &[version, 1]] {
                let err = decode(body, &probe()).unwrap_err();
                assert!(
                    matches!(err, FieldglassError::Parse(_)),
                    "{body:?}: {err:?}"
                );
            }
        }
    }

    /// A version 1 or 2 message is damage when it is too short for its
    /// 8-byte head, for the address its class has, for its dimensions, or
    /// for its compact data, and when it is chunked with dimensionality 0.
    /// One of exactly the length it needs is not read. With 8-byte offsets
    /// (#2578).
    #[test]
    fn a_version_1_or_2_layout_cut_short_or_chunked_without_dimensions_is_corrupt() {
        let body = |version: u8, dimensionality: u8, class: u8, len: usize| {
            let mut body = vec![0u8; len];
            body[0] = version;
            body[1] = dimensionality;
            body[2] = class;
            body
        };
        let is_parse = |b: &[u8]| matches!(decode(b, &probe()), Err(FieldglassError::Parse(_)));
        let is_unread = |b: &[u8]| {
            matches!(
                decode(b, &probe()),
                Err(FieldglassError::UnsupportedSection(_))
            )
        };
        for version in 1..=2 {
            for class in [CLASS_COMPACT, CLASS_CONTIGUOUS, CLASS_CHUNKED] {
                for len in 3..8 {
                    assert!(is_parse(&body(version, 1, class, len)), "{class} {len}");
                }
            }
            // Head, address (none for compact), two 4-byte dimensions, and
            // for compact a 4-byte data size of 0.
            for (class, need) in [
                (CLASS_COMPACT, 8 + 8 + 4),
                (CLASS_CONTIGUOUS, 8 + 8 + 8),
                (CLASS_CHUNKED, 8 + 8 + 8),
            ] {
                assert!(is_parse(&body(version, 2, class, need - 1)), "{class}");
                assert!(is_unread(&body(version, 2, class, need)), "{class}");
            }
            // Compact data of 3 bytes after the size.
            let mut compact = body(version, 1, CLASS_COMPACT, 8 + 4 + 4 + 3);
            compact[12] = 3;
            assert!(is_unread(&compact));
            assert!(is_parse(&compact[..compact.len() - 1]));
            compact[12..16].copy_from_slice(&u32::MAX.to_le_bytes());
            assert!(is_parse(&compact));
            // Dimensionality 0: a scalar for compact and contiguous, and no
            // room for the element size for chunked.
            assert!(is_unread(&body(version, 0, CLASS_COMPACT, 8 + 4)));
            assert!(is_unread(&body(version, 0, CLASS_CONTIGUOUS, 8 + 8)));
            assert!(is_parse(&body(version, 0, CLASS_CHUNKED, 8 + 8)));
            assert!(is_unread(&body(version, 1, CLASS_CHUNKED, 8 + 8 + 4)));
        }
    }

    #[test]
    fn rejects_truncated_chunked() {
        let body = vec![3u8, CLASS_CHUNKED];
        assert!(decode(&body, &probe()).is_err());
    }

    #[test]
    fn rejects_truncated_v4_chunked() {
        // A v4 single-chunk header that stops before the 8-byte address must
        // error rather than read past the buffer.
        let body = vec![
            4u8,
            CLASS_CHUNKED,
            0,
            3,
            1,
            4,
            4,
            4,
            V4_INDEX_SINGLE_CHUNK,
            0,
            0,
        ];
        assert!(decode(&body, &probe()).is_err());
    }

    #[test]
    fn rejects_v4_chunk_dimension_over_u32() {
        // An 8-byte-encoded chunk dimension larger than u32::MAX is rejected,
        // not truncated. dim_encoded_len = 8, first dim = u64::MAX.
        let mut body = vec![4u8, CLASS_CHUNKED, 0, 3, 8];
        body.extend_from_slice(&u64::MAX.to_le_bytes()); // oversized chunk dim
        body.extend_from_slice(&4u64.to_le_bytes()); // second dim
        body.extend_from_slice(&4u64.to_le_bytes()); // element size
        body.push(V4_INDEX_SINGLE_CHUNK);
        body.extend_from_slice(&0x800u64.to_le_bytes());
        assert!(matches!(
            decode(&body, &probe()),
            Err(FieldglassError::Parse(_))
        ));
    }
}

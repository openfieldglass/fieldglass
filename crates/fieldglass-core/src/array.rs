//! The types that describe a file's groups, dimensions, attributes and arrays
//! and how an array is split into chunks, and the [`ArraySource`] trait the
//! NetCDF and Zarr readers implement to read a region of an array.
//!
//! NetCDF and Zarr both hold named arrays, organized in groups, with named
//! dimensions and attributes. This module describes that structure in one set
//! of types, so code that lists, picks or places arrays is written once and
//! works for either container.
//!
//! # Describing a file
//!
//! - [`Group`] is a tree of groups, each holding attributes, [`Dimension`]s,
//!   arrays and more groups. A classic NetCDF file is one unnamed group.
//! - [`ArrayDescription`] describes one array without reading its values: its
//!   name, [`ElementType`], dimension names, attributes, and its
//!   [`ChunkGrid`] when it is stored in chunks.
//! - [`Attribute`] pairs a name with an [`AttributeValue`]. Numbers stay
//!   numbers rather than being turned into display text.
//! - [`LeftOut`] names an array the file holds but this build won't read, and
//!   why, so a host can show it rather than leave it silently missing.
//! - [`PhonyDimensions`] names the axes of arrays that don't name their own,
//!   by netCDF-C's rule, so `ncdump`, the NetCDF-4 reader and the Zarr reader
//!   call the same axis the same thing.
//!
//! # Reading values
//!
//! [`ArraySource`] is the step above
//! [`ByteSource`](crate::bytes::ByteSource) and
//! [`ObjectSource`](crate::bytes::ObjectSource). Those hand over bytes, and
//! this hands over an array's values. Each container decides how: a Zarr store
//! works out which chunks to fetch, and a NetCDF file walks its own header or
//! chunk index. [`read_region`](ArraySource::read_region) returns the values
//! as stored. [`read_region_physical`](ArraySource::read_region_physical)
//! applies the array's `scale_factor`, `add_offset` and `_FillValue` through
//! [`CfUnpacking`], so that rule lives in one place whatever the container.
//!
//! # Chunks
//!
//! A large array is cut into a grid of chunks, each stored separately: an
//! object in a store, or a byte range in a file. Reaching a value takes two
//! answers, and neither needs the data itself: which chunk holds it, and what
//! that chunk is called. [`ChunkGrid`] answers the first and
//! [`ChunkKeyEncoding`] the second, with integer arithmetic only.
//! [`copy_block`] copies the part of one chunk that falls inside a requested
//! region into the result.
//!
//! The model is Zarr v3's. It also fits NetCDF-4's chunked layout and a
//! classic NetCDF variable, which is one chunk per record, so all three
//! readers share it. It is written from the Zarr v3 core specification and
//! the v2 storage specification.
//!
//! ```
//! use fieldglass_core::array::{ChunkGrid, ChunkKeyEncoding};
//!
//! // Six values across, three to a chunk, four down in chunks of two.
//! let grid = ChunkGrid::new(vec![4, 6], vec![2, 3])?;
//! assert_eq!(grid.grid_shape(), vec![2, 2]);
//!
//! // The value at row 3, column 4 is in chunk (1, 1) …
//! assert_eq!(grid.chunk_containing(&[3, 4])?, vec![1, 1]);
//! // … and that chunk is stored under `1.1` or `c/1/1`, depending on the
//! // convention the array declares.
//! assert_eq!(ChunkKeyEncoding::V2.key(&[1, 1], '.'), "1.1");
//! assert_eq!(ChunkKeyEncoding::Default.key(&[1, 1], '/'), "c/1/1");
//! # Ok::<(), fieldglass_core::array::ArrayError>(())
//! ```
//!
//! # Limits
//!
//! An array's shape comes from the file, so a few bytes can describe an array
//! far too large to hold. [`MAX_PLANNED_CHUNKS`], [`MAX_FIELD_POINTS`],
//! [`MAX_CHUNK_BYTES`], [`MAX_VARIABLE_BYTES`] and [`MAX_VARIABLE_ELEMENTS`]
//! cap what a reader will plan or allocate, and [`ArrayError`] says which limit a request broke, with
//! the numbers.

use crate::error::counted;
use crate::error::quoted;
use std::fmt::Write as _;
use std::ops::Range;

/// The most chunk indices [`ChunkGrid::chunks_covering`] will build a list of.
///
/// Without a bound, an array's declared shape is an allocation instruction: a
/// shape of `[1000000, 1000000]` in chunks of one is sixty bytes of metadata
/// and a list of a trillion indices, which is thirty-two terabytes before
/// anything is fetched. That metadata arrives over a network or out of a file
/// somebody else wrote, so its numbers are as untrusted as any other length in
/// a header.
///
/// A million is far past any real plan. A host issuing a million requests has
/// a different problem than this cap, and a viewer asking for a region that
/// touches a million chunks has asked for the whole archive.
///
/// The limit may rise in a later release, never fall.
pub const MAX_PLANNED_CHUNKS: u64 = 1 << 20;

/// The most points one decoded **field** holds: a GRIB message's grid, the
/// region a Zarr or NetCDF read returns, a GRIB2 flattened matrix.
///
/// Every one of those is `ni · nj` — or a product of extents — out of a header
/// somebody else wrote, so it is an allocation instruction an attacker
/// controls. The output is one `Option<f64>` per point, sixteen bytes, so this
/// bounds a single decode at a gigabyte. Real grids top out around 25 M points,
/// and no viewer asks for a slice past this.
///
/// It bounds what a read returns, not how the file stores it. A Zarr or HDF5
/// chunk is read whole whatever the region, compressed or not, and is bounded
/// by the bytes it decodes to, [`MAX_CHUNK_BYTES`], alone: only its part of
/// the region is read out as values, so a chunk of more points than this
/// reads a region of it (#2813). A GRIB message held in a Zarr chunk is the
/// exception, since it is one field and decodes whole to values.
///
/// **This is not [`MAX_VARIABLE_ELEMENTS`].** That one bounds a whole variable
/// across every record; this bounds one field of it, which is what a reader
/// materializes for a single call and what a viewer draws. Three caps in three
/// crates used to state this number, two of them disagreeing while their doc
/// comments claimed to match (#707).
pub const MAX_FIELD_POINTS: usize = 64 * 1024 * 1024;

/// The most bytes one **chunk** may decode to: 256 MiB. An HDF5 chunk, a Zarr
/// chunk or the inner chunk of a shard, compressed or not, and a GeoTIFF strip
/// or tile.
///
/// A chunk is read and decoded whole however little of it a read wants,
/// and the size it decodes to follows from chunk dimensions the file states,
/// which may legally dwarf the array. The compression ratio is unbounded, so a
/// few kilobytes on disk can ask for an allocation of any size, and on a
/// 32-bit target (the browser host's `wasm32`) that is a real allocation, not
/// a lazily mapped one. So a chunk past this is refused before it is read,
/// as [`ArrayError::ChunkTooLarge`] ([`check_chunk_bytes`]).
///
/// Most chunks are far smaller: libhdf5's chunk cache defaults to 1 MiB, and
/// GDAL writes COG tiles of 512 x 512. Cloud Zarr stores are not: their
/// producers aim at about 100 MB a chunk, so ARCO-ERA5's decode to 146.5 MiB,
/// MUR SST's to 122.9 MiB and CMIP6 CESM2 `tas`'s to 126.6 MiB, all under the
/// limit. Some are past it, such as the NOAA National Water Model
/// retrospective forcing, whose `[672, 350, 350]` `float32` chunks decode to
/// 314 MiB, and those are refused.
///
/// The number is the one the HDF5 reader has held a chunk to since #970,
/// made one for every reader, so a chunk of a chunked dataset read out of a
/// file and the same chunk read through a kerchunk reference to it are
/// refused alike, whatever codecs each states (#2804, #2829). A variable
/// stored in one piece is not: an HDF5 contiguous dataset or a NetCDF-3
/// variable past this reads a region out of its file, which reads it by
/// range, but is refused through its reference, where it is one Zarr chunk
/// with no codec and a chunk is held whole, until a later release reads a
/// region of such a chunk by range (#2837).
/// The limit may rise in a later release, never fall.
///
/// This is the only bound on a Zarr or HDF5 chunk. It is not held to
/// [`MAX_FIELD_POINTS`], which bounds the region a read returns: a `uint8`
/// chunk of 80 Mi elements is 80 MiB, and a read of one plane of it holds
/// that and the plane (#2813). A GeoTIFF block is still held to both.
pub const MAX_CHUNK_BYTES: u64 = 256 << 20;

/// [`ArrayError::ChunkTooLarge`] when one chunk decodes to more
/// than [`MAX_CHUNK_BYTES`]; `bytes` is what it decodes to. Under the limit
/// the count is a `usize` on every target.
pub fn check_chunk_bytes(bytes: u64) -> Result<usize, ArrayError> {
    if bytes > MAX_CHUNK_BYTES {
        return Err(ArrayError::ChunkTooLarge {
            bytes,
            limit: MAX_CHUNK_BYTES,
        });
    }
    // At most `MAX_CHUNK_BYTES`, a `usize`.
    Ok(bytes as usize)
}

/// The most memory one **whole-variable** read may hold at once: a NetCDF
/// classic variable or an HDF5 dataset, every record and every dimension of
/// it. 2 GiB.
///
/// The bound is on bytes, not elements, because the cost of an element
/// depends on its type. The read returns one `Option<f64>` per element,
/// sixteen bytes, and while it assembles them it also holds the stored
/// elements, one to eight bytes each for the numeric types. So the peak is
/// `elements × (16 + stored element size)`, which
/// [`whole_variable_read_bytes`] computes and refuses past this.
///
/// File size does not bound it. A chunked HDF5 dataset need not store its
/// chunks, and one it omits reads as the fill value, so a 13 KB file can
/// declare 146,800,704 four-byte elements and ask for 2.9 GB (#847). Nor does
/// a NetCDF classic file: its one-byte types widen seventeen-fold.
///
/// Why 2 GiB:
///
/// - Every allocation a whole read makes is one a host can make. On a 32-bit
///   target (the browser host's `wasm32`) no single allocation may exceed
///   `isize::MAX`, just under 2 GiB, and an output past that is a
///   capacity-overflow panic rather than an error. Under this budget the
///   output is at most sixteen seventeenths of it. That bounds one read, not
///   what a caller does with it after: a host draws a slice, which is read as
///   a region and held to [`MAX_FIELD_POINTS`] instead (#939, #942).
/// - It is twice the output of the largest single field
///   ([`MAX_FIELD_POINTS`], 1 GiB of `Option<f64>`): a whole variable is a
///   bigger question than any one slice a viewer draws.
/// - It refuses the 2.9 GB file above with room to spare.
///
/// A real variable this refuses — more than about 107 M four-byte elements —
/// is read a slice at a time, as a region, which this bound does not apply to
/// (#939).
pub const MAX_VARIABLE_BYTES: u64 = 2 << 30;

/// Bytes one element of a whole-variable read's output takes: an
/// `Option<f64>`.
const DECODED_ELEMENT_BYTES: u64 = std::mem::size_of::<Option<f64>>() as u64;

/// The most elements any whole-variable read can hold under
/// [`MAX_VARIABLE_BYTES`]: the count for the narrowest stored type, one byte,
/// which costs seventeen bytes an element. About 126 M.
///
/// A count past this is refused whatever the type, so a caller that knows only
/// a shape can tell from it alone that the read will fail. A count under it may
/// still be refused for a wider type; [`whole_variable_read_bytes`] is the
/// check that decides.
///
/// Larger than [`MAX_FIELD_POINTS`] because it is a larger question. A
/// reanalysis variable is routinely an order of magnitude bigger than any one
/// slice of it.
pub const MAX_VARIABLE_ELEMENTS: usize =
    (MAX_VARIABLE_BYTES / (DECODED_ELEMENT_BYTES + 1)) as usize;

/// The bytes a whole-variable read of `elements` elements, each stored in
/// `stored_element_bytes` bytes, holds at its peak, or
/// [`ArrayError::VariableTooLarge`] past [`MAX_VARIABLE_BYTES`].
///
/// The peak is the output, sixteen bytes an element, plus the stored elements
/// held while it is assembled. Saturating, so a shape whose product overflows
/// is refused rather than wrapped into a small number.
pub fn whole_variable_read_bytes(
    elements: u64,
    stored_element_bytes: u64,
) -> Result<u64, ArrayError> {
    let bytes = elements.saturating_mul(DECODED_ELEMENT_BYTES.saturating_add(stored_element_bytes));
    if bytes > MAX_VARIABLE_BYTES {
        return Err(ArrayError::VariableTooLarge {
            elements,
            element_bytes: stored_element_bytes,
            bytes,
            limit: MAX_VARIABLE_BYTES,
        });
    }
    Ok(bytes)
}

/// The element count of a region of these extents, or
/// [`ArrayError::FieldTooLarge`] past [`MAX_FIELD_POINTS`].
///
/// The one check every region read makes before it allocates, whatever the
/// container: a Zarr region and a NetCDF region (#942). Saturating, so
/// extents whose product overflows are refused rather than wrapped small.
/// Under the cap the count is a `usize` on every target. A chunk decoded
/// whole to values is checked by [`check_chunk_points`] instead, whose
/// refusal names the chunk's count (#2813).
pub fn field_element_count(extents: &[u64]) -> Result<usize, ArrayError> {
    let elements = extents.iter().fold(1u64, |acc, &n| acc.saturating_mul(n));
    if elements > MAX_FIELD_POINTS as u64 {
        return Err(ArrayError::FieldTooLarge {
            elements,
            limit: MAX_FIELD_POINTS as u64,
        });
    }
    // At most `MAX_FIELD_POINTS`, a `usize`.
    Ok(elements as usize)
}

/// The element count of a chunk of these extents that a reader decodes
/// whole to values, or [`ArrayError::ChunkFieldTooLarge`] past
/// [`MAX_FIELD_POINTS`]: a GRIB message held in a Zarr chunk, or a GeoTIFF
/// strip or tile (#2813). Saturating, as [`field_element_count`] is.
pub fn check_chunk_points(extents: &[u64]) -> Result<usize, ArrayError> {
    field_element_count(extents).map_err(|_| ArrayError::ChunkFieldTooLarge {
        elements: extents.iter().fold(1u64, |acc, &n| acc.saturating_mul(n)),
        limit: MAX_FIELD_POINTS as u64,
    })
}

/// The first range of `region` that starts after it ends, as
/// [`ArrayError::RangeRunsBackward`], or `None` when every range runs
/// forward. Every axis is looked at, an empty one included.
fn backward_range(region: &[Range<u64>]) -> Option<ArrayError> {
    region
        .iter()
        .enumerate()
        .find(|(_, range)| range.start > range.end)
        .map(|(axis, range)| ArrayError::RangeRunsBackward {
            axis,
            start: range.start,
            end: range.end,
        })
}

/// Refuse a region with a range that starts after it ends, on any axis, as
/// [`FieldglassError::InvalidRequest`](crate::FieldglassError::InvalidRequest)
/// naming the first such axis and both its bounds (#2748).
///
/// The one check every reader's region entry makes before it looks at the
/// region any further: the Zarr store's `read_region` and its plans, the
/// GeoTIFF's region reads, and the NetCDF reader's region reads and plans. A
/// region is a list of explicit half-open bounds, not a slice with a step,
/// so a range that runs backward is the caller's mistake, and reading it as
/// empty would hide it. A range that starts where it ends is empty, and
/// passes: an empty read stays one.
///
/// Every axis is checked, before the region's rank or its bounds are, so the
/// refusal is the same whatever the array's shape.
///
/// # Errors
///
/// [`FieldglassError::InvalidRequest`](crate::FieldglassError::InvalidRequest)
/// for the first range that runs backward.
pub fn check_region_runs_forward(region: &[Range<u64>]) -> Result<(), crate::FieldglassError> {
    match backward_range(region) {
        Some(refusal) => Err(crate::FieldglassError::invalid_request(refusal.to_string())),
        None => Ok(()),
    }
}

/// A byte count for a message: GiB or MiB with one decimal.
/// ` (it states N)`, or nothing, for [`ArrayError::ListingMayBeTooLarge`].
fn stated_count(stated: Option<u64>) -> String {
    stated.map_or_else(String::new, |n| format!(" (it states {n})"))
}

impl ArrayError {
    /// An [`ArrayError::ListingMayBeTooLarge`] past `limit` of `what`, with
    /// the count the file states when it states one whole (#2508).
    #[must_use]
    pub fn listing_may_be_too_large(what: &'static str, limit: u64, stated: Option<u64>) -> Self {
        Self::ListingMayBeTooLarge {
            what,
            limit,
            stated,
        }
    }
}

fn human_bytes(bytes: u64) -> String {
    const MIB: f64 = (1u64 << 20) as f64;
    const GIB: f64 = (1u64 << 30) as f64;
    let b = bytes as f64;
    if b >= GIB {
        format!("{:.1} GiB", b / GIB)
    } else {
        format!("{:.1} MiB", b / MIB)
    }
}

/// `count` axes for a message: "1 axis", "2 axes".
fn axes(count: usize) -> String {
    let noun = if count == 1 { "axis" } else { "axes" };
    format!("{count} {noun}")
}

/// What the arithmetic here refuses.
///
/// Its own type rather than [`FieldglassError`](crate::FieldglassError)
/// variants, and the compiler settles it rather than taste: a caller wants to
/// carry these in an error enum of its own that derives `Clone` and
/// `PartialEq`, which `FieldglassError` cannot because it holds a
/// `std::io::Error`. `FieldglassError` converts from this one, so a reader
/// returning that type still writes `?`.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum ArrayError {
    /// The array's shape and its chunk shape have different numbers of axes.
    #[error("the shape has {} and the chunk shape has {chunks}", axes(*.shape))]
    RankMismatch {
        /// How many axes the shape states.
        shape: usize,
        /// How many the chunk shape states.
        chunks: usize,
    },

    /// A chunk extent of zero, which no array has and which every division
    /// here would divide by.
    ///
    /// A zero *shape* extent is legal — that axis simply holds no chunks — so
    /// the two are not the same refusal.
    #[error("the chunk shape is zero on axis {axis}")]
    ZeroChunkExtent {
        /// Which axis, counted from zero.
        axis: usize,
    },

    /// An index, point or region with the wrong number of axes for the array.
    #[error(
        "this array has {}, but {found} {} given",
        axes(*.expected),
        if *.found == 1 { "was" } else { "were" }
    )]
    WrongRank {
        /// How many the array has.
        expected: usize,
        /// How many the caller supplied.
        found: usize,
    },

    /// A chunk index past the end of the chunk grid.
    #[error(
        "chunk index {index} is past the end of axis {axis}, which has {}",
        counted(*.extent, "chunk")
    )]
    ChunkIndexOutOfRange {
        /// Which axis, counted from zero.
        axis: usize,
        /// The index asked for.
        index: u64,
        /// How many chunks that axis has.
        extent: u64,
    },

    /// An element index past the end of the array.
    #[error(
        "index {index} is past the end of axis {axis}, which has {}",
        counted(*.extent, "element")
    )]
    PointOutOfRange {
        /// Which axis, counted from zero.
        axis: usize,
        /// The index asked for.
        index: u64,
        /// How many elements that axis has.
        extent: u64,
    },

    /// A region touching more chunks than this crate will build a list of.
    /// See [`MAX_PLANNED_CHUNKS`].
    #[error("this region touches more than {limit} chunks, which is more than a plan will hold")]
    RegionTooLarge {
        /// The most chunks a region may touch.
        limit: u64,
    },

    /// A whole-variable read that would hold more than
    /// [`MAX_VARIABLE_BYTES`] at once. See [`whole_variable_read_bytes`].
    ///
    /// A valid variable can be this large, but its size follows from
    /// dimension lengths the file states, and a damaged length reads the
    /// same as a large valid one. So, as [`Self::ListingMayBeTooLarge`], the
    /// message says the file may be fine or may be damaged (#2508). A region
    /// read is not held to this budget, so it also says a smaller region may
    /// read.
    #[error(
        "this variable is too large to read whole: its {elements} values \
         ({} each stored, 16 decoded) would take {} at once, \
         more than the {} one read may hold. A smaller region may read. The \
         file may be fine, or it may be damaged.",
        counted(*.element_bytes, "byte"),
        human_bytes(*bytes),
        human_bytes(*limit)
    )]
    VariableTooLarge {
        /// How many elements the variable declares.
        elements: u64,
        /// How many bytes each takes as stored.
        element_bytes: u64,
        /// What the read would hold at its peak, saturated at `u64::MAX`.
        bytes: u64,
        /// The most it may hold.
        limit: u64,
    },

    /// A region of more than [`MAX_FIELD_POINTS`] values. See
    /// [`field_element_count`].
    ///
    /// The read asks for more values at once than one field may hold. A
    /// chunk is not held to this (#2813): see [`Self::ChunkFieldTooLarge`]
    /// for the chunks that are decoded whole to values. As
    /// for [`Self::VariableTooLarge`], the count follows from lengths the
    /// file states, which a damaged file can state too, so the message says
    /// the file may be fine or may be damaged (#2508).
    #[error(
        "this read asks for {elements} values at once, more than the {limit} \
         one field may hold. The file may be fine, or it may be damaged."
    )]
    FieldTooLarge {
        /// How many values the read covers, saturated at `u64::MAX`.
        elements: u64,
        /// The most one field may hold.
        limit: u64,
    },

    /// A chunk of more than [`MAX_FIELD_POINTS`] values that is decoded whole
    /// to values, refused before it is read. See [`check_chunk_points`].
    ///
    /// Most chunks are held to the bytes they decode to
    /// ([`Self::ChunkTooLarge`]) and never to this, since only their part of
    /// a region is read out as values (#2813). These are the chunks a reader
    /// turns into values whole: a GRIB message held in a Zarr chunk, which
    /// is one field, and a GeoTIFF strip or tile. The message names the
    /// chunk's count, not the region's, which may be a few values. As for
    /// [`Self::FieldTooLarge`], the count follows from lengths the file
    /// states, so the message says the file may be fine or damaged.
    #[error(
        "a chunk of {elements} values is decoded whole, more than the {limit} \
         one field may hold. The file may be fine, or it may be damaged."
    )]
    ChunkFieldTooLarge {
        /// How many values one chunk holds, saturated at `u64::MAX`.
        elements: u64,
        /// The most one field may hold.
        limit: u64,
    },

    /// A compressed chunk that would decode to more bytes than a reader holds
    /// for one chunk ([`MAX_CHUNK_BYTES`]), refused before it is read.
    ///
    /// A chunk is decoded whole however little of it a read wants, so no read
    /// of a variable stored this way can be served. A chunk may legally be
    /// far larger than its variable, and one this large is valid, only more
    /// than this reader decodes at once (#970). But the size follows from
    /// chunk dimensions the file states, and a damaged one reads the same, so
    /// the message says the file may be fine or may be damaged (#2508).
    #[error(
        "this variable is stored in chunks that decode to {} each, and a chunk \
         is decoded whole: more than the {} one chunk may decode to. The file \
         may be fine, or it may be damaged.",
        human_bytes(*bytes),
        human_bytes(*limit)
    )]
    ChunkTooLarge {
        /// What one chunk decodes to, saturated at `u64::MAX`.
        bytes: u64,
        /// The most one chunk may decode to.
        limit: u64,
    },

    /// A compressed chunk stored as more bytes than its filters could make of
    /// the most one chunk may decode to, refused before it is read.
    ///
    /// A chunk is read whole at the size its index states. A filter grows a
    /// chunk only by a bounded amount, so one stored past what its filters
    /// could make of a chunk at `limit` could not have passed
    /// [`Self::ChunkTooLarge`] decoded (#997, #1016). The stored size is one
    /// the file states, in a chunk index or a byte count, and a damaged one
    /// reads the same as a large valid one, so as there the message says the
    /// file may be fine or may be damaged (#2508).
    #[error(
        "this variable is stored in chunks of {} each, and a chunk is read \
         whole: more than the {} one chunk may decode to. The file may be fine, \
         or it may be damaged.",
        human_bytes(*bytes),
        human_bytes(*limit)
    )]
    StoredChunkTooLarge {
        /// What one chunk is stored as.
        bytes: u64,
        /// The most one chunk may decode to.
        limit: u64,
    },

    /// A container too large for the reader to list at once: more objects,
    /// or more bytes of path-qualified names, than the reader keeps (#921).
    ///
    /// The file is not at fault: a valid file can be this large, and the
    /// message says so.
    #[error(
        "this file has more than {limit} {what}, which is more than this reader \
         holds at once. The file itself is fine."
    )]
    ListingTooLarge {
        /// What was counted, as the message names it (`"objects"`).
        what: &'static str,
        /// The most one listing holds.
        limit: u64,
    },

    /// A container past one of the reader's limits on a size or count that
    /// the file's own fields set, such as the length of one metadata
    /// structure (#2472) or the chunks one chunk index holds (#2508).
    ///
    /// A valid file can be this large, but a damaged size field reads the
    /// same as a large valid one, so the reader cannot tell which. Unlike
    /// [`Self::ListingTooLarge`], the message does not say the file is fine:
    /// it says the file may be fine or may be damaged.
    ///
    /// Build one with [`ArrayError::listing_may_be_too_large`].
    #[error(
        "this file has more than {limit} {what}{}, which is more than this \
         reader holds at once. The file may be fine, or it may be damaged.",
        stated_count(*.stated)
    )]
    #[non_exhaustive]
    ListingMayBeTooLarge {
        /// What was counted, as the message names it
        /// (`"bytes in one HDF5 object header"`).
        what: &'static str,
        /// The most the reader holds.
        limit: u64,
        /// The count the file states, when one field states it whole, as a
        /// chunk grid's does; `None` when the reader stopped counting at the
        /// limit (#2508).
        stated: Option<u64>,
    },

    /// A container in which two objects share one block that a valid file may
    /// share but a reader would have to read once per object: a dense
    /// attribute or link store, a local heap (#987).
    ///
    /// The file is not at fault. The specification does not forbid the
    /// sharing and libhdf5 reads it; this reader refuses it by policy, because
    /// reading the block once per object makes a small file expensive. The
    /// message says so.
    #[error(
        "two objects in this file share one {what}, which this reader refuses \
         rather than read once per object. The file itself is fine."
    )]
    SharedStorage {
        /// What is shared, as the message names it (`"local heap"`).
        what: &'static str,
    },

    /// A compressed chunk whose frame asks its decoder to keep more history
    /// than this reader allows for a chunk of its size, refused before the
    /// decoder holds any of it (#989).
    ///
    /// A zstd decoder must keep the frame's whole window (RFC 8878 section
    /// 3.1.1.1.2) before it can hand back a byte, so the window, not the
    /// chunk, sets what it holds. The RFC lets a decoder refuse a window past
    /// its own limit. A frame may legally state a window far larger than its
    /// content, but the window is a field of the frame header, and a damaged
    /// one reads the same, so the message says the file may be fine or may
    /// be damaged (#2508).
    #[error(
        "this variable's {codec} chunks ask to keep {} of history while they \
         decode, more than the {} this reader keeps for a chunk this size. The \
         file may be fine, or it may be damaged.",
        human_bytes(*window),
        human_bytes(*limit)
    )]
    WindowTooLarge {
        /// The codec, as the message names it (`"zstd"`).
        codec: &'static str,
        /// The window the frame states, in bytes.
        window: u64,
        /// The most this chunk's decoder may keep.
        limit: u64,
    },

    /// A chunk key separator that is not one of the two the conventions use.
    #[error("{} is not a chunk key separator; expected \".\" or \"/\"", quoted(.found))]
    BadSeparator {
        /// What the metadata said.
        found: String,
    },

    /// A region with a range that starts after it ends (#2748), refused by
    /// [`ChunkGrid::chunks_covering`]. A reader refuses the same region as
    /// [`FieldglassError::InvalidRequest`](crate::FieldglassError::InvalidRequest),
    /// through [`check_region_runs_forward`], before it plans anything.
    ///
    /// A range that starts where it ends is empty, not backward, and is no
    /// error.
    #[error("the range {start}..{end} on axis {axis} runs backward: it starts after it ends")]
    #[non_exhaustive]
    RangeRunsBackward {
        /// Which axis, counted from zero: the first that runs backward.
        axis: usize,
        /// Where the range starts.
        start: u64,
        /// Where it ends, before its start.
        end: u64,
    },
}

/// How a chunk grid index is spelled as a key in the store.
///
/// # The separator default is per encoding, not per document
///
/// This is the thing a reader gets wrong. Each encoding has its **own**
/// default separator, so an array that names an encoding and no separator does
/// not inherit the other one's: `Default` means `/` and `V2` means `.`, even
/// where they appear in the same kind of document. A v3 array declaring the
/// `v2` encoding with no configuration spells `1.0`, not `1/0`.
///
/// # Zero dimensions
///
/// The other trap, and it is not what the pattern suggests. A zero-dimensional
/// array holds exactly one chunk and has no index to write, and the two
/// encodings disagree about what to call it: `Default` spells it `c`, and `V2`
/// spells it `0` — not the empty string.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ChunkKeyEncoding {
    /// A `c` prefix, then the index, all joined by the separator — `c/1/0`.
    /// Defaults to `/`. A zero-dimensional array's chunk is `c`.
    Default,
    /// The index joined by the separator, with no prefix — `1.0`. Defaults to
    /// `.`. A zero-dimensional array's chunk is `0`.
    ///
    /// The only convention Zarr v2 has, and offered by v3 as well so a store
    /// can be migrated without renaming every object.
    V2,
}

impl ChunkKeyEncoding {
    /// The separator this encoding uses when the metadata names none.
    ///
    /// See the type's own documentation: this is per encoding, and reading it
    /// off the wrong one is how a key is built that finds no object.
    pub const fn default_separator(self) -> char {
        match self {
            Self::Default => '/',
            Self::V2 => '.',
        }
    }

    /// The key one chunk of the grid is stored under, relative to the array.
    ///
    /// Relative is where a store puts it: an array named `temp` in a group
    /// holds this chunk at `temp/` plus this key. The prefix is the caller's,
    /// because nothing here invents a name.
    pub fn key(self, index: &[u64], separator: char) -> String {
        let mut key = String::new();
        if self == Self::Default {
            key.push('c');
        }
        if index.is_empty() {
            if self == Self::V2 {
                key.push('0');
            }
            return key;
        }
        for (axis, position) in index.iter().enumerate() {
            if axis > 0 || self == Self::Default {
                key.push(separator);
            }
            write!(key, "{position}").expect("writing to a String cannot fail");
        }
        key
    }

    /// The index a key names: the inverse of [`Self::key`] for an array of
    /// `rank` dimensions, or `None` when `key` is not one this encoding spells.
    ///
    /// The rank is needed, not merely checked: `V2` spells a zero-dimensional
    /// array's one chunk `0`, which is also the first chunk of a
    /// one-dimensional array. Strict the way the spelling is — decimal digits,
    /// no sign, no leading zero on a non-zero position — so every key it
    /// accepts is one [`Self::key`] would write, and an object stored beside
    /// the chunks is not read as one of them.
    pub fn index_of(self, key: &str, separator: char, rank: usize) -> Option<Vec<u64>> {
        let body = match self {
            Self::Default => {
                let rest = key.strip_prefix('c')?;
                if rank == 0 {
                    return rest.is_empty().then(Vec::new);
                }
                rest.strip_prefix(separator)?
            }
            Self::V2 => {
                if rank == 0 {
                    return (key == "0").then(Vec::new);
                }
                key
            }
        };
        let index: Vec<u64> = body
            .split(separator)
            .map(Self::position)
            .collect::<Option<_>>()?;
        (index.len() == rank).then_some(index)
    }

    /// One position, as [`Self::key`] writes it.
    fn position(text: &str) -> Option<u64> {
        let canonical = !text.is_empty()
            && text.bytes().all(|b| b.is_ascii_digit())
            && (text == "0" || !text.starts_with('0'));
        if canonical { text.parse().ok() } else { None }
    }

    /// Read a separator a document states, refusing anything the conventions
    /// do not use.
    ///
    /// Refused rather than passed through: a key built with an arbitrary
    /// separator fetches nothing, and the key is the whole output. Shared so
    /// that every reader of an array's metadata refuses the same set.
    pub fn separator_from_str(text: &str) -> Result<char, ArrayError> {
        match text {
            "." => Ok('.'),
            "/" => Ok('/'),
            other => Err(ArrayError::BadSeparator {
                found: other.to_string(),
            }),
        }
    }
}

/// An array cut into equal chunks: the shape, the chunk shape, and the
/// arithmetic between an index and a chunk.
///
/// "Regular" is the whole of the assumption — every chunk has the same shape,
/// including the ones at a ragged edge, which are *stored* full-size and
/// trimmed on read. [`chunk_extent`](Self::chunk_extent) is that trim.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChunkGrid {
    shape: Vec<u64>,
    chunk_shape: Vec<u64>,
}

impl ChunkGrid {
    /// A grid of `chunk_shape`-sized chunks over an array of `shape`.
    ///
    /// Takes the two extents directly and parses nothing: every container
    /// spells its metadata differently, and reading it is the container
    /// reader's job.
    pub fn new(shape: Vec<u64>, chunk_shape: Vec<u64>) -> Result<Self, ArrayError> {
        if shape.len() != chunk_shape.len() {
            return Err(ArrayError::RankMismatch {
                shape: shape.len(),
                chunks: chunk_shape.len(),
            });
        }
        if let Some(axis) = chunk_shape.iter().position(|extent| *extent == 0) {
            return Err(ArrayError::ZeroChunkExtent { axis });
        }
        Ok(Self { shape, chunk_shape })
    }

    /// The array's shape, in elements.
    pub fn shape(&self) -> &[u64] {
        &self.shape
    }

    /// One stored chunk's shape, in elements.
    pub fn chunk_shape(&self) -> &[u64] {
        &self.chunk_shape
    }

    /// How many dimensions the array has.
    pub fn rank(&self) -> usize {
        self.shape.len()
    }

    /// How many chunks there are along each axis.
    ///
    /// The ceiling of the shape over the chunk shape: an axis of 7 in chunks
    /// of 3 has three chunks, the last holding one value and two of padding.
    pub fn grid_shape(&self) -> Vec<u64> {
        self.shape
            .iter()
            .zip(&self.chunk_shape)
            .map(|(extent, chunk)| extent.div_ceil(*chunk))
            .collect()
    }

    /// Which chunk holds one element of the array.
    pub fn chunk_containing(&self, point: &[u64]) -> Result<Vec<u64>, ArrayError> {
        self.check_rank(point.len())?;
        point
            .iter()
            .zip(&self.shape)
            .zip(&self.chunk_shape)
            .enumerate()
            .map(|(axis, ((position, extent), chunk))| {
                if position >= extent {
                    return Err(ArrayError::PointOutOfRange {
                        axis,
                        index: *position,
                        extent: *extent,
                    });
                }
                Ok(position / chunk)
            })
            .collect()
    }

    /// The key one chunk of *this* grid is stored under, checked against the
    /// grid first.
    ///
    /// [`ChunkKeyEncoding::key`] spells any index, because a writer naming a
    /// chunk it is about to create has no grid to check against. A reader
    /// does, and an index off the end is a caller error worth catching before
    /// it becomes a fetch for an object that cannot exist.
    pub fn chunk_key(
        &self,
        index: &[u64],
        encoding: ChunkKeyEncoding,
        separator: char,
    ) -> Result<String, ArrayError> {
        self.check_index(index)?;
        Ok(encoding.key(index, separator))
    }

    /// How much of a chunk is real data, axis by axis.
    ///
    /// Equal to the chunk shape everywhere except at a ragged edge, where the
    /// array's shape is not a multiple of the chunk shape: the last chunk on
    /// that axis is *stored* full-size and padded, and this is where the
    /// padding starts. Getting it wrong reads the padding as data, or reads
    /// the next row's values as this row's.
    pub fn chunk_extent(&self, index: &[u64]) -> Result<Vec<u64>, ArrayError> {
        self.check_index(index)?;
        Ok(index
            .iter()
            .zip(&self.shape)
            .zip(&self.chunk_shape)
            .map(|((position, extent), chunk)| {
                // `position` is a valid chunk index, so `position * chunk` is
                // below `extent` and the subtraction cannot wrap.
                let start = position * chunk;
                (*extent - start).min(*chunk)
            })
            .collect())
    }

    /// Every chunk a region of the array touches, in row-major order.
    ///
    /// What a reader asks before fetching a slice: a request for
    /// `[0..1, 2..5]` of a `[2, 3]`-chunked array needs two chunks, not one
    /// and not six. The half-open ranges are element indices; an empty range
    /// (one that starts where it ends) on any axis selects nothing and yields
    /// no chunks, which is the honest answer rather than an error.
    ///
    /// A range that starts after it ends, on any axis, is refused as
    /// [`ArrayError::RangeRunsBackward`] (#2748), and a region touching more
    /// than [`MAX_PLANNED_CHUNKS`] chunks is refused rather than built.
    pub fn chunks_covering(&self, region: &[Range<u64>]) -> Result<Vec<Vec<u64>>, ArrayError> {
        // Before the rank, as a reader's `check_region_runs_forward` is.
        if let Some(refusal) = backward_range(region) {
            return Err(refusal);
        }
        self.check_rank(region.len())?;

        let mut spans = Vec::with_capacity(self.rank());
        for (axis, (range, (extent, chunk))) in region
            .iter()
            .zip(self.shape.iter().zip(&self.chunk_shape))
            .enumerate()
        {
            if range.end > *extent {
                return Err(ArrayError::PointOutOfRange {
                    axis,
                    index: range.end,
                    extent: *extent,
                });
            }
            if range.start >= range.end {
                return Ok(Vec::new());
            }
            // Inclusive of the chunk holding the last element, exclusive of
            // the one after it: `end` is one past the region, so the last
            // element is `end - 1` and a region ending exactly on a chunk
            // boundary must not pull in the chunk beyond it.
            spans.push(range.start / chunk..(range.end - 1) / chunk + 1);
        }

        // Counted before anything is allocated, and with `checked_mul`: the
        // product of the spans is exactly what the walk below would hold, and
        // a high-rank array overflows a `u64` long before it runs out of
        // memory.
        let mut planned: u64 = 1;
        for span in &spans {
            planned = planned
                .checked_mul(span.end - span.start)
                .filter(|count| *count <= MAX_PLANNED_CHUNKS)
                .ok_or(ArrayError::RegionTooLarge {
                    limit: MAX_PLANNED_CHUNKS,
                })?;
        }

        let mut out = vec![Vec::with_capacity(self.rank())];
        for span in spans {
            let width = usize::try_from(span.end - span.start).unwrap_or(usize::MAX);
            let mut next = Vec::with_capacity(out.len().saturating_mul(width));
            for prefix in &out {
                for position in span.clone() {
                    let mut index = prefix.clone();
                    index.push(position);
                    next.push(index);
                }
            }
            out = next;
        }
        Ok(out)
    }

    fn check_rank(&self, found: usize) -> Result<(), ArrayError> {
        if found != self.rank() {
            return Err(ArrayError::WrongRank {
                expected: self.rank(),
                found,
            });
        }
        Ok(())
    }

    fn check_index(&self, index: &[u64]) -> Result<(), ArrayError> {
        self.check_rank(index.len())?;
        for (axis, (position, extent)) in index.iter().zip(self.grid_shape()).enumerate() {
            if *position >= extent {
                return Err(ArrayError::ChunkIndexOutOfRange {
                    axis,
                    index: *position,
                    extent,
                });
            }
        }
        Ok(())
    }
}

// ── The dataset structure a container of named arrays has ───────────────────
//
// The one set (#678, ADR-0010 decision 1): plain structs, no dependency, on the
// parsing surface where `GridGeometry` already is. `fieldglass-netcdf` builds
// its `DatasetView` out of them (#684) and a Zarr store walker reads into the
// same ones; the umbrella's `DimensionInfo` and `VariableInfo` are the wire
// form a host receives, not a second description.

/// One named axis, and how long it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dimension {
    /// The axis's name, path-qualified for a nested group.
    pub name: String,
    /// How many points it has. A container with a growable axis reports the
    /// count it actually holds, not the zero it stores to mean "unlimited".
    pub length: u64,
}

/// What an attribute holds.
///
/// **Numbers stay numbers.** The view this replaces kept every attribute as its
/// display string and read the numeric ones back out with `parse`, which meant
/// a `scale_factor` had to survive a round trip through `format!` to stay
/// faithful — a real hazard, since a GOES scale factor near 6.7e-7 prints as
/// `0.000001` under any rounding format. Holding an `f64` removes the round
/// trip rather than documenting it.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum AttributeValue {
    /// Text, as the container stores it.
    Text(String),
    /// One or more numbers. A scalar is a single element, so a reader of
    /// `valid_range` and a reader of `scale_factor` take the same path.
    Numbers(Vec<f64>),
    /// Something neither this model nor its readers interpret, kept as the
    /// container's own rendering so a host can still show it.
    ///
    /// A fallback rather than a failure: an attribute Fieldglass does not
    /// understand is not a reason to refuse a file, and a user reading a
    /// variable's metadata is often looking for exactly the odd one.
    Opaque(String),
}

impl AttributeValue {
    /// The first number, when this holds any. What a scalar-valued CF
    /// attribute is read with.
    pub fn number(&self) -> Option<f64> {
        match self {
            Self::Numbers(values) => values.first().copied(),
            _ => None,
        }
    }

    /// Every number, or an empty slice.
    pub fn numbers(&self) -> &[f64] {
        match self {
            Self::Numbers(values) => values,
            _ => &[],
        }
    }

    /// The text, when this holds text.
    pub fn text(&self) -> Option<&str> {
        match self {
            Self::Text(text) | Self::Opaque(text) => Some(text),
            Self::Numbers(_) => None,
        }
    }
}

/// One attribute: a name and what it holds.
#[derive(Debug, Clone, PartialEq)]
pub struct Attribute {
    /// The attribute's name, as the container spells it.
    pub name: String,
    /// Its value.
    pub value: AttributeValue,
}

impl Attribute {
    /// An attribute holding text.
    pub fn text(name: impl Into<String>, value: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            value: AttributeValue::Text(value.into()),
        }
    }

    /// An attribute holding one number.
    pub fn number(name: impl Into<String>, value: f64) -> Self {
        Self {
            name: name.into(),
            value: AttributeValue::Numbers(vec![value]),
        }
    }

    /// An attribute holding several numbers.
    pub fn numbers(name: impl Into<String>, values: Vec<f64>) -> Self {
        Self {
            name: name.into(),
            value: AttributeValue::Numbers(values),
        }
    }
}

/// Find one attribute by name in a list.
///
/// A free function over a slice rather than a method on a collection type,
/// because every reader here already holds a `Vec<Attribute>` and wrapping it
/// would buy nothing.
pub fn attribute<'a>(attributes: &'a [Attribute], name: &str) -> Option<&'a AttributeValue> {
    attributes.iter().find(|a| a.name == name).map(|a| &a.value)
}

/// An array's element type, in terms every container this project reads can be
/// mapped onto.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ElementType {
    /// Signed integers, by width in bits.
    Int(u8),
    /// Unsigned integers, by width in bits.
    Uint(u8),
    /// IEEE floating point, by width in bits.
    Float(u8),
    /// Text or bytes, which no grid is made of but every container stores.
    Text,
    /// A type this model does not name, kept as the container's own spelling.
    /// TIFF names no types, so a GeoTIFF's is its samples' size and format
    /// in words (`12-bit unsigned integer`), worded for showing; it may be
    /// reworded.
    ///
    /// The same reason [`AttributeValue::Opaque`] exists: an array of a type
    /// Fieldglass cannot decode should still appear in a listing, saying what
    /// it is, rather than making the whole container unreadable.
    Other(String),
}

/// One array in a container, described rather than decoded.
///
/// What a listing shows and a slice picker offers: enough to say what the array
/// is and which axes it has, and none of its values.
#[derive(Debug, Clone, PartialEq)]
pub struct ArrayDescription {
    /// The array's name, path-qualified for a nested group.
    pub name: String,
    /// Its element type.
    pub element_type: ElementType,
    /// Its axes, by dimension name, in the container's declared order.
    ///
    /// A name is a dimension of the array's own group, or, when that group
    /// declares none of the name, of the nearest group enclosing it that
    /// does, as netCDF-4 scopes a dimension (#2751).
    pub dimensions: Vec<String>,
    /// Its own attributes.
    pub attributes: Vec<Attribute>,
    /// How it is chunked, when the container chunks it. `None` for a container
    /// that stores an array contiguously, and for a reader that describes an
    /// array without reading its storage layout — the NetCDF view, which
    /// learns the layout only when it decodes.
    pub chunk_grid: Option<ChunkGrid>,
}

/// A tree of groups, each holding arrays and more groups.
///
/// NetCDF-4 has groups, Zarr has groups, and a classic NetCDF file is one
/// unnamed group — so a reader of any of them produces this and a host walks
/// one shape.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Group {
    /// This group's own name, empty for the root.
    pub name: String,
    /// Its attributes. The root group's are what a container calls global.
    pub attributes: Vec<Attribute>,
    /// Its dimensions. An axis is shared by every array in the group that names
    /// it, which is what lets a host offer one time slider for a file rather
    /// than one per array. An array of a group inside this one shares it too
    /// when it names it and no group between declares that name
    /// ([`ArrayDescription::dimensions`]).
    pub dimensions: Vec<Dimension>,
    /// The arrays directly in it.
    pub arrays: Vec<ArrayDescription>,
    /// The groups directly in it.
    pub groups: Vec<Group>,
}

impl Group {
    /// Every array in the tree, with its path-qualified name, depth first.
    ///
    /// The qualification is `outer/inner/array`, with the root contributing no
    /// segment. A reader that flattens its container into the root group keeps
    /// whatever spelling it put in [`ArrayDescription::name`]: the NetCDF view
    /// does that, and a nested NetCDF-4 name comes back with the leading `/`
    /// its HDF5 path has (`/PRODUCT/latitude`).
    pub fn arrays_qualified(&self) -> Vec<(String, &ArrayDescription)> {
        let mut out = Vec::new();
        self.walk(&mut String::new(), &mut out);
        out
    }

    /// One array by the path-qualified name [`arrays_qualified`] spells, found
    /// by descending rather than by listing.
    ///
    /// The same answer as searching [`arrays_qualified`], without building it:
    /// that allocates a `Vec` and a `String` per array in the whole tree, and
    /// [`ArraySource::read_region_physical`] used to do it on every read to
    /// fetch one array's CF attributes (#709). This allocates nothing and stops
    /// at the first match.
    ///
    /// It mirrors the private `walk` segment for segment, including that an
    /// unnamed group contributes no segment — so a name either function produces
    /// is a name the other resolves, which
    /// `array_lookup_agrees_with_listing_on_every_fixture` checks over every
    /// committed store and file.
    ///
    /// [`arrays_qualified`]: Self::arrays_qualified
    pub fn array_qualified(&self, name: &str) -> Option<&ArrayDescription> {
        if let Some(array) = self.arrays.iter().find(|array| array.name == name) {
            return Some(array);
        }
        self.groups.iter().find_map(|group| {
            if group.name.is_empty() {
                // `walk` pushes no prefix segment for an unnamed group, so the
                // name to look for below it is the whole of what is left.
                group.array_qualified(name)
            } else {
                name.strip_prefix(group.name.as_str())
                    .and_then(|rest| rest.strip_prefix('/'))
                    .and_then(|rest| group.array_qualified(rest))
            }
        })
    }

    fn walk<'a>(&'a self, prefix: &mut String, out: &mut Vec<(String, &'a ArrayDescription)>) {
        for array in &self.arrays {
            out.push((qualify(prefix, &array.name), array));
        }
        for group in &self.groups {
            let mark = prefix.len();
            if !group.name.is_empty() {
                if !prefix.is_empty() {
                    prefix.push('/');
                }
                prefix.push_str(&group.name);
            }
            group.walk(prefix, out);
            prefix.truncate(mark);
        }
    }

    /// Every dimension in the tree, path-qualified the same way.
    pub fn dimensions_qualified(&self) -> Vec<(String, &Dimension)> {
        let mut out = Vec::new();
        self.walk_dimensions(&mut String::new(), &mut out);
        out
    }

    fn walk_dimensions<'a>(&'a self, prefix: &mut String, out: &mut Vec<(String, &'a Dimension)>) {
        for dimension in &self.dimensions {
            out.push((qualify(prefix, &dimension.name), dimension));
        }
        for group in &self.groups {
            let mark = prefix.len();
            if !group.name.is_empty() {
                if !prefix.is_empty() {
                    prefix.push('/');
                }
                prefix.push_str(&group.name);
            }
            group.walk_dimensions(prefix, out);
            prefix.truncate(mark);
        }
    }
}

fn qualify(prefix: &str, name: &str) -> String {
    if prefix.is_empty() {
        name.to_string()
    } else {
        format!("{prefix}/{name}")
    }
}

/// [`Group::array_qualified`] for a tree of many arrays, in logarithmic time
/// rather than linear (#2495).
///
/// A listing looks up every array it lists a dozen times or more, and a
/// descent that searches each group's arrays in turn made a classic file of
/// 200,000 variables take minutes to list. A container keeps one of these
/// beside its tree and answers [`ArraySource::array`] through it.
///
/// It is built from the tree once a few lookups have descended it, and
/// kept, so a container asked for a few arrays, to open or decode one,
/// builds nothing. Nor does a small tree, where the descent is as quick.
/// How many lookups and how many arrays that takes are tuning values, not
/// part of the API. The answer
/// is always `root.array_qualified(name)`'s, the first array the walk
/// [`Group::arrays_qualified`] spells as `name`, provided every call is
/// given the tree the first one was. A holder passes the tree it owns and
/// never changes; given another, a lookup can miss an array the tree holds,
/// though any array it returns is one spelled `name`.
#[derive(Default)]
#[non_exhaustive]
pub struct ArrayIndex {
    /// `None` once a tree too small to index has been seen. A box, so a
    /// holder pays the same whether or not it is built.
    built: std::sync::OnceLock<Option<Box<SortedArrays>>>,
    /// How many lookups have descended the tree before it was built.
    searches: std::sync::atomic::AtomicU32,
}

/// Whether it is built and over how many arrays, rather than every entry: a
/// container's `Debug` prints its index beside its tree.
impl std::fmt::Debug for ArrayIndex {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let indexed = self
            .built
            .get()
            .map(|b| b.as_ref().map_or(0, |s| s.order.len()));
        f.debug_struct("ArrayIndex")
            .field("indexed", &indexed)
            .finish()
    }
}

impl ArrayIndex {
    /// The fewest arrays a tree must hold for an index to be built.
    ///
    /// A tuning value that may change in any release, not part of the API.
    /// Public only so the format crates' tests can size a tree to reach it.
    #[doc(hidden)]
    pub const BUILT_FROM: usize = 64;

    /// How many lookups descend the tree before the index is built.
    ///
    /// A tuning value that may change in any release, not part of the API.
    /// Public only so the format crates' tests can ask enough lookups.
    #[doc(hidden)]
    pub const SEARCHES_BEFORE_BUILDING: u32 = 16;

    /// An index not yet built.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The array `root` spells `name`, as [`Group::array_qualified`] finds
    /// it. `root` is the tree this index is kept beside.
    pub fn array<'g>(&self, root: &'g Group, name: &str) -> Option<&'g ArrayDescription> {
        use std::sync::atomic::Ordering::Relaxed;
        let built = self.built.get().or_else(|| {
            if self.searches.load(Relaxed) < Self::SEARCHES_BEFORE_BUILDING {
                self.searches.fetch_add(1, Relaxed);
                return None;
            }
            Some(self.built.get_or_init(|| {
                (count_arrays(root) >= Self::BUILT_FROM).then(|| Box::new(SortedArrays::new(root)))
            }))
        });
        match built {
            Some(Some(sorted)) => sorted.find(root, name),
            _ => root.array_qualified(name),
        }
    }
}

/// How many arrays `group` and every group under it hold.
fn count_arrays(group: &Group) -> usize {
    group
        .groups
        .iter()
        .fold(group.arrays.len(), |n, g| n.saturating_add(count_arrays(g)))
}

/// What [`ArrayIndex`] builds: every array of a tree, in the order of its
/// qualified name, and the groups it sits in.
#[derive(Debug)]
struct SortedArrays {
    /// Each group of the tree, depth first as [`Group::arrays_qualified`]
    /// walks it: the path of child positions from the root, and the prefix
    /// the walk qualifies its arrays with.
    groups: Vec<(Box<[u32]>, Box<str>)>,
    /// Every array as (position in `groups`, position in that group's
    /// arrays), sorted by qualified name. Arrays spelled alike keep the
    /// walk's order, so the first of them is the one the walk lists first.
    order: Vec<(u32, u32)>,
}

impl SortedArrays {
    fn new(root: &Group) -> Self {
        fn walk(
            group: &Group,
            path: &mut Vec<u32>,
            prefix: &mut String,
            groups: &mut Vec<(Box<[u32]>, Box<str>)>,
        ) {
            groups.push((path.as_slice().into(), prefix.as_str().into()));
            for (i, child) in group.groups.iter().enumerate() {
                // As `Group::walk`: an unnamed group adds no segment.
                let mark = prefix.len();
                if !child.name.is_empty() {
                    if !prefix.is_empty() {
                        prefix.push('/');
                    }
                    prefix.push_str(&child.name);
                }
                path.push(u32::try_from(i).unwrap_or(u32::MAX));
                walk(child, path, prefix, groups);
                path.pop();
                prefix.truncate(mark);
            }
        }
        let mut groups = Vec::new();
        walk(root, &mut Vec::new(), &mut String::new(), &mut groups);
        let mut order = Vec::with_capacity(count_arrays(root));
        for (g, (path, _)) in groups.iter().enumerate() {
            let arrays = resolve(root, path).map_or(0, |group| group.arrays.len());
            let g = u32::try_from(g).unwrap_or(u32::MAX);
            order.extend((0..arrays).map(|a| (g, u32::try_from(a).unwrap_or(u32::MAX))));
        }
        let mut sorted = Self { groups, order };
        let mut order = std::mem::take(&mut sorted.order);
        // Stable, and `order` starts in walk order, so ties keep it.
        order.sort_by(|&a, &b| {
            let (left, right) = (sorted.spelling(root, a), sorted.spelling(root, b));
            match (left, right) {
                (Some((p, n)), Some((q, m))) => qualified_bytes(p, n).cmp(qualified_bytes(q, m)),
                _ => std::cmp::Ordering::Equal,
            }
        });
        sorted.order = order;
        sorted
    }

    /// The prefix and the array an entry names, in `root`.
    fn spelling<'s, 'g>(
        &'s self,
        root: &'g Group,
        (g, a): (u32, u32),
    ) -> Option<(&'s str, &'g ArrayDescription)> {
        let (path, prefix) = self.groups.get(usize::try_from(g).ok()?)?;
        let array = resolve(root, path)?.arrays.get(usize::try_from(a).ok()?)?;
        Some((prefix, array))
    }

    fn find<'g>(&self, root: &'g Group, name: &str) -> Option<&'g ArrayDescription> {
        // An entry `root` has no array for means `root` is not the tree this
        // was built from: the descent answers instead, rather than a guess.
        let mut stale = false;
        let first = self
            .order
            .partition_point(|&entry| match self.spelling(root, entry) {
                Some((prefix, array)) => qualified_bytes(prefix, array).lt(name.bytes()),
                None => {
                    stale = true;
                    false
                }
            });
        if stale {
            return root.array_qualified(name);
        }
        let (prefix, array) = self.spelling(root, *self.order.get(first)?)?;
        qualified_bytes(prefix, array)
            .eq(name.bytes())
            .then_some(array)
    }
}

/// The group `path` leads to from `root`, by child position.
fn resolve<'g>(root: &'g Group, path: &[u32]) -> Option<&'g Group> {
    path.iter()
        .try_fold(root, |group, &i| group.groups.get(usize::try_from(i).ok()?))
}

/// The bytes of the name the walk qualifies `array` with under `prefix`,
/// without building it: what [`qualify`] spells.
fn qualified_bytes<'a>(
    prefix: &'a str,
    array: &'a ArrayDescription,
) -> impl Iterator<Item = u8> + 'a {
    let separator: &[u8] = if prefix.is_empty() { b"" } else { b"/" };
    prefix
        .bytes()
        .chain(separator.iter().copied())
        .chain(array.name.bytes())
}

/// An array a container holds but this build will not read, and why.
///
/// Two containers had two spellings of this: `ZarrStore::problems()` returned
/// `&[(String, String)]` and NetCDF's view an `unsupported: Vec<UnsupportedVariable>`.
/// Once both sit behind [`ArraySource`] a host wants one answer to show, and a
/// tuple of two strings does not say which is which (#709).
///
/// **Not an error.** A container whose every array is readable reports none, and
/// one array being unreadable never fails the container — that is the rule
/// [`ArraySource::read_region`] states and this is how a caller sees the
/// consequence. A damaged array is reported here too when the container can
/// be read without it, with [`LeftOutCause::UnreadableMetadata`], so "not
/// implemented" and "corrupt" stay distinguishable.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct LeftOut {
    /// The array's path-qualified name, spelled as
    /// [`Group::arrays_qualified`] would have spelled it had it been readable —
    /// so a host can match it against the list it *did* get. Where the
    /// container can't tell what the item would have been called, the name
    /// is one no listed array or dimension has, saying where the item is in
    /// the file: a GeoTIFF IFD the reader could not read is `IFD 1`.
    pub name: String,
    /// Why, as the reader phrased it: a document that does not parse, a type
    /// this build does not read.
    pub reason: String,
    /// Why, as a code a host can put in its own words (#1129). `reason` is
    /// the reader's prose, with the dtype spellings a bug report needs; this
    /// is what a host branches on.
    pub cause: LeftOutCause,
}

impl LeftOut {
    /// What a read of this item by name refuses with (#2697), for an entry
    /// of [`ArraySource::left_out`]: the container holds it and could not
    /// read it, so this is no request of the caller's but the file's. It is
    /// not for the readable entries other listings build, such as the CF
    /// renderable listing's (a coordinate, or too few dimensions), which
    /// name arrays a read takes. A damaged document or metadata
    /// ([`LeftOutCause::UnreadableMetadata`],
    /// [`LeftOutCause::UnreadableDocument`]) is
    /// [`FieldglassError::Parse`](crate::FieldglassError::Parse), and any other
    /// cause, something this build does not read,
    /// [`FieldglassError::UnsupportedSection`](crate::FieldglassError::UnsupportedSection).
    /// The text names the item and gives [`reason`](Self::reason), without
    /// the lead (`parse error: `, `unsupported: `) a reason taken from an
    /// error's text carries, since the refusal states its own.
    #[must_use]
    pub fn refusal(&self) -> crate::FieldglassError {
        let reason = ["parse error: ", "unsupported: "]
            .iter()
            .find_map(|lead| self.reason.strip_prefix(lead))
            .unwrap_or(&self.reason);
        let said = format!("{} was left out: {reason}", quoted(&self.name));
        match self.cause {
            LeftOutCause::UnreadableMetadata | LeftOutCause::UnreadableDocument { .. } => {
                crate::FieldglassError::Parse(said)
            }
            _ => crate::FieldglassError::UnsupportedSection(said),
        }
    }
}

/// Which of one array's attributes a container could not read, by name
/// (#1687): what [`ArraySource::unread_attribute_names`] returns.
///
/// [`ArraySource::attributes_not_read`] says the same thing in the reader's
/// words, for showing. This is for a caller that decides something from it,
/// such as whether a time can be dated when its `calendar` may be among what
/// is missing, without reading the words.
///
/// An attribute is lost one of two ways. It may be left out entirely, or it
/// may be kept in part: a NetCDF-4 array of fixed-length strings that could
/// not be read whole is kept as its first element, which is text that may not
/// be what the file means. [`Self::names`] has both kinds and
/// [`Self::read_in_part`] the second. A container can also lose attributes
/// whose names it could not read; [`Self::unnamed`] counts those, so a caller
/// knows that any attribute the array does not have may be one of them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct UnreadAttributeNames {
    /// Attributes left out entirely.
    left_out: Vec<String>,
    /// Attributes kept as their first element only.
    read_in_part: Vec<String>,
    /// Attributes left out whose names were not read.
    unnamed: usize,
}

impl UnreadAttributeNames {
    /// The attributes `left_out` entirely, those kept only `read_in_part`,
    /// and how many were left out `unnamed`.
    pub fn new(left_out: Vec<String>, read_in_part: Vec<String>, unnamed: usize) -> Self {
        Self {
            left_out,
            read_in_part,
            unnamed,
        }
    }

    /// Every attribute named, left out or read in part: those left out
    /// first, then those read in part, each in the order the container gave.
    pub fn names(&self) -> impl Iterator<Item = &str> + '_ {
        self.left_out
            .iter()
            .chain(&self.read_in_part)
            .map(String::as_str)
    }

    /// The attributes kept as their first element only. A subset of
    /// [`Self::names`].
    pub fn read_in_part(&self) -> impl Iterator<Item = &str> + '_ {
        self.read_in_part.iter().map(String::as_str)
    }

    /// How many attributes were left out whose names were not read.
    pub fn unnamed(&self) -> usize {
        self.unnamed
    }

    /// Whether nothing is named or counted.
    pub fn is_empty(&self) -> bool {
        self.left_out.is_empty() && self.read_in_part.is_empty() && self.unnamed == 0
    }
}

/// Why an array is not one a map can be drawn from, as a code (#1129).
///
/// Three kinds of answer share it. An array a container **left out**, one
/// this build does not read, gets one of the first five or
/// [`RectilinearChunks`](Self::RectilinearChunks), from the reader that
/// declined it ([`ArraySource::left_out`]). A **readable** array that is no
/// map gets [`Text`](Self::Text), [`UnsupportedDtype`](Self::UnsupportedDtype),
/// [`TooFewDimensions`](Self::TooFewDimensions),
/// [`Coordinate`](Self::Coordinate) or
/// [`GridCoordinate`](Self::GridCoordinate), from
/// [`crate::cf::undrawable_arrays`].
/// An array a container lists but a read cannot decode
/// ([`ArraySource::undecodable`]) gets
/// [`UnsupportedCodec`](Self::UnsupportedCodec),
/// [`UnsupportedDtype`](Self::UnsupportedDtype),
/// [`Imagery`](Self::Imagery), [`VirtualDataset`](Self::VirtualDataset),
/// [`ExternalStorage`](Self::ExternalStorage),
/// [`Unsupported`](Self::Unsupported) or
/// [`UnreadableMetadata`](Self::UnreadableMetadata). One vocabulary, so a
/// host words each case once.
///
/// A code carries what names the thing at fault: the element type as the
/// container spells it, the dimension and its two lengths, the rank, the
/// kind of image.
///
/// `#[non_exhaustive]`: a later release may add a code, when a reader declines
/// something none of these name, so a `match` on it outside this crate keeps
/// a wildcard arm that words a code it does not know. The `fieldglass` crate
/// sends such a code to a host as `unsupported`, with the reader's `reason`
/// unchanged. A test there holds every code in `one_of_each` (behind the
/// `testing` feature) to a wire code of its own, so a code added here
/// without a wire twin fails that test rather than crossing as `unsupported`
/// unnoticed.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(
    feature = "serde",
    serde(
        tag = "code",
        rename_all = "snake_case",
        rename_all_fields = "camelCase"
    )
)]
#[non_exhaustive]
pub enum LeftOutCause {
    /// An element type this build does not decode: a compound or
    /// variable-length HDF5 type, a 16-bit float, a complex number. Made
    /// with [`unsupported_dtype`](Self::unsupported_dtype).
    #[non_exhaustive]
    UnsupportedDtype {
        /// The type as the container spells it (`"compound"`, `"<f2"`).
        /// TIFF names no types, so a GeoTIFF's is its samples' size and
        /// format in words (`"12-bit unsigned integer"`), worded for
        /// showing; it may be reworded.
        dtype: String,
    },
    /// Text rather than numbers: a Zarr string type, or a NetCDF `char` or
    /// string variable.
    Text,
    /// The array gives a dimension it shares with the rest of its group a
    /// length another array of the group does not, so the two cannot share
    /// one axis. Made with [`dimension_clash`](Self::dimension_clash).
    ///
    /// No Fieldglass reader gives it now. The Zarr reader did before 0.7.0,
    /// and now lists such an array on anonymous axes of its own
    /// lengths with a note, as the NetCDF-4 reader does (#2459). Kept so a
    /// host's `match` and its wording for the code keep working, and for a
    /// reader that leaves such an array out.
    #[non_exhaustive]
    DimensionClash {
        /// The dimension, as the array names it.
        dimension: String,
        /// How many values the array gives it.
        length: u64,
        /// The array of the group that gave the dimension its length first,
        /// path-qualified as [`Group::arrays_qualified`] spells it.
        other: String,
        /// The length `other` gives it.
        other_length: u64,
    },
    /// The description is valid but uses something this build does not read,
    /// and none of the codes below names it. A chunk grid other than
    /// `regular` that is not rectilinear is one.
    Unsupported,
    /// The array's description does not parse.
    UnreadableMetadata,
    /// The array's metadata document, named, does not parse (#2389): a Zarr
    /// array's `zarr.json` or `.zarray`, or the consolidated metadata it was
    /// read from (#2469, #2511).
    /// [`UnreadableMetadata`](Self::UnreadableMetadata) is the same for a
    /// container that names no document. Made with
    /// [`unreadable_document`](Self::unreadable_document).
    #[non_exhaustive]
    UnreadableDocument {
        /// The document the array's metadata was read from, as the container
        /// spells it: the file name `"zarr.json"` or `".zarray"`, or
        /// `".zmetadata"` for a v2 array read from the store's consolidated
        /// metadata, or `"consolidated_metadata"` for a v3 array read from
        /// the `consolidated_metadata` of its root's `zarr.json`, the member
        /// that holds it. More may come; a host shows one it does not know
        /// as it is.
        document: String,
    },
    /// Readable, but with fewer than the two dimensions a map has. Made with
    /// [`too_few_dimensions`](Self::too_few_dimensions).
    #[non_exhaustive]
    TooFewDimensions {
        /// How many it has: 0 for a single value, 1 for a line of them.
        rank: u32,
    },
    /// Readable, but a coordinate: the values along a dimension, which place
    /// the other arrays on it, rather than a field of its own. Half of
    /// another array's 2-D latitude and longitude is
    /// [`GridCoordinate`](Self::GridCoordinate) instead.
    Coordinate,
    /// Described, but stored through a codec this build does not decode
    /// (#1136): a Zarr codec, an HDF5 filter or a TIFF compression. Given
    /// for an array [`ArraySource::undecodable`] names, which is still
    /// listed, and never for one left out. Made with
    /// [`unsupported_codec`](Self::unsupported_codec).
    #[non_exhaustive]
    UnsupportedCodec {
        /// The codec's name: a Zarr codec's id or name as the document
        /// spells it (`"bz2"`); an HDF5 filter's name in the library for a
        /// predefined one (`"scaleoffset"`), its short name in The HDF
        /// Group's registry for a registered one (`"BZIP2"`, `"LZ4"`), or
        /// `"filter <id>"`; a TIFF compression's name (`"LZMA"`), or
        /// `"compression <code>"`. For showing, and to compare with another
        /// array's; not a key into any table.
        codec: String,
    },
    /// An image rather than a data field: a TIFF whose pixels are colors,
    /// such as an RGB, palette or JPEG-compressed image (#1975). Its pixels
    /// are not decoded. Made with [`imagery`](Self::imagery).
    #[non_exhaustive]
    Imagery {
        /// What kind of image, for showing: `"RGB"`, `"palette"`,
        /// `"separated color"`, `"YCbCr"`, `"CIE L*a*b*"`, `"JPEG"`,
        /// `"color map"`, or `"photometric interpretation <n>"`.
        kind: String,
    },
    /// Readable, but the latitudes or longitudes of another array's grid:
    /// half of the 2-D pair its `coordinates` attribute names (#218). Made
    /// with [`grid_coordinate`](Self::grid_coordinate).
    #[non_exhaustive]
    GridCoordinate {
        /// Whether it holds the grid's latitudes or its longitudes.
        axis: crate::cf::geometry::AxisKind,
        /// The array it places, path-qualified as
        /// [`Group::arrays_qualified`] spells it: the first one, by the
        /// container's order, when several name it.
        of: String,
    },
    /// Stored in a Zarr v3 `rectilinear` chunk grid, whose chunks differ in
    /// size along a dimension, which this build does not read (#2074).
    RectilinearChunks,
    /// An HDF5 virtual dataset (data layout class 3), whose values the HDF5
    /// library maps from other datasets, in the same file or in others, and
    /// which this build does not read (#2444). Given for an array
    /// [`ArraySource::undecodable`] names, which is still listed.
    VirtualDataset,
    /// An HDF5 dataset whose values are stored in separate files, which its
    /// External Data Files message names: the HDF5 library reads them from
    /// those files when they are present, and this build does not (#2444).
    /// Given for an array [`ArraySource::undecodable`] names, which is still
    /// listed.
    ExternalStorage,
}

impl LeftOutCause {
    /// [`UnsupportedDtype`](Self::UnsupportedDtype): the element type
    /// `dtype`, as the container spells it, is not decoded.
    pub fn unsupported_dtype(dtype: impl Into<String>) -> Self {
        Self::UnsupportedDtype {
            dtype: dtype.into(),
        }
    }

    /// [`DimensionClash`](Self::DimensionClash): the array gives `dimension`
    /// `length` values, where `other` gave it `other_length` first.
    pub fn dimension_clash(
        dimension: impl Into<String>,
        length: u64,
        other: impl Into<String>,
        other_length: u64,
    ) -> Self {
        Self::DimensionClash {
            dimension: dimension.into(),
            length,
            other: other.into(),
            other_length,
        }
    }

    /// [`UnreadableDocument`](Self::UnreadableDocument): the array's
    /// `document` does not parse.
    pub fn unreadable_document(document: impl Into<String>) -> Self {
        Self::UnreadableDocument {
            document: document.into(),
        }
    }

    /// [`TooFewDimensions`](Self::TooFewDimensions): the array has only
    /// `rank` dimensions.
    pub fn too_few_dimensions(rank: u32) -> Self {
        Self::TooFewDimensions { rank }
    }

    /// [`UnsupportedCodec`](Self::UnsupportedCodec): the array is stored
    /// through `codec`, named as the variant's field says.
    pub fn unsupported_codec(codec: impl Into<String>) -> Self {
        Self::UnsupportedCodec {
            codec: codec.into(),
        }
    }

    /// [`Imagery`](Self::Imagery) of `kind`.
    pub fn imagery(kind: impl Into<String>) -> Self {
        Self::Imagery { kind: kind.into() }
    }

    /// [`GridCoordinate`](Self::GridCoordinate): the `axis` half of `of`'s
    /// 2-D latitude and longitude.
    pub fn grid_coordinate(axis: crate::cf::geometry::AxisKind, of: impl Into<String>) -> Self {
        Self::GridCoordinate {
            axis,
            of: of.into(),
        }
    }

    /// One value of every code, for a test of code that maps or words each
    /// one. Behind the `testing` feature.
    ///
    /// The `match` inside names every code with no wildcard, and
    /// `#[non_exhaustive]` does not apply inside this crate, so a code added
    /// to the enum stops this crate's tests from building until it is named
    /// there, beside the list it has to join. Naming it in the `match` alone
    /// still builds; the `fieldglass` crate's test of its wire mapping
    /// compares this list with every code serde knows, and fails then.
    #[cfg(any(feature = "testing", test))]
    pub fn one_of_each() -> Vec<Self> {
        let all = vec![
            Self::unsupported_dtype("<f2"),
            Self::Text,
            Self::DimensionClash {
                dimension: "x".to_string(),
                length: 360,
                other: "tas".to_string(),
                other_length: 720,
            },
            Self::Unsupported,
            Self::UnreadableMetadata,
            Self::unreadable_document("zarr.json"),
            Self::too_few_dimensions(1),
            Self::Coordinate,
            Self::unsupported_codec("bz2"),
            Self::Imagery {
                kind: "RGB".to_string(),
            },
            Self::grid_coordinate(crate::cf::geometry::AxisKind::Latitude, "tas"),
            Self::RectilinearChunks,
            Self::VirtualDataset,
            Self::ExternalStorage,
        ];
        for cause in &all {
            match cause {
                Self::UnsupportedDtype { .. }
                | Self::Text
                | Self::DimensionClash { .. }
                | Self::Unsupported
                | Self::UnreadableMetadata
                | Self::UnreadableDocument { .. }
                | Self::TooFewDimensions { .. }
                | Self::Coordinate
                | Self::UnsupportedCodec { .. }
                | Self::Imagery { .. }
                | Self::GridCoordinate { .. }
                | Self::RectilinearChunks
                | Self::VirtualDataset
                | Self::ExternalStorage => {}
            }
        }
        all
    }
}

/// Where a container's arrays are read from: the array-level IO seam (#658).
///
/// One rung above [`ByteSource`](crate::bytes::ByteSource) and
/// [`ObjectSource`](crate::bytes::ObjectSource). Those answer "give me these
/// bytes"; this answers "give me this array's values", and each implementation
/// decides what that costs — a Zarr store spells chunk keys and reads them from
/// an `ObjectSource`, a NetCDF file walks its own header or chunk index over a
/// `ByteSource`. What sits above — CF conventions, placing a slice on the
/// Earth, a host's variable list — is written once against this and never
/// learns which container it has.
///
/// The model types stay plain structs, as ADR-0010 decision 1 has them: this is
/// a trait because it is IO, the way the two byte seams are, and it is
/// object-safe so a caller can hold any container as `&dyn ArraySource`.
///
/// # Raw, and where CF happens
///
/// [`read_region`](Self::read_region) returns what the container **stores**:
/// the element values, with no `scale_factor`, `add_offset` or `_FillValue`
/// applied. `None` marks only a cell the container itself can give no number
/// for. The CF mask-and-scale is [`read_region_physical`](Self::read_region_physical),
/// which reads the rule out of the array's own attributes through
/// [`CfUnpacking`] — so there is one CF path, whatever the container, and a
/// container whose convention keeps a CF attribute somewhere else (Zarr v2
/// keeps `_FillValue` as the array's `fill_value`) presents it as an attribute
/// rather than growing a second rule.
pub trait ArraySource {
    /// The container's structure: its groups, their dimensions and
    /// attributes, and the arrays in them, described rather than decoded.
    fn group(&self) -> &Group;

    /// One array's stored values over a region, in C order.
    ///
    /// `array` is path-qualified the way [`Group::arrays_qualified`] spells
    /// it. `region` holds one half-open element range per axis, in the
    /// array's declared axis order; the result has the product of their
    /// lengths, last axis fastest.
    ///
    /// # Errors
    ///
    /// An array this container does not hold
    /// ([`FieldglassError::NoSuchArray`](crate::FieldglassError::NoSuchArray),
    /// or [`LeftOut::refusal`] for one it left out), a region with a range
    /// that starts after it ends, on any axis
    /// ([`FieldglassError::InvalidRequest`](crate::FieldglassError::InvalidRequest),
    /// as [`check_region_runs_forward`] refuses it, #2748), a region of the
    /// wrong rank or past the array's shape, and any failure reading or
    /// decoding the storage behind it. A failure is the one array's: the rest
    /// of the container stays readable. A range that starts where it ends is
    /// empty, and so is the read.
    fn read_region(
        &self,
        array: &str,
        region: &[Range<u64>],
    ) -> Result<Vec<Option<f64>>, crate::FieldglassError>;

    /// The arrays this container holds and this build will not read, each with
    /// why — see [`LeftOut`].
    ///
    /// Empty by default, which is the honest answer for a container that reads
    /// everything it can describe. An implementation that leaves arrays out
    /// overrides it; a host shows the list beside
    /// [`Group::arrays_qualified`] rather than wondering why a name is missing
    /// from it.
    fn left_out(&self) -> Vec<LeftOut> {
        Vec::new()
    }

    /// The arrays in [`group`](Self::group) a read cannot decode in this
    /// build, each with the error a read of it returns, though the container
    /// describes them (#1855): an HDF5 dataset stored with a filter this build
    /// does not undo, or a Zarr array whose codec chain it does not (#1136).
    /// A codec or filter it does not decode is
    /// [`LeftOutCause::UnsupportedCodec`], naming it. They are listed as any other array is, and are never in
    /// [`left_out`](Self::left_out), which names the arrays not in the group.
    /// A host offers none of them for drawing, and places a field on such a
    /// coordinate as if it were absent, by passing these names to
    /// [`crate::cf::slice_placement_with_absent`].
    ///
    /// Empty by default, which is the honest answer for a container whose
    /// listing does not look ahead at what a read will refuse. Names are
    /// spelled as [`Group::arrays_qualified`] spells them.
    fn undecodable(&self) -> Vec<LeftOut> {
        Vec::new()
    }

    /// What the reader found wrong in the container and read anyway, each
    /// with the [`Rule`](crate::Rule) it broke (ADR-0022), at most
    /// [`FINDINGS_PER_RULE`](crate::FINDINGS_PER_RULE) of a rule (the
    /// current cap, which may change in any release) as
    /// [`listed`](crate::listed) keeps them. A caller that needs the cap to
    /// hold whatever the implementation returns applies
    /// [`capped`](crate::capped).
    ///
    /// Built when asked, from what the reader kept when it opened the
    /// container. Empty by default, which a container returns until its
    /// reader reports findings; it does not yet mean nothing was wrong.
    fn findings(&self) -> Vec<crate::Finding> {
        Vec::new()
    }

    /// Which of an array's attributes this container could not read, and
    /// why, for an array it still lists (#1604).
    ///
    /// `array` is path-qualified as [`Group::arrays_qualified`] spells it.
    /// `None` by default, which is the honest answer for a container that
    /// reads every attribute it describes. A NetCDF-4 file can lose an
    /// attribute's text to damage or to a listing cap; the array is kept
    /// without it, and this says so, whatever it lost: a `units` or a
    /// `calendar` as much as a `long_name`. Such an array is never in
    /// [`left_out`](Self::left_out). The text is the reader's, naming each
    /// attribute.
    fn attributes_not_read(&self, array: &str) -> Option<String> {
        let _ = array;
        None
    }

    /// The attributes [`attributes_not_read`](Self::attributes_not_read)
    /// is about, by name, with those kept only in part and a count of those
    /// whose names were not read (#1687).
    ///
    /// `None` by default, as for `attributes_not_read`, and `None` exactly
    /// when that is. What a caller decides from: a time whose `calendar` or
    /// `units` is named here is not dated on what is left of it.
    fn unread_attribute_names(&self, array: &str) -> Option<UnreadAttributeNames> {
        let _ = array;
        None
    }

    /// Which of the root group's attributes, the ones a container calls
    /// global, it could not read, and why (#1604). `None` by default, as for
    /// [`attributes_not_read`](Self::attributes_not_read): the container
    /// opens with the rest, and this names what is missing from
    /// [`Group::attributes`].
    fn global_attributes_not_read(&self) -> Option<String> {
        None
    }

    /// Whether the attribute `name` of `array` is one this container presents
    /// from its own metadata, rather than one the array states (#1305).
    ///
    /// `false` by default, which is the honest answer for a container whose
    /// attributes are all the file's own. A Zarr v2 array's `fill_value` is
    /// presented as `_FillValue` when its attributes state none (see
    /// [Raw, and where CF happens](ArraySource#raw-and-where-cf-happens)),
    /// which is how xarray reads a data array. But zarr-python writes a
    /// `fill_value` for every array, often 0, so on a coordinate it says
    /// nothing about which values are missing, and a longitude of 0° is real.
    /// CF placement masks a coordinate only by the fill values it states.
    fn presents_attribute(&self, array: &str, name: &str) -> bool {
        let _ = (array, name);
        false
    }

    /// Whether this container's attributes carry a type of their own, as a
    /// netCDF attribute does, so its CF rule is
    /// [`CfUnpacking::from_nug_attributes`] rather than
    /// [`CfUnpacking::from_typed_attributes`]. One thing follows from it: a
    /// `byte` whose valid range, stated as numbers, is one of unsigned bytes
    /// is read as unsigned (#2570); one stated as text is not (#2784). The
    /// NUG lets a byte's bounds be "of a signed integral type to specify
    /// the intended range", which a netCDF attribute's own type can be. A
    /// `_FillValue` or `missing_value` on a `float` that is no `float`, such
    /// as a `double` 0.1, is read as the nearest `float` either way
    /// ([`narrowed_sentinel`], #2620, #2700).
    ///
    /// `false` by default. A netCDF reader answers `true`. Placement and the
    /// listing read a coordinate's or a variable's bounds, sentinels and
    /// unsigned view themselves, and read them so too, as the container
    /// reads its data ([`CfUnpacking::for_container`]).
    ///
    /// A wrapper that forwards its reads to another source forwards this
    /// too, as it does [`presents_attribute`](Self::presents_attribute):
    /// left at the default, it reads a netCDF coordinate's range, sentinels
    /// and view otherwise than the source it wraps reads that variable's
    /// data.
    fn attributes_are_typed(&self) -> bool {
        false
    }

    /// Where the 2-D slice of `array` on axes `(y_dim, x_dim)` sits, when
    /// the container states it itself rather than through CF attributes
    /// and coordinate arrays (#1980).
    ///
    /// `None` by default, which is the honest answer for a container whose
    /// placement is read from its attributes and coordinates: NetCDF and
    /// Zarr. A container that answers `Some` for a slice has
    /// [`crate::cf::slice_placement`] and
    /// [`crate::cf::slice_placement_with_absent`] return that answer
    /// unchanged, with no CF rule consulted and no coordinate read, once the
    /// array and the two axes have been checked. `None` for a slice leaves
    /// the CF precedence to place it. A GeoTIFF answers for its image's
    /// `(y, x)` axes from its own tags; `Some(Err(_))` is how it refuses a
    /// placement its tags state wrongly. `y_dim` and `x_dim` are positions
    /// in the array's own axes, as `slice_placement` takes them.
    fn stated_placement(
        &self,
        array: &str,
        y_dim: usize,
        x_dim: usize,
    ) -> Option<Result<crate::cf::SlicePlacement, crate::FieldglassError>> {
        let _ = (array, y_dim, x_dim);
        None
    }

    /// The CF mask-and-scale that turns the stored values of `array` over
    /// `region` into physical ones (#1980). `region` is the one a
    /// [`read_region`](Self::read_region) of those values takes: a range
    /// per axis, in the array's declared order.
    ///
    /// Every value a read of `region` returns follows the rule this gives.
    /// `None` when the container holds no array `array`, or when no one
    /// rule does: the values the region covers follow different rules, as
    /// a GeoTIFF's bands may each state their own scale and offset, so a
    /// region of one band has a rule and a region across two bands that
    /// differ has none. A caller given `None` for an array the container
    /// holds reads through
    /// [`read_region_physical`](Self::read_region_physical), which applies
    /// each value its own rule. A container may also answer `None` for a
    /// region that is not one of the array (an axis missing or out of
    /// range), which a read of it refuses anyway.
    ///
    /// The default is [`CfUnpacking::from_typed_attributes`] over the
    /// array's own element type and attributes, whatever `region` is, and
    /// is `None` only for an array the container does not hold. A
    /// container that overrides this to answer
    /// `None` for a region of an array it holds overrides
    /// `read_region_physical` too.
    ///
    /// The rule compares in `f64`, where two 64-bit integers past 2^53 can
    /// be one number: on an `int64` array, a sentinel of `i64::MAX` also
    /// matches the value below it. The Zarr store and the GeoTIFF reader
    /// compare an `int64` or `uint64` array's sentinels with the stored
    /// integers in `read_region_physical` instead ([`ExactSentinels`],
    /// #2772), and a netCDF reader in its `read_region`; so a caller after
    /// physical values reads them through `read_region_physical`, not by
    /// applying this rule to `read_region`.
    fn unpacking(&self, array: &str, region: &[Range<u64>]) -> Option<CfUnpacking> {
        let _ = region;
        self.array(array).map(|description| {
            CfUnpacking::from_typed_attributes(&description.element_type, &description.attributes)
        })
    }

    /// One array's description, by its path-qualified name.
    ///
    /// The default descends the tree through [`Group::array_qualified`] and
    /// allocates nothing, but searches each group's arrays in turn. A
    /// container that may hold many arrays answers through an
    /// [`ArrayIndex`] kept beside its tree instead, since a listing looks
    /// every array up many times and the search made it quadratic (#2495).
    /// The default used to build [`Group::arrays_qualified`] — a `Vec` and a `String` per
    /// array in the container — and [`read_region_physical`](Self::read_region_physical)
    /// called it on every read, which made a NetCDF file with fifty variables pay
    /// for all fifty names to fetch one array's CF rule (#709).
    fn array(&self, name: &str) -> Option<&ArrayDescription> {
        self.group().array_qualified(name)
    }

    /// [`read_region`](Self::read_region) with the array's CF mask-and-scale
    /// applied — see [`CfUnpacking`] for the rule and the order it runs in.
    ///
    /// The default takes the rule for the region from
    /// [`unpacking`](Self::unpacking). A container with a mask of its own
    /// that no rule carries, such as a GeoTIFF's internal mask or alpha band
    /// (#1980), applies it here as well, so a caller after physical values
    /// reads them through this rather than applying `unpacking` to
    /// `read_region` itself.
    ///
    /// # Errors
    ///
    /// What `read_region` returns, and [`FieldglassError::NoSuchArray`](crate::FieldglassError::NoSuchArray)
    /// for an array the container does not hold when `read_region` has not
    /// already refused it. The default also refuses,
    /// as [`FieldglassError::UnsupportedSection`](crate::FieldglassError::UnsupportedSection),
    /// a region `unpacking` gives no one rule for, which a container that
    /// answers so overrides this to read.
    fn read_region_physical(
        &self,
        array: &str,
        region: &[Range<u64>],
    ) -> Result<Vec<Option<f64>>, crate::FieldglassError> {
        let raw = self.read_region(array, region)?;
        if self.array(array).is_none() {
            return Err(crate::FieldglassError::no_such_array(array));
        }
        let rule = self.unpacking(array, region).ok_or_else(|| {
            crate::FieldglassError::UnsupportedSection(format!(
                "no one scale and offset applies across this region of {array}; read it in \
                 parts",
                array = quoted(array)
            ))
        })?;
        Ok(rule.apply_owned(raw))
    }
}

/// Row-major strides for a box of `extents`, saturating rather than wrapping:
/// a stride past `u64::MAX` belongs to a box no buffer holds, and every offset
/// built from it is then refused rather than aliased onto a small one.
fn strides(extents: &[u64]) -> Vec<u64> {
    let mut out = vec![1u64; extents.len()];
    for axis in (0..extents.len().saturating_sub(1)).rev() {
        out[axis] = out[axis + 1].saturating_mul(extents[axis + 1]);
    }
    out
}

/// Copy the part of one block of an array that falls inside `region` into
/// `out`, which holds the region in C order.
///
/// The block is `block_shape` elements with its first at `origin`. A Zarr
/// chunk at a ragged edge is stored full-size, and because a region never
/// reaches past the array, the part beyond the edge is never inside it — the
/// intersection is the trim. A container that decodes a whole array at once
/// is one block at the origin, and this is the region cut out of it. `out`
/// must be the product of the region's lengths long; a block shorter than its
/// shape leaves the cells it lacks untouched.
///
/// Written once for every container (#704, #939): the Zarr walker assembles
/// chunks with it, and the NetCDF reader places HDF5 chunks and cuts a compact
/// dataset with [`copy_block_elements`], which is this over elements several
/// items wide.
pub fn copy_block<T: Copy>(
    block: &[T],
    block_shape: &[u64],
    origin: &[u64],
    region: &[Range<u64>],
    out: &mut [T],
) {
    copy_block_elements(block, block_shape, origin, region, out, 1);
}

/// [`copy_block`] for elements `width` items long: an element of `block` and
/// of `out` is `width` consecutive items, so a block of stored bytes copies
/// with `width` the element size.
///
/// Every offset is computed in `u64` with checked arithmetic and narrowed with
/// a check, because the shape and origin are a file's own numbers: one that
/// would not fit is skipped rather than wrapped onto cells it does not name. A
/// rank that disagrees between the arguments, or a `width` of zero, copies
/// nothing.
pub fn copy_block_elements<T: Copy>(
    block: &[T],
    block_shape: &[u64],
    origin: &[u64],
    region: &[Range<u64>],
    out: &mut [T],
    width: usize,
) {
    let rank = region.len();
    if width == 0 || block_shape.len() != rank || origin.len() != rank {
        return;
    }
    if rank == 0 {
        if let (Some(slot), Some(value)) = (out.get_mut(..width), block.get(..width)) {
            slot.copy_from_slice(value);
        }
        return;
    }
    let lens: Vec<u64> = region
        .iter()
        .map(|r| r.end.saturating_sub(r.start))
        .collect();
    let lo: Vec<u64> = (0..rank).map(|d| origin[d].max(region[d].start)).collect();
    let hi: Vec<u64> = (0..rank)
        .map(|d| origin[d].saturating_add(block_shape[d]).min(region[d].end))
        .collect();
    if (0..rank).any(|d| lo[d] >= hi[d]) {
        return;
    }
    let (from, to) = (strides(block_shape), strides(&lens));
    let last = rank - 1;
    let Some(run) = usize::try_from(hi[last] - lo[last])
        .ok()
        .and_then(|n| n.checked_mul(width))
    else {
        return;
    };
    let starts: Vec<u64> = region.iter().map(|r| r.start).collect();
    let mut at = lo.clone();
    loop {
        let src = item_offset(&at, origin, &from, width);
        let dst = item_offset(&at, &starts, &to, width);
        if let (Some(src), Some(dst)) = (src, dst)
            && let (Some(target), Some(source)) = (
                dst.checked_add(run).and_then(|end| out.get_mut(dst..end)),
                src.checked_add(run).and_then(|end| block.get(src..end)),
            )
        {
            target.copy_from_slice(source);
        }
        let mut axis = last;
        loop {
            if axis == 0 {
                return;
            }
            axis -= 1;
            at[axis] += 1;
            if at[axis] < hi[axis] {
                break;
            }
            at[axis] = lo[axis];
        }
    }
}

/// The offset, in items, of the element at `at` in a box whose first element
/// is at `corner` and whose row-major strides are `stride`, each element
/// `width` items long; `None` where it does not fit a `usize`. `at` is inside
/// the box, so no subtraction wraps.
fn item_offset(at: &[u64], corner: &[u64], stride: &[u64], width: usize) -> Option<usize> {
    at.iter()
        .zip(corner)
        .zip(stride)
        .try_fold(0u64, |sum, ((&a, &c), &s)| {
            (a - c).checked_mul(s).and_then(|o| sum.checked_add(o))
        })
        .and_then(|o| usize::try_from(o).ok())
        .and_then(|o| o.checked_mul(width))
}

/// The clause a reader says an axis is unnamed with when the dimension it
/// names has another length: `its dimension "x" has 3 values but this axis
/// has 5` ("1 value" for a length of 1). One wording for the NetCDF-4 and
/// Zarr readers, which both list such an array on anonymous axes of its own
/// lengths (#2412, #2459).
///
/// For format crates building that note; not advertised API. The text is
/// wording for a message, not a format to parse back.
#[doc(hidden)]
#[must_use]
pub fn axis_length_clause(dimension: &str, dimension_length: u64, axis_length: u64) -> String {
    let values = if dimension_length == 1 {
        "value"
    } else {
        "values"
    };
    format!(
        "its dimension {} has {dimension_length} {values} but this axis has {axis_length}",
        crate::quoted(dimension)
    )
}

/// The prefix netCDF-C puts on the HDF5 name of a variable that is named
/// like a dimension of its group but is not that dimension's coordinate
/// variable, since the dimension's scale has the name (`NON_COORD_PREPEND`
/// in `libhdf5/hdf5internal.h`, `give_var_secret_name` in
/// `libhdf5/hdf5var.c`).
const NON_COORD_PREPEND: &str = "_nc4_non_coord_";

/// `path`, an array's name, path-qualified or not, with netCDF-C's prefix
/// `_nc4_non_coord_` taken off its last segment, as netCDF-C's `read_var`
/// (`libhdf5/hdf5open.c`) takes it off a dataset's name (#2768): netCDF-C
/// stores a variable `x(t, x)` as `_nc4_non_coord_x`, so that it does not
/// take the name of the dimension `x`'s scale, and lists it as `x`.
///
/// `None` unless the last segment starts with the prefix, in that case,
/// and is longer than it: `g/_nc4_non_coord_x` gives `g/x`, and
/// `_nc4_non_coord_` alone gives `None`. The NetCDF-4 reader names a
/// dataset so, and the Zarr store an array of a kerchunk reference, which
/// keeps the HDF5 name. Each keeps the stored name when its group has
/// another variable of the shorter one.
pub fn without_non_coord_prefix(path: &str) -> Option<String> {
    let (group, leaf) = path.rsplit_once('/').unwrap_or(("", path));
    let name = leaf
        .strip_prefix(NON_COORD_PREPEND)
        .filter(|name| !name.is_empty())?;
    Some(if group.is_empty() && !path.contains('/') {
        name.to_string()
    } else {
        format!("{group}/{name}")
    })
}

/// One anonymous axis [`PhonyDimensions`] invented.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PhonyDimension {
    /// `phony_dim_N`.
    pub name: String,
    /// How many points it has.
    pub length: u64,
    /// Whether any array using it says it can grow.
    pub unlimited: bool,
}

/// Names the axes of arrays that name none, `phony_dim_0` and so on (moved
/// from `fieldglass-netcdf` for #704, so the Zarr walker uses it rather than
/// a second rule).
///
/// It has two rules, which differ by design. [`axes_for`](Self::axes_for)
/// is the rule of 0.6, described below, which the Zarr walker uses: an axis
/// reuses an anonymous axis of its extent, in one numbering.
/// [`axes_in`](Self::axes_in) is netCDF-C's (`create_phony_dims` in
/// `libhdf5/hdf5open.c`), which the NetCDF-4 reader uses since #2752: an
/// axis reuses only one of its own group that agrees with it about growing,
/// and the numbering runs across the groups. For the arrays of one group
/// where no extensible axis has a fixed axis's extent, the two give the same
/// names, and they are the names `ncdump -h` gives.
///
/// Measured against netCDF-C (through netCDF4-python) on a file whose datasets
/// deliberately repeat, differ and transpose their shapes:
///
/// ```text
/// a_8x8 → (phony_dim_0=8, phony_dim_1=8)    b_8x8 → (phony_dim_0, phony_dim_1)
/// c_4x6 → (phony_dim_2=4, phony_dim_3=6)    d_6x4 → (phony_dim_3, phony_dim_2)
/// e_1d7 → (phony_dim_4=7)
/// ```
///
/// So `axes_for`'s rule is per *axis*, not per shape: reuse the
/// lowest-numbered existing anonymous axis of that extent which this array is
/// not already using, and otherwise allocate the next number. `a_8x8` is the case that rules out
/// deduplicating by length alone — both its axes are 8 long and it still gets
/// two — and `d_6x4` is the case that rules out matching whole shapes, since it
/// reuses `c_4x6`'s pair transposed.
///
/// Through [`axes_in`](Self::axes_in), an axis reuses only an anonymous
/// axis that agrees with it about growing: an extensible axis one that is
/// unlimited, a fixed axis one that is fixed, as `create_phony_dims`
/// matches them (#2752). [`axes_for`](Self::axes_for) matches by extent
/// alone.
///
/// # Groups
///
/// netCDF-C reuses an anonymous axis only within one group, and numbers
/// them across the whole file from one counter, the next dimension id
/// (#2752). [`axes_in`](Self::axes_in) takes the group, as a number the
/// caller gives each of its groups, and [`number_from`](Self::number_from)
/// starts the counter past the dimensions a container names itself.
/// [`axes_for`](Self::axes_for) works in group 0.
#[derive(Debug, Default)]
pub struct PhonyDimensions {
    /// Every anonymous axis handed out, in the order it was, which is the
    /// order of its number.
    handed: Vec<PhonyEntry>,
    /// The axes of each group and length, as indices into `handed`, in the
    /// order they were handed out. An axis reuses the first of its list it
    /// can, so this finds it without a walk of every axis.
    by_extent: std::collections::HashMap<(usize, u64), Vec<usize>>,
    /// The number the next new axis is given, unless it is reserved. A
    /// `u64`, so a start past every dimension id a file states, which is an
    /// `i64` at most, leaves room for every axis this could hold.
    next: u64,
    /// The numbers [`reserve_in`](Self::reserve_in) took out of use in a
    /// group: a dimension the container names itself already has the name.
    reserved: std::collections::BTreeSet<(usize, u64)>,
}

/// One axis [`PhonyDimensions`] handed out.
#[derive(Debug, Clone, Copy)]
struct PhonyEntry {
    number: u64,
    group: usize,
    length: u64,
    /// What netCDF-C carries through from `H5S_UNLIMITED` to the dimension
    /// it invents: `hdf5_ea_chunk_index.h5` reads back as `phony_dim_0 =
    /// 600 (unlimited)`, so this does too.
    unlimited: bool,
}

/// Past this many axes, [`PhonyDimensions::axes_in`] marks the axes an
/// array already uses in a table rather than searching its list of them, so
/// a crafted rank costs the square of the rank and not its cube (#2459).
const PHONY_TABLE_RANK: usize = 16;

impl PhonyDimensions {
    /// The ordered axis names for an array of these extents, allocating as it
    /// goes. `unlimited_axes` may be shorter than `extents`; a missing entry is
    /// a fixed axis. An axis reuses an anonymous axis of its extent whether
    /// or not the two agree about growing, and the one they share is
    /// unlimited if any array using it says it can grow. This is the rule of
    /// 0.6; [`axes_in`](Self::axes_in) is netCDF-C's. Use one of the two on
    /// one value.
    pub fn axes_for(&mut self, extents: &[u64], unlimited_axes: &[bool]) -> Vec<String> {
        self.allocate(0, extents, unlimited_axes, false)
    }

    /// The ordered axis names for an array of these extents in `group`,
    /// allocating as it goes. An axis reuses only an axis of its own group;
    /// a new one takes the next number, counted across every group.
    /// `unlimited_axes` may be shorter than `extents`; a missing entry is a
    /// fixed axis. The names are bare, `phony_dim_N`: where a group's
    /// dimensions are listed, and under what name, is the caller's. An axis
    /// reuses only an axis that agrees with it about growing.
    pub fn axes_in(
        &mut self,
        group: usize,
        extents: &[u64],
        unlimited_axes: &[bool],
    ) -> Vec<String> {
        self.allocate(group, extents, unlimited_axes, true)
    }

    /// [`axes_in`](Self::axes_in) when `agree`, and otherwise
    /// [`axes_for`](Self::axes_for)'s rule of 0.6 in `group`.
    fn allocate(
        &mut self,
        group: usize,
        extents: &[u64],
        unlimited_axes: &[bool],
        agree: bool,
    ) -> Vec<String> {
        let mut taken: Vec<usize> = Vec::with_capacity(extents.len());
        // Which entries `taken` holds, for a large rank only: a small one
        // searches `taken`, which allocates nothing more.
        let mut in_use: Vec<bool> = Vec::new();
        let table = extents.len() > PHONY_TABLE_RANK;
        for (axis, &length) in extents.iter().enumerate() {
            let unlimited = unlimited_axes.get(axis).copied().unwrap_or(false);
            let key = (group, length);
            let existing = self.by_extent.get(&key).and_then(|entries| {
                entries.iter().copied().find(|&i| {
                    (!agree || self.handed[i].unlimited == unlimited)
                        && !if table {
                            in_use.get(i).copied().unwrap_or(false)
                        } else {
                            taken.contains(&i)
                        }
                })
            });
            let index = match existing {
                Some(i) => {
                    // Shared whatever the two say, under the rule of 0.6:
                    // one writer saying it grows is enough, as the dimension
                    // describes what the container permits.
                    self.handed[i].unlimited |= unlimited;
                    i
                }
                None => {
                    // A reserved number is passed over, so no axis is named
                    // after a dimension the container states. Each is passed
                    // once, so this costs one step per reserved number below
                    // the next one handed out.
                    while self.reserved.contains(&(group, self.next)) {
                        self.next = self.next.saturating_add(1);
                    }
                    let index = self.handed.len();
                    self.handed.push(PhonyEntry {
                        number: self.next,
                        group,
                        length,
                        unlimited,
                    });
                    self.next = self.next.saturating_add(1);
                    self.by_extent.entry(key).or_default().push(index);
                    index
                }
            };
            if table {
                if in_use.len() <= index {
                    in_use.resize(index + 1, false);
                }
                in_use[index] = true;
            }
            taken.push(index);
        }
        taken
            .iter()
            .map(|&i| format!("phony_dim_{}", self.handed[i].number))
            .collect()
    }

    /// Hand out no number below `first`: netCDF-C names an anonymous axis
    /// after the next dimension id, so the first is past every id the
    /// dimensions the container names itself were given (#2752). A number
    /// already handed out is kept, and the counter never moves back.
    pub fn number_from(&mut self, first: u64) {
        self.next = self.next.max(first);
    }

    /// Never hand out `name`, because a dimension the container names
    /// itself has it: an axis named `phony_dim_0` by the container and one
    /// named here would otherwise be one dimension of two lengths (#2459).
    /// The same as [`reserve_in`](Self::reserve_in) for group 0.
    pub fn reserve(&mut self, name: &str) {
        self.reserve_in(0, name);
    }

    /// Never hand out `name` in `group`, because a dimension of that group
    /// that the container names itself has it (#2459). Only a name
    /// [`axes_in`](Self::axes_in) could give, `phony_dim_N` with `N` written
    /// as it writes it, takes a number out of use; any other name is
    /// ignored. Call it before `axes_in`: a name already handed out stays in
    /// use, as only numbers not yet reached are passed over. Another group
    /// may still be given the number; once `group` has passed over it, as
    /// the counter is one, none is. netCDF-C
    /// reserves nothing, and can give a group two dimensions of one name;
    /// this departs from its rule so that names never repeat in a group
    /// (#2640).
    pub fn reserve_in(&mut self, group: usize, name: &str) {
        let Some(number) = name.strip_prefix("phony_dim_") else {
            return;
        };
        // `phony_dim_01` and `phony_dim_+1` are not names this gives.
        if let Ok(n) = number.parse::<u64>()
            && n.to_string() == number
        {
            self.reserved.insert((group, n));
        }
    }

    /// Everything allocated so far, in every group, in allocation order,
    /// which is the order of their numbers, without the numbers
    /// [`reserve`](Self::reserve) passed over.
    pub fn dimensions(&self) -> Vec<PhonyDimension> {
        self.grouped_dimensions()
            .into_iter()
            .map(|(_, d)| d)
            .collect()
    }

    /// [`dimensions`](Self::dimensions), each with the group
    /// [`axes_in`](Self::axes_in) was given for it.
    pub fn grouped_dimensions(&self) -> Vec<(usize, PhonyDimension)> {
        self.handed
            .iter()
            .map(|entry| {
                (
                    entry.group,
                    PhonyDimension {
                        name: format!("phony_dim_{}", entry.number),
                        length: entry.length,
                        unlimited: entry.unlimited,
                    },
                )
            })
            .collect()
    }
}

/// The CF mask-and-scale an array's attributes call for, read once.
///
/// # The rule, stated in one place
///
/// The CF conventions store a physical quantity as integers plus a linear
/// transform, and mark the cells that mean nothing. Reading that is three
/// steps, and the **order matters**:
///
/// 1. cells equal to a fill sentinel (`_FillValue`, `missing_value`) are
///    absent;
/// 2. cells outside the valid bounds (`valid_range`, or `valid_min` /
///    `valid_max`) are absent — compared in **packed** units, inclusive, since
///    the bounds describe what is stored;
/// 3. what survives becomes `value * scale_factor + add_offset`.
///
/// Applying the transform before the bounds test compares a physical value
/// against a packed threshold and throws away good data. Both readers that need
/// this now read it from here, so the order cannot differ between them.
///
/// A `NaN` survives the bounds test — both comparisons are false for `NaN` —
/// and stays `NaN`, which is what the reference implementations do: they mask
/// only the declared sentinels.
///
/// # A container's own fill, before this
///
/// The rule reads only attributes. A container whose format gives an
/// undeclared fill a meaning masks it in
/// [`ArraySource::read_region`] itself, before this runs, so step 1 also
/// holds for it. A NetCDF file is the one case: a variable with no
/// `_FillValue` is filled with its type's default (`NC_FILL_FLOAT`, -32767
/// for a `short`, and the rest), and `ncdump` and netCDF4-python read that
/// value as missing, so the NetCDF reader masks it, though not for a
/// one-byte type, all of whose values are valid (#2496). The mask is in
/// packed units, so a packed `short` loses its -32767 before it is scaled.
/// A `_FillValue` replaces the default. The other formats have no assumed
/// fill: a Zarr `fill_value` and a GeoTIFF's no-data are stated, and are
/// masked only as they are stated.
///
/// # `_Unsigned`
///
/// The netCDF convention `_Unsigned = "true"` on a signed integer array says
/// its stored bits are an unsigned integer of the same width (#2550): a
/// `short` holding -32767 means 32769. A rule built with
/// [`from_typed_attributes`](Self::from_typed_attributes) for such an array
/// reads its `_FillValue`, `missing_value`, `valid_range`, `valid_min` and
/// `valid_max` as they are stated, in the stored type, and reads them the
/// same way: a `valid_range` of 1 and -3 on a `short` is 1 to 65533. The
/// sentinels are compared with the stored value, and the bounds in unsigned
/// order on it, so the compare is as exact as the stored value is, a 64-bit
/// one included. Only the value that survives is taken as unsigned, then
/// scaled. A sentinel stated as the unsigned value of a stored one, such as
/// 65534 on a `short`, is read as that stored value, -2, up to 32 bits
/// ([`unsigned_sentinel_stored`], #2718), and listed by
/// [`unsigned_sentinels`](Self::unsigned_sentinels) as a repair; a netCDF
/// file and a Zarr store are read so alike. Any other sentinel or bound
/// that is no value of the stored type, such as a `valid_max` of 65534, is
/// read as it is for any integer array (below). The
/// flag is read as netCDF4-python reads it,
/// the text `true` or `True`; any other value, or the attribute on an
/// unsigned or a float array, changes nothing. A container that masks an
/// undeclared default fill masks the stored type's for such an array, as
/// the bits it is stored as (a `short`'s -32767, which reads as 32769), as
/// netCDF4-python 1.7.6 does (#2612). [`from_attributes`](Self::from_attributes) knows no element type,
/// so it does not read `_Unsigned`.
///
/// # An entry that is no value of the type
///
/// A rule built with [`from_typed_attributes`](Self::from_typed_attributes)
/// leaves out a `valid_min` or `valid_max` that is no value of an integer
/// array's stored type, a fraction included, or rounds past a `float`'s range
/// (#2570), as netCDF4-python leaves it out ("cannot be safely cast"): a
/// `valid_min` of 40000 on a `short` masks nothing. A `valid_range` with
/// such an end is left out whole, and `valid_min` and `valid_max` are read
/// in its place. A bound that rounds inside a `float`'s range but is no `float` is
/// read as the nearest one, where netCDF4-python leaves it out. So is a
/// `_FillValue` or `missing_value` that rounds inside a `float`'s range but is no
/// `float`, such as 0.1 ([`narrowed_sentinel`], #2620, #2700): the
/// conventions give a sentinel the type of its variable. xarray 2026.12.0
/// casts it to the `float` and masks the stored 0.1; xarray 2026.7.0 and
/// netCDF4-python 1.7.4 and 1.7.6 masked nothing ("cannot be safely
/// cast"). Any other sentinel that is no value of the type, such as one
/// that rounds to zero or past the `float` range, is kept, and matches no
/// stored value. A container reports each such entry,
/// [`out_of_type`](Self::out_of_type) listing them.
///
/// Such an attribute stated as text on a numeric array, such as the
/// `valid_range` of `"[    0 10000]"` kerchunk writes, is read by both
/// typed rules as the numbers the text holds, when it holds as many as the
/// attribute takes and nothing else, and is not used otherwise
/// ([`TextStatedEntry`], #2719); the numbers are then read as above.
/// [`stated_as_text`](Self::stated_as_text) lists them.
///
/// [`from_nug_attributes`](Self::from_nug_attributes), a netCDF reader's
/// rule, also reads a `byte` whose valid range is one of unsigned bytes,
/// such as 0 to 255, as unsigned: the NUG lets byte bounds be "of a signed
/// integral type to specify the intended range". netCDF4-python does not
/// read them so. Only a bound stated as numbers does this: a range stated
/// as text is read as numbers of the byte's own type, signed, unless a
/// bound stated as numbers beside it makes the byte unsigned (#2784).
#[derive(Debug, Clone, PartialEq)]
pub struct CfUnpacking {
    scale: f64,
    offset: f64,
    low: Option<f64>,
    high: Option<f64>,
    fill: Fills,
    unsigned: UnsignedView,
}

/// The most sentinels a lookup compares one by one. A longer list is
/// sorted once and searched, so a crafted attribute of a million entries
/// costs a binary search per cell, not a million compares (#2789). Up to
/// this many, a scan is as fast as a search or faster, and keeps the rule
/// free of a second allocation.
pub(crate) const LINEAR_SENTINELS: usize = 8;

/// A sentinel list of more than [`LINEAR_SENTINELS`] entries, sorted for a
/// binary search (#2789). It compares as `==` does: `-0.0` is held as `0.0`,
/// which `==` takes it for and `total_cmp` does not, and a `NaN` entry,
/// which equals nothing under `==`, is left out. A caller that matches a
/// `NaN` cell with a `NaN` sentinel (#1980) tests that apart.
#[derive(Debug, Clone, Default)]
pub(crate) struct SortedSentinels(Vec<f64>);

impl SortedSentinels {
    /// The lookup of `values`, each once.
    pub(crate) fn of(values: impl IntoIterator<Item = f64>) -> Self {
        let mut held: Vec<f64> = values
            .into_iter()
            .filter(|value| !value.is_nan())
            .map(|value| value + 0.0)
            .collect();
        held.sort_unstable_by(f64::total_cmp);
        held.dedup();
        Self(held)
    }

    /// Whether `value` equals an entry under `==`: never for a `NaN`.
    #[inline]
    pub(crate) fn contains(&self, value: f64) -> bool {
        let value = value + 0.0;
        self.0
            .binary_search_by(|held| held.total_cmp(&value))
            .is_ok()
    }
}

/// Whether a value equals, under `==`, an entry of one of `lists`: never
/// for a `NaN`. Lists of more than [`LINEAR_SENTINELS`] entries together
/// are sorted once, here; shorter ones are scanned as they are, so the
/// common coordinate, with a fill or two, allocates nothing (#743, #2789).
pub(crate) fn any_of<const N: usize>(lists: [&[f64]; N]) -> impl Fn(f64) -> bool + '_ {
    let count: usize = lists.iter().map(|list| list.len()).sum();
    let sorted = (count > LINEAR_SENTINELS)
        .then(|| SortedSentinels::of(lists.iter().flat_map(|list| list.iter().copied())));
    move |value| match &sorted {
        Some(sorted) => sorted.contains(value),
        None => lists.iter().any(|list| list.contains(&value)),
    }
}

/// A rule's `_FillValue` and `missing_value` entries, as stated, with the
/// lookup [`CfUnpacking::is_fill`] makes of them, built with them, so a
/// change to one cannot miss the other.
#[derive(Clone, Default)]
struct Fills {
    /// Every entry, in order, as [`CfUnpacking::fill_values`] gives them.
    stated: Vec<f64>,
    /// `stated` sorted, when it is longer than [`LINEAR_SENTINELS`].
    /// `None` for a shorter list, which is scanned as stated.
    sorted: Option<SortedSentinels>,
    /// Whether an entry is `NaN`, so every `NaN` cell is one (#1980), for a
    /// list that is `sorted`; a scan compares `NaN` itself.
    nan: bool,
}

impl Fills {
    fn new(stated: Vec<f64>) -> Self {
        let mut fills = Self {
            stated,
            sorted: None,
            nan: false,
        };
        fills.index();
        fills
    }

    /// Build the lookup of `stated` again, after a change to it. Nothing to
    /// do for a short list, which is scanned as it is: a rule is built for
    /// each read, so the common one pays nothing here.
    fn index(&mut self) {
        if self.stated.len() > LINEAR_SENTINELS {
            self.sorted = Some(SortedSentinels::of(self.stated.iter().copied()));
            self.nan = self.stated.iter().any(|value| value.is_nan());
        } else {
            self.sorted = None;
            self.nan = false;
        }
    }

    /// Whether `packed` is an entry, a `NaN` matching a `NaN` entry.
    #[inline(always)]
    fn contains(&self, packed: f64) -> bool {
        if self.sorted.is_some() {
            self.contains_as::<true>(packed)
        } else {
            self.contains_as::<false>(packed)
        }
    }

    /// [`contains`](Self::contains), for a list that is `SORTED`, which a
    /// plane's loop asks once rather than per value. A short list is
    /// [`scanned`](Self::scanned).
    #[inline(always)]
    fn contains_as<const SORTED: bool>(&self, packed: f64) -> bool {
        match &self.sorted {
            Some(sorted) if SORTED => {
                if packed.is_nan() {
                    self.nan
                } else {
                    sorted.contains(packed)
                }
            }
            _ => self.scanned(packed),
        }
    }

    /// A short list compared one by one, as the rule compared before it held
    /// a lookup: the common rule has a fill or two, and pays for no more.
    /// No inline hint, as before, so each target inlines it as it did: the
    /// wasm build keeps it out of line, and forcing it into the plane's loop
    /// cost a Zarr read 4% more fuel (#2789).
    fn scanned(&self, packed: f64) -> bool {
        self.stated
            .iter()
            .any(|&fill| fill == packed || (fill.is_nan() && packed.is_nan()))
    }
}

/// Two lists of the same entries are one: the lookup is made of them.
impl PartialEq for Fills {
    fn eq(&self, other: &Self) -> bool {
        self.stated == other.stated
    }
}

/// The entries as stated, as the rule printed them before it held a lookup.
impl std::fmt::Debug for Fills {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.stated.fmt(f)
    }
}

/// How a packed value is read under `_Unsigned` (#2550), or as the
/// unsigned byte its valid bounds say it is (#2570): the width of the
/// signed integer whose bits are unsigned, or nothing to change.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(crate) struct UnsignedView {
    /// `2^width` for an `_Unsigned` signed integer array, `0` otherwise.
    modulus: f64,
    /// Whether the valid bounds are stated as the unsigned values, as for a
    /// byte read as unsigned by its bounds, rather than in the stored type,
    /// as under `_Unsigned`.
    bounds_unsigned: bool,
}

impl UnsignedView {
    /// The view an array of `element_type` with `attributes` is read
    /// through: unsigned when it is a signed integer and states `_Unsigned`
    /// as `true` or `True`, the two spellings netCDF4-python takes.
    pub(crate) fn of(element_type: &ElementType, attributes: &[Attribute]) -> Self {
        let width = match element_type {
            ElementType::Int(width @ (8 | 16 | 32 | 64)) => *width,
            _ => return Self::default(),
        };
        match attribute(attributes, "_Unsigned") {
            Some(AttributeValue::Text(text)) if states_unsigned(text) => Self {
                modulus: 2f64.powi(i32::from(width)),
                bounds_unsigned: false,
            },
            _ => Self::default(),
        }
    }

    /// [`of`](Self::of), and with `nug_bytes`, unsigned too for a `byte`
    /// with no `_Unsigned` attribute whose valid range is one of unsigned
    /// bytes (#2570): its low end a whole number of 0 or more, and its high
    /// end a whole number from 128 to 255.
    ///
    /// The NUG attribute conventions give each bound "the type of its
    /// variable (except that for byte data, these can be of a signed
    /// integral type to specify the intended range)", and `valid_min` 0
    /// with `valid_max` 255 as how to say "that a byte variable store only
    /// non-negative values". The range is the one a rule reads: a
    /// `valid_range` of two or more, its first two ordered, or else a
    /// `valid_min` and a `valid_max` both stated. Any other bound past a
    /// byte is no value of it, and changes nothing about how its values
    /// are read.
    ///
    /// The bounds are read as stated, before any text is read as numbers
    /// ([`text_read`]): a range stated as text, such as `"0 255"`, makes no
    /// byte unsigned (#2784). The exception is for a bound of "a signed
    /// integral type", and a text has none. When no bound stated as numbers
    /// makes the byte unsigned, the text's numbers are read as a signed
    /// byte, where 255 is no value; when one does, as a `valid_min` of 0
    /// and a `valid_max` of 255 beside it, they are read as unsigned bytes.
    pub(crate) fn of_nug(
        element_type: &ElementType,
        attributes: &[Attribute],
        nug_bytes: bool,
    ) -> Self {
        let view = Self::of(element_type, attributes);
        if !nug_bytes
            || *element_type != ElementType::Int(8)
            || attribute(attributes, "_Unsigned").is_some()
        {
            return view;
        }
        if nug_unsigned_range(attributes) {
            Self {
                modulus: 256.0,
                bounds_unsigned: true,
            }
        } else {
            view
        }
    }

    /// Whether this changes anything.
    fn is_unsigned(self) -> bool {
        self.modulus != 0.0
    }

    /// `packed` as the unsigned integer its bits are: a whole negative value
    /// of the signed range gains `2^width`, and everything else is kept as
    /// it is. In `f64`, so a 64-bit result past 2^53 is the nearest `f64`:
    /// for an output value only, never for a compare.
    #[inline]
    pub(crate) fn apply(self, packed: f64) -> f64 {
        if self.modulus != 0.0
            && packed < 0.0
            && packed >= -self.modulus / 2.0
            && packed.fract() == 0.0
        {
            packed + self.modulus
        } else {
            packed
        }
    }
}

impl UnsignedView {
    /// Whether stored value `a` is below stored value `b` once both are taken
    /// as unsigned: as signed when their signs agree, and otherwise the
    /// negative one, whose top bit is set, is the larger. Exact on the
    /// stored values themselves.
    #[inline]
    fn below(self, a: f64, b: f64) -> bool {
        if (a < 0.0) == (b < 0.0) {
            a < b
        } else {
            b < 0.0
        }
    }

    /// The stored value a `_FillValue` or `missing_value` entry stands for
    /// when it is stated as a value of the unsigned type past the signed
    /// range, such as 65535 on an `_Unsigned` `short` or 255 on a byte read
    /// as unsigned by its range: that range's two's complement, -1. `None`
    /// for every other entry, and for a view of more than 32 bits (see
    /// [`unsigned_sentinel_stored`]).
    fn stored_sentinel(self, value: f64) -> Option<f64> {
        (self.modulus != 0.0
            && self.modulus <= 4_294_967_296.0
            && value.fract() == 0.0
            && value >= self.modulus / 2.0
            && value < self.modulus)
            .then_some(value - self.modulus)
    }
}

/// Whether an `_Unsigned` attribute's text turns the unsigned view on: `true`
/// or `True`, as netCDF4-python compares it (#2550). A trailing NUL, which
/// a classic `char` attribute may be padded with, is not part of the text.
pub fn states_unsigned(text: &str) -> bool {
    matches!(text.trim_end_matches('\0'), "true" | "True")
}

/// Whether a byte's stated range, low end first, is one only of unsigned
/// bytes: whole ends, the low one from 0 to the high one, and the high one
/// from 128 to 255 (see [`UnsignedView::of_nug`]).
fn unsigned_byte_range(low: f64, high: f64) -> bool {
    low.fract() == 0.0
        && high.fract() == 0.0
        && (0.0..=high).contains(&low)
        && (128.0..=255.0).contains(&high)
}

/// Whether the range a `byte`'s rule reads is one of unsigned bytes (see
/// [`unsigned_byte_range`]), decided as [`typed_bounds`] reads the bounds: a
/// `valid_range` of two or more, its first two ordered, when it is one, or
/// when both its ends are bytes, in which case it is a signed range;
/// otherwise, with no such range or one that is not used, a `valid_min` and
/// a `valid_max` both stated.
fn nug_unsigned_range(attributes: &[Attribute]) -> bool {
    let numbers = |name: &str| attribute(attributes, name).map_or(&[][..], AttributeValue::numbers);
    nug_unsigned_byte_range(
        numbers("valid_range"),
        numbers("valid_min"),
        numbers("valid_max"),
    )
}

/// Whether a `byte` with no `_Unsigned` attribute and these bounds is read
/// as unsigned bytes by [`CfUnpacking::from_nug_attributes`] (#2570). Each
/// argument is that attribute's numbers as stated, empty when it is absent
/// or not numeric. A bound stated as text is not numeric here, even when
/// the rule reads it as numbers, so it makes no byte unsigned (#2784).
///
/// The answer comes from the range the rule reads. A `valid_range` of two
/// or more entries is read first, its first two ordered. When they are a
/// range of unsigned bytes (a whole low end of 0 or more and a whole high
/// end from 128 to 255) this is `true`, and when both are bytes it is a
/// signed range and this is `false`. Otherwise, as when either is `NaN`
/// or past a byte, the `valid_range` is not used, and this is whether a
/// `valid_min` and a `valid_max`, both stated, are such a range.
///
/// It is for a reader that compares a variable's values itself before the
/// rule runs, such as a netCDF decode masking a `_FillValue`, so that it
/// reads them as the rule does (#2596).
#[must_use]
pub fn nug_unsigned_byte_range(valid_range: &[f64], valid_min: &[f64], valid_max: &[f64]) -> bool {
    let byte = |v: f64| v.fract() == 0.0 && (-128.0..=127.0).contains(&v);
    // `min` and `max` drop a `NaN`, which would leave the other end as both.
    if let [a, b, ..] = *valid_range
        && !a.is_nan()
        && !b.is_nan()
    {
        let (low, high) = (a.min(b), a.max(b));
        if unsigned_byte_range(low, high) {
            return true;
        }
        if byte(a) && byte(b) {
            return false;
        }
    }
    match (valid_min, valid_max) {
        ([low, ..], [high, ..]) => unsigned_byte_range(*low, *high),
        _ => false,
    }
}

/// The stored values of an integer element type of 8, 16, 32 or 64 bits,
/// widened to `f64` as a stored value is, low end first. `None` for every
/// other type.
fn integer_range(element_type: &ElementType) -> Option<(f64, f64)> {
    let (low, high) = exact_integer_range(element_type)?;
    // The nearest `f64`, as a decoded 64-bit element is widened.
    Some((low as f64, high as f64))
}

/// [`integer_range`], exactly.
fn exact_integer_range(element_type: &ElementType) -> Option<(i128, i128)> {
    match *element_type {
        ElementType::Int(width @ (8 | 16 | 32 | 64)) => {
            Some((-(1 << (width - 1)), (1 << (width - 1)) - 1))
        }
        ElementType::Uint(width @ (8 | 16 | 32 | 64)) => Some((0, (1 << width) - 1)),
        _ => None,
    }
}

/// Whether a `_FillValue` or `missing_value` number stated as text, `value`
/// and the integer its text states (`whole`), is a value of `element_type`:
/// as [`holds_sentinel`], and an integer stated exactly is also checked
/// against the type's exact range, so 2^63 is no `int64` though it is the
/// `f64` the largest one widens to (#2719). A number stated as text says
/// which integer it is, where one stated as a number of another type says
/// only its `f64`.
fn holds_text_sentinel(element_type: &ElementType, value: f64, whole: Option<i128>) -> bool {
    !past_exact_range(element_type, whole) && holds_sentinel(element_type, value)
}

/// Whether `whole`, an integer stated as text, is past the exact range of
/// the 64-bit integer `element_type`, where the `f64` check
/// [`holds_sentinel`] makes can take it as in range. `false` with no
/// integer, or another type: a narrower one's `f64` check is exact, and one
/// past it may be a stored value under `_Unsigned`, 65535 on a `short`.
fn past_exact_range(element_type: &ElementType, whole: Option<i128>) -> bool {
    if !matches!(element_type, ElementType::Int(64) | ElementType::Uint(64)) {
        return false;
    }
    match (whole, exact_integer_range(element_type)) {
        (Some(whole), Some((low, high))) => !(low..=high).contains(&whole),
        _ => false,
    }
}

/// Whether a `_FillValue` or `missing_value` entry is a value of
/// `element_type` (see [`CfUnpacking::out_of_type`]).
fn holds_sentinel(element_type: &ElementType, value: f64) -> bool {
    match element_type {
        ElementType::Float(32) => value.is_nan() || f64::from(value as f32) == value,
        other => integer_range(other)
            .is_none_or(|(low, high)| value.fract() == 0.0 && (low..=high).contains(&value)),
    }
}

/// The nearest `float32` to a `_FillValue` or `missing_value` entry on a
/// `float32` array that is none, as every [`CfUnpacking`] rule reads it
/// (#2620, #2700). `None` for an entry that is a value of the type; for one
/// that rounds past the `float32` range (to infinity), such as 1e40; for one
/// so small it rounds to zero; and for a type this does not narrow.
///
/// One just past the largest `float32`, 3.4028234663852886e38, that rounds
/// to it is read as it (#2717): -3.40282346638529e38, `-FLT_MAX` printed to
/// 15 significant digits as GIS and model output often write it, is
/// `-FLT_MAX`. xarray 2026.12.0 checks the value as stated against the
/// type's range instead, so it keeps that one as a `double` and masks
/// nothing, a known difference: the conventions give the sentinel the type
/// of its variable, and the only `float` it can be is `-FLT_MAX`.
///
/// The CF conventions give a sentinel the type of its variable (Appendix A,
/// type D), and `_FillValue` "the same type as its variable" (2.5.1), so a
/// `double` 0.1 on a `float` can only be meant as the `float` 0.1. A Zarr
/// store's JSON numbers have no type of their own, and the Zarr v3 data
/// types read a float `fill_value` so too ("rounded to the nearest
/// representable value"). A netCDF attribute has a type of its own, and a
/// `double` one on a `float` is read so as well, the narrowing reported as
/// a repair. xarray 2026.12.0 reads both so (pydata/xarray#11824 casts
/// every float `_FillValue` and `missing_value` within the type's range to
/// the stored type); xarray 2026.7.0 compared it as a `double` and masked
/// nothing, and netCDF4-python 1.7.4 does not use it ("cannot be safely
/// cast").
///
/// One that rounds to zero, such as 1e-46, is kept as stated, where xarray
/// 2026.12.0 casts it to 0 and masks every stored zero. A Zarr v2
/// `fill_value` of 1e-46 is not read here: it is the value an unwritten
/// chunk holds, which is 0, so it can only mask those chunks by masking 0,
/// and the store reads it so and says so (#2663).
///
/// It is for a reader that compares a variable's values with its sentinels
/// itself before the rule runs, such as a netCDF decode masking a
/// `_FillValue`, so that it reads them as the rule does.
#[must_use]
pub fn narrowed_sentinel(element_type: &ElementType, value: f64) -> Option<f64> {
    if *element_type != ElementType::Float(32) || holds_sentinel(element_type, value) {
        return None;
    }
    let narrowed = value as f32;
    // Rounded past the range, to an infinity, it is overflow: no finite
    // `float32` is nearest it. One just past the largest that rounds to it
    // is that `float32` (#2717).
    if narrowed.is_infinite() {
        return None;
    }
    // A sentinel that rounds to zero, such as 1e-46, is not read as a zero:
    // it would mask every stored zero.
    (narrowed != 0.0 || value == 0.0).then(|| f64::from(narrowed))
}

/// The stored value a `_FillValue` or `missing_value` entry on a signed
/// integer array of `element_type` read as unsigned stands for, when the
/// entry is stated as the unsigned value rather than in the stored type:
/// 65535 on an `_Unsigned` `short` is the stored -1, and 255 on a `byte` is
/// -1 (#2550, #2596, #2718). `None` when the entry needs no such reading:
/// it is a value of the stored type, it is past the unsigned type, or it is
/// not a whole number. `None` too for any type but a signed integer, and
/// for one of more than 32 bits: a cap kept as policy, as a netCDF reader
/// has kept it since #2550 and netCDF4-python uses no such entry. Most
/// 64-bit ones are no exact `f64`, such as 2^64 - 1, though some, such as
/// 2^63, are.
///
/// Every [`CfUnpacking`] rule whose view is unsigned reads its sentinels so
/// ([`CfUnpacking::unsigned_sentinels`]). The attribute is no value of its
/// array's type, which the conventions give a sentinel, so it is a repair:
/// netCDF4-python 1.7.4 does not use such an entry ("cannot be safely
/// cast"); xarray 2026.7.0 masks a Zarr `missing_value` so stated, and
/// refuses a `_FillValue` so stated with `OverflowError`.
///
/// It is for a reader that compares a variable's values with its sentinels
/// itself before the rule runs, such as a netCDF decode masking a
/// `_FillValue`, so that it reads them as the rule does. The caller says
/// the array is read as unsigned: this does not read `_Unsigned`.
#[must_use]
pub fn unsigned_sentinel_stored(element_type: &ElementType, value: f64) -> Option<f64> {
    let ElementType::Int(width @ (8 | 16 | 32 | 64)) = *element_type else {
        return None;
    };
    UnsignedView {
        modulus: 2f64.powi(i32::from(width)),
        bounds_unsigned: false,
    }
    .stored_sentinel(value)
}

/// How a `valid_min`, `valid_max` or `valid_range` entry is read on an
/// array of `element_type` read through `view` (#2570).
#[derive(Debug, Clone, Copy, PartialEq)]
enum BoundUse {
    /// As this value, compared with a stored value: the entry itself, or
    /// for a byte read as unsigned by its bounds, the stored byte whose bits
    /// it is (255 is -1).
    As(f64),
    /// As this value, the entry narrowed to the stored `float`.
    Narrowed(f64),
    /// Not at all.
    Unused,
}

/// How a bound is read: an integer type takes a whole number in its range,
/// and a `float` a number that does not round past its range, narrowed to the nearest
/// `float` when it is not one: the NUG attribute conventions say a bound's
/// type "should match the type of its variable", so a bound is read as a
/// value of that type. Any other type takes any number.
fn bound_use(element_type: &ElementType, view: UnsignedView, value: f64) -> BoundUse {
    if view.bounds_unsigned {
        return if value.fract() == 0.0 && (0.0..=255.0).contains(&value) {
            BoundUse::As(if value > 127.0 { value - 256.0 } else { value })
        } else {
            BoundUse::Unused
        };
    }
    if let ElementType::Float(32) = element_type {
        // A finite bound that rounds to an infinity is past the range; one
        // that rounds to the largest `float32` is it, as a sentinel is
        // (#2717).
        if value.is_finite() && (value as f32).is_infinite() {
            return BoundUse::Unused;
        }
        let narrowed = f64::from(value as f32);
        return if narrowed == value || value.is_nan() {
            BoundUse::As(value)
        } else {
            BoundUse::Narrowed(narrowed)
        };
    }
    match integer_range(element_type) {
        Some((low, high)) if !(value.fract() == 0.0 && (low..=high).contains(&value)) => {
            BoundUse::Unused
        }
        _ => BoundUse::As(value),
    }
}

/// The bounds a rule on an array of `element_type` read through `view`
/// uses, low end first in stored order, and each entry that is no value of
/// the type (#2570).
///
/// A `valid_range` of two or more is read, its first two values ordered,
/// when both are used. When either is not, the range is not used at all, as
/// netCDF4-python does not use it, and `valid_min` and `valid_max` are read
/// in its place, each on its own.
fn typed_bounds(
    element_type: &ElementType,
    view: UnsignedView,
    attributes: &[Attribute],
) -> (Option<f64>, Option<f64>, Vec<OutOfTypeEntry>) {
    let numbers = |name: &str| attribute(attributes, name).map_or(&[][..], AttributeValue::numbers);
    let mut entries = Vec::new();
    let used = |name: &'static str, stated: f64, entries: &mut Vec<OutOfTypeEntry>| match bound_use(
        element_type,
        view,
        stated,
    ) {
        BoundUse::As(v) => Some(v),
        BoundUse::Narrowed(v) => {
            entries.push(OutOfTypeEntry::new(name, stated, EntryKind::Narrowed(v)));
            Some(v)
        }
        BoundUse::Unused => {
            entries.push(OutOfTypeEntry::new(name, stated, EntryKind::Unused));
            None
        }
    };
    if let [a, b, ..] = *numbers("valid_range") {
        let mut range = Vec::new();
        let (low, high) = (
            used("valid_range", a, &mut range),
            used("valid_range", b, &mut range),
        );
        if let (Some(low), Some(high)) = (low, high) {
            entries.append(&mut range);
            return (Some(low.min(high)), Some(low.max(high)), entries);
        }
        // Only an entry that is no value says why the range is not used.
        entries.extend(
            range
                .into_iter()
                .filter(|e| e.kind == EntryKind::Unused)
                .map(|e| OutOfTypeEntry {
                    kind: EntryKind::RangeUnused,
                    ..e
                }),
        );
    }
    let low = numbers("valid_min")
        .first()
        .and_then(|&v| used("valid_min", v, &mut entries));
    let high = numbers("valid_max")
        .first()
        .and_then(|&v| used("valid_max", v, &mut entries));
    (low, high, entries)
}

const CF_MISSING_DATA: crate::Reference = crate::Reference::new(
    "CF Conventions, 2.5.1 Missing data, valid and actual range of data: a _FillValue of the \
     same type as its variable",
    "CF Conventions 1.11",
    "https://cfconventions.org/Data/cf-conventions/cf-conventions-1.11/cf-conventions.html\
     #missing-data",
);

const NUG_ATTRIBUTE_CONVENTIONS: crate::Reference = crate::Reference::new(
    "NetCDF Users Guide, Appendix A: Attribute Conventions, _FillValue, missing_value, \
     valid_min, valid_max and valid_range",
    "netCDF-C 4.9.3 documentation",
    "https://docs.unidata.ucar.edu/netcdf-c/4.9.3/attribute_conventions.html",
);

/// An array's `_FillValue`, `missing_value`, `valid_min`, `valid_max` and
/// `valid_range` are values of its stored type: the conventions give the
/// `_FillValue` "the same type as its variable", and the rest the type of
/// the variable, or of its packed data.
///
/// Ignored when an entry is not (#2570), in the way [`OutOfTypeEntry`]
/// says. netCDF4-python 1.7.4 does not use such an entry either, and warns
/// that it "cannot be safely cast". An attribute stated as text on a
/// numeric array is no value of its type either: it is read as the numbers
/// it holds, when it holds as many as the attribute takes and nothing
/// else, a repair when the rule uses one of them, and ignored otherwise
/// ([`TextStatedEntry`], #2719). One stated as a value that is neither
/// numbers nor one text, such as several strings, is ignored (#2783).
pub static VALUE_OF_TYPE: crate::Rule = crate::Rule::new(
    "cf.attribute.value-of-type",
    "An array's _FillValue, missing_value, valid_min, valid_max and valid_range are values of \
     its stored type",
    &[CF_MISSING_DATA, NUG_ATTRIBUTE_CONVENTIONS],
);

/// An array's `scale_factor` and `add_offset` are numbers: the conventions
/// give each the type of the unpacked data, a `float` or a `double`.
///
/// Ignored when one is stated as anything else, text included, such as a
/// `scale_factor` of `"0.5"` or an `add_offset` of several strings (#2783):
/// then neither is used and the array is not unpacked. netCDF4-python 1.7.4
/// does no unpacking by a list of strings ("invalid scale_factor or
/// add_offset attribute, no unpacking done"), and fails to read the
/// variable by a single text. A `scale_factor` applied without the
/// `add_offset` beside it would give values in no unit
/// ([`TextStatedEntry`]). A Zarr `null` is read as no attribute stated.
pub static PACKING_TYPE: crate::Rule = crate::Rule::new(
    "cf.attribute.packing-type",
    "An array's scale_factor and add_offset are numbers of the type of its unpacked data",
    &[CF_PACKED_DATA],
);

const CF_PACKED_DATA: crate::Reference = crate::Reference::new(
    "CF Conventions, 8.1 Packed Data: scale_factor and add_offset of the type of the unpacked \
     data, float or double",
    "CF Conventions 1.11",
    "https://cfconventions.org/Data/cf-conventions/cf-conventions-1.11/cf-conventions.html\
     #packed-data",
);

const NUG_SENTINEL_CONVENTIONS: crate::Reference = crate::Reference::new(
    "NetCDF Users Guide, Appendix A: Attribute Conventions, _FillValue and missing_value",
    "netCDF-C 4.9.3 documentation",
    "https://docs.unidata.ucar.edu/netcdf-c/4.9.3/attribute_conventions.html",
);

const NUG_UNSIGNED_DATA: crate::Reference = crate::Reference::new(
    "NetCDF Users Guide, Writing NetCDF Files: Best Practices, Unsigned Data",
    "NetCDF Users Guide, current as of 2026-12-26",
    "https://docs.unidata.ucar.edu/nug/current/best_practices.html#bp_Unsigned-Data",
);

/// An array's `_FillValue` and `missing_value` are values of its own
/// type: the conventions give the `_FillValue` "the same type as the
/// variable", and a `missing_value` of packed data the packed type.
///
/// Repaired, for a signed integer array of up to 32 bits that states
/// `_Unsigned = "true"`, when an entry is past the signed range but a value
/// of the unsigned type, such as 65535 on a `short` (#2550): it is read as
/// the stored value whose bits are that unsigned value, -1, and masked
/// ([`unsigned_sentinel_stored`]). netCDF4-python 1.7.4 does not use such
/// an entry ("cannot be safely cast"). A netCDF file and a Zarr store,
/// kerchunk references included, are read so alike (#2718), each
/// reporting it as a [`UnsignedSentinelEntry`] finding.
///
/// Repaired the same way, by a netCDF reader's rule
/// ([`CfUnpacking::from_nug_attributes`]), on a `byte` with no `_Unsigned`
/// that is read as unsigned because its valid range is one of unsigned
/// bytes, such as 0 to 255 (#2570): a `_FillValue` or `missing_value` from
/// 128 to 255 is the stored byte whose bits it is, so 255 is -1 (#2596).
/// netCDF4-python 1.7.4 reads such a byte as signed and uses neither.
///
/// The id names netCDF because `_Unsigned` and the byte exception are the
/// netCDF attribute conventions, which a Zarr array follows when it states
/// them; it is the one `fieldglass-netcdf` reported it under before the
/// rule moved here.
pub static UNSIGNED_SENTINEL: crate::Rule = crate::Rule::new(
    "netcdf.attribute.unsigned-sentinel",
    "An _Unsigned variable's _FillValue and missing_value are stated in its stored type",
    &[NUG_SENTINEL_CONVENTIONS, NUG_UNSIGNED_DATA],
);

/// Every rule a CF attribute's finding can cite, from any reader.
pub static CF_RULES: &[&crate::Rule] = &[&VALUE_OF_TYPE, &PACKING_TYPE, &UNSIGNED_SENTINEL];

/// One `_FillValue` or `missing_value` entry of a signed integer array read
/// as unsigned that is stated as the unsigned value rather than in the
/// stored type, such as 65535 on an `_Unsigned` `short`, as
/// [`CfUnpacking::unsigned_sentinels`] lists it. The rule reads it as the
/// stored value it stands for ([`stored`](Self::stored), -1) and masks
/// that, and its [`finding`](Self::finding) is the [`UNSIGNED_SENTINEL`]
/// repair (#2550, #2596, #2718).
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq)]
pub struct UnsignedSentinelEntry {
    attribute: &'static str,
    stated: f64,
    stored: f64,
    /// Whether the array is read as unsigned by its valid range, a byte's
    /// (#2570), rather than by `_Unsigned`.
    by_range: bool,
}

impl UnsignedSentinelEntry {
    /// The attribute's name: `_FillValue` or `missing_value`.
    #[must_use]
    pub fn attribute(&self) -> &'static str {
        self.attribute
    }

    /// The entry as stated: 65535.
    #[must_use]
    pub fn stated(&self) -> f64 {
        self.stated
    }

    /// The stored value it is read as: -1.
    #[must_use]
    pub fn stored(&self) -> f64 {
        self.stored
    }

    /// The [`UNSIGNED_SENTINEL`] finding, a repair, located at `variable`,
    /// with the attribute as its object, naming the stored type as
    /// `type_name` (`short`, `int16`). An empty `variable`, such as a Zarr
    /// array at a store's root, which has no name there, is at no variable.
    /// Its `found` is the entry as stated, and its `used` the stored value.
    #[must_use]
    pub fn finding(&self, variable: &str, type_name: &str) -> crate::Finding {
        let named = if variable.is_empty() {
            "array".to_string()
        } else {
            quoted(variable)
        };
        let on = if self.by_range {
            format!("the {type_name} {named}, read as unsigned by its valid range,")
        } else {
            format!("the _Unsigned {type_name} {named},")
        };
        let (stated, stored) = (self.stated, self.stored);
        crate::Finding::new(
            &UNSIGNED_SENTINEL,
            crate::ReaderAction::Repaired,
            if variable.is_empty() {
                crate::FieldglassErrorLocation::default()
            } else {
                crate::FieldglassErrorLocation::variable(variable.to_string())
            },
            format!(
                "{attribute} {stated} is stated as an unsigned value on {on} which is no value of \
                 its stored type; read as the stored value {stored}",
                attribute = self.attribute,
            ),
        )
        .with_found(format!("{stated}"))
        .with_expected(format!("a value of {type_name}"))
        .with_used(format!("{stored}"))
        .with_object(format!("attribute {}", quoted(self.attribute)))
    }
}

/// One `_FillValue`, `missing_value`, `valid_min`, `valid_max` or
/// `valid_range` entry that is no value of its array's stored type, as
/// [`CfUnpacking::out_of_type`] lists it (#2570).
///
/// Such a bound outside the type is not used by
/// [`CfUnpacking::from_typed_attributes`]: a `valid_max` of 32768 on a
/// `short` bounds nothing, and a `valid_min` of 40000 or 0.5 masks nothing.
/// A `valid_range` with such an entry is not used at all, and `valid_min`
/// and `valid_max` are read in its place. A bound that rounds inside a `float`'s range
/// but is no `float`, such as a `double` 1.1, is read as the nearest
/// `float` ([`read_as`](Self::read_as)), as a value of the variable's
/// type, which the NUG says a bound's type "should match": the stored 1.1
/// is then inside a `valid_max` of 1.1. A `_FillValue` or `missing_value`
/// that rounds inside a `float`'s range but is no `float`, such as 0.1, is read so by
/// both rules too (#2620, #2700). Any other such
/// sentinel is kept, as stated, but no stored value equals it, so it masks
/// none: a container that puts it in for a value it never stored, such as a
/// Zarr v2 `fill_value` read for an absent chunk, still has that value
/// masked. Each is reported as a [`VALUE_OF_TYPE`] finding.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq)]
pub struct OutOfTypeEntry {
    attribute: &'static str,
    stated: f64,
    /// The integer the entry states, when it states one more exactly than
    /// `stated` holds it: a sentinel written as text, or one a container
    /// states exactly ([`ExactSentinels`], #2772). What a finding shows.
    whole: Option<i128>,
    kind: EntryKind,
}

/// What a rule does with an [`OutOfTypeEntry`].
#[derive(Debug, Clone, Copy, PartialEq)]
enum EntryKind {
    /// Not used: a bound, or a sentinel, which matches no stored value.
    Unused,
    /// A `valid_range` end that is no value, so the range is not used.
    RangeUnused,
    /// A bound read as this value, the nearest of the stored type.
    Narrowed(f64),
}

impl OutOfTypeEntry {
    fn new(attribute: &'static str, stated: f64, kind: EntryKind) -> Self {
        Self {
            attribute,
            stated,
            whole: None,
            kind,
        }
    }

    /// This, showing `whole`, the integer its text states, in place of its
    /// `f64` (#2772).
    fn stating(mut self, whole: Option<i128>) -> Self {
        self.whole = whole;
        self
    }

    /// The value the rule reads in place of the entry, for a bound or a
    /// sentinel narrowed to the stored `float`; `None` for an entry that is
    /// not used.
    #[must_use]
    pub fn read_as(&self) -> Option<f64> {
        match self.kind {
            EntryKind::Narrowed(v) => Some(v),
            EntryKind::Unused | EntryKind::RangeUnused => None,
        }
    }

    /// The attribute's name: `_FillValue`, `missing_value`, `valid_min`,
    /// `valid_max` or `valid_range`.
    #[must_use]
    pub fn attribute(&self) -> &'static str {
        self.attribute
    }

    /// The entry as stated.
    #[must_use]
    pub fn stated(&self) -> f64 {
        self.stated
    }

    /// Whether it is a sentinel, a `_FillValue` or `missing_value` entry,
    /// rather than a bound.
    #[must_use]
    pub fn is_sentinel(&self) -> bool {
        matches!(self.attribute, "_FillValue" | "missing_value")
    }

    /// The [`VALUE_OF_TYPE`] finding, located at `variable`, with the
    /// attribute as its object, naming the stored type as `type_name`
    /// (`short`, `int16`). An empty `variable`, such as a Zarr array at a
    /// store's root, which has no name there, is at no variable. `in_place`
    /// is the value a container masks in place of a sentinel it does not
    /// use, as the container writes it, such as netCDF's default fill for a
    /// `_FillValue` that is no value of its variable's type, which the
    /// finding gives as its `used`. A bound or a sentinel read as the
    /// nearest `float` is a repair, whose `used` is that value; any other
    /// entry is ignored.
    #[must_use]
    pub fn finding(
        &self,
        variable: &str,
        type_name: &str,
        in_place: Option<&str>,
    ) -> crate::Finding {
        // An integer stated exactly is shown as stated, not as the `f64` it
        // rounds to: 9223372036854775808, not 9.223372036854776e18 (#2772).
        let stated = self
            .whole
            .map_or_else(|| shown_number(self.stated), |whole| whole.to_string());
        let what = match self.kind {
            EntryKind::Narrowed(v) => format!("; it is read as the nearest {type_name}, {v:?}"),
            EntryKind::RangeUnused => ", so the range is not used".to_string(),
            EntryKind::Unused if self.is_sentinel() => {
                ", so no stored value matches it".to_string()
            }
            EntryKind::Unused => ", so it is not used".to_string(),
        };
        let named = if variable.is_empty() {
            " array".to_string()
        } else {
            format!(" {}", quoted(variable))
        };
        let mut message = format!(
            "{attribute} {stated} on the {type_name}{named} is no value of its type{what}",
            attribute = self.attribute,
        );
        if let (Some(fill), false) = (in_place, matches!(self.kind, EntryKind::Narrowed(_))) {
            let _ = write!(message, "; its default fill {fill} is masked in its place");
        }
        let action = match self.kind {
            EntryKind::Narrowed(_) => crate::ReaderAction::Repaired,
            EntryKind::Unused | EntryKind::RangeUnused => crate::ReaderAction::Ignored,
        };
        let finding = crate::Finding::new(
            &VALUE_OF_TYPE,
            action,
            if variable.is_empty() {
                crate::FieldglassErrorLocation::default()
            } else {
                crate::FieldglassErrorLocation::variable(variable.to_string())
            },
            message,
        )
        .with_found(stated)
        .with_expected(format!("a value of {type_name}"))
        .with_object(format!("attribute {}", quoted(self.attribute)));
        match (self.kind, in_place) {
            (EntryKind::Narrowed(v), _) => finding.with_used(format!("{v:?}")),
            (_, Some(fill)) => finding.with_used(fill),
            (_, None) => finding,
        }
    }
}

/// The `_FillValue` and `missing_value` entries of a 64-bit integer array,
/// as the stored integers they state, for a container that compares them
/// with its stored values exactly ([`CfUnpacking::exact_sentinels`],
/// #2772).
///
/// Widened to `f64`, two integers past 2^53 can be one number: `i64::MAX`
/// and the value below it both read as 2^63. A rule compares in `f64`, so
/// a sentinel of `i64::MAX` also masks its neighbor. A container that
/// reads its 64-bit stored values as integers compares each with these
/// before it widens it, masks those that match, and applies the rule
/// without its sentinels ([`CfUnpacking::without_sentinels`]).
///
/// The entries are kept in order, so a compare is a binary search.
#[non_exhaustive]
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ExactSentinels {
    /// Each entry, a value of the type, ascending and without repeats.
    values: Vec<i128>,
    /// Whether the type is signed, so a stored value's bits are an `i64`.
    signed: bool,
    /// The entries whose integer is past the type, though their `f64` is
    /// in its range, which no other list names.
    past: Vec<OutOfTypeEntry>,
}

impl ExactSentinels {
    /// Whether there is no entry to compare with: the array is no 64-bit
    /// integer, or states no sentinel that is a value of its type.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    /// Whether a stored value, given as its two's-complement bits, is one
    /// of the entries: an `int64`'s `i64` bits, or a `uint64`'s value.
    #[must_use]
    pub fn contains_bits(&self, bits: u64) -> bool {
        self.contains(if self.signed {
            i128::from(bits as i64)
        } else {
            i128::from(bits)
        })
    }

    /// Whether the integer `whole` is one of the entries. `false` for one
    /// that is no value of the type.
    #[must_use]
    pub fn contains(&self, whole: i128) -> bool {
        self.values.binary_search(&whole).is_ok()
    }

    /// The entries, as the integers they are, ascending, each once.
    pub fn integers(&self) -> impl Iterator<Item = i128> + '_ {
        self.values.iter().copied()
    }

    /// Each entry whose integer is past the type's range though the `f64`
    /// it is held as is inside it, such as a numeric `missing_value` of
    /// 9223372036854775808 on an `int64`, which is held as 2^63: no stored
    /// value is it, so it masks nothing. [`CfUnpacking::out_of_type`] reads
    /// only the `f64`, so it does not list these; a container lists them
    /// beside its entries. One stated as text as an integer is listed there
    /// already, and is not here.
    #[must_use]
    pub fn out_of_type(&self) -> &[OutOfTypeEntry] {
        &self.past
    }
}

/// The CF attributes whose values are numbers of the array's stored type.
const CF_NUMERIC_ATTRIBUTES: [&str; 5] = [
    "_FillValue",
    "missing_value",
    "valid_range",
    "valid_min",
    "valid_max",
];

/// The CF attributes that unpack an array's values, each one number.
const CF_PACKING_ATTRIBUTES: [&str; 2] = ["scale_factor", "add_offset"];

/// The text or rendering of a `scale_factor` or `add_offset` stated as no
/// number, which no rule unpacks by (#2783): text, or a value no reader
/// interprets, such as several strings or an empty list. `None` for
/// numbers, and for a JSON `null`, which is read as absent ([`is_null`]).
fn unusable_packing(value: &AttributeValue) -> Option<&str> {
    match value {
        _ if is_null(value) => None,
        AttributeValue::Text(text) | AttributeValue::Opaque(text) => Some(text),
        AttributeValue::Numbers(_) => None,
    }
}

/// Whether `value` is a Zarr attribute's JSON `null`, which the CF rule
/// reads as an attribute that is not stated (#2783): zarr-python writes
/// `null` for an attribute set to `None`, and xarray reads such a
/// `scale_factor` or `add_offset` as absent. A Zarr reader keeps it as the
/// opaque rendering `null`, the store's own JSON; a NetCDF reader's opaque
/// value is a list of quoted strings, so never that.
fn is_null(value: &AttributeValue) -> bool {
    matches!(value, AttributeValue::Opaque(rendering) if rendering == "null")
}

/// One `_FillValue`, `missing_value`, `valid_min`, `valid_max` or
/// `valid_range` stated on a numeric array as text (#2719) or as another
/// value that is no numbers, such as several strings (#2783), or one
/// `scale_factor` or `add_offset` stated as anything but numbers (#2783),
/// as [`CfUnpacking::stated_as_text`] lists it.
///
/// The conventions give each of the five the type of its array, or of its
/// packed data, so text is no value of it. kerchunk 0.2.10's `NetCDF3ToZarr`
/// writes each numeric attribute it keeps but `scale_factor` and
/// `add_offset` as the text numpy prints, so a `short` `valid_range` of 0
/// and 10000 arrives in a reference as `"[    0 10000]"`.
///
/// A text that holds numbers and nothing else, as many as the attribute
/// takes, is read as those numbers by the rules
/// [`CfUnpacking::from_typed_attributes`] and
/// [`CfUnpacking::from_nug_attributes`] build: two for `valid_range`, one
/// for `valid_min`, `valid_max` and `_FillValue`, and one or more for
/// `missing_value`. The rule then reads them as it reads any stated
/// number ([`OutOfTypeEntry`]). When it uses at least one of them, the
/// entry is a repair. When it uses none, because the text holds no number,
/// holds another count, or holds no value of the type, the entry is
/// ignored, and says why; a number of such a text that is no value of the
/// type is then no [`OutOfTypeEntry`] of its own. netCDF4-python 1.7.4
/// uses no such text ("cannot be safely cast"), and xarray 2026.7.0 masks
/// nothing by a text `missing_value` and applies no valid range at all.
///
/// One of the five stated as a value that is neither numbers nor one text,
/// such as a netCDF-4 `missing_value` of several `NC_STRING`s or a Zarr
/// attribute that is a list of strings, is not used, and the entry is
/// ignored under [`VALUE_OF_TYPE`]. netCDF4-python 1.7.4 does not use one
/// either, and warns that it "cannot be safely cast".
///
/// A `scale_factor` or `add_offset` stated as text or as any other value
/// that is no numbers is not used, and neither is the other of the pair:
/// the rule unpacks nothing, and the entry is ignored under
/// [`PACKING_TYPE`]. netCDF4-python 1.7.4 does no unpacking by a pair that
/// holds a list of strings ("invalid scale_factor or add_offset attribute,
/// no unpacking done"), and fails on a read by one of one string. A text
/// that holds one number, such as `"0.5"`, is not read as it either.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq)]
pub struct TextStatedEntry {
    attribute: &'static str,
    text: String,
    kind: TextKind,
}

/// What a rule does with a [`TextStatedEntry`].
#[derive(Debug, Clone, PartialEq)]
enum TextKind {
    /// Read as these numbers, at least one of which the rule uses.
    Read(Vec<f64>),
    /// Not used: the text holds something other than numbers.
    NoNumbers,
    /// Not used: the text holds this many numbers, which the attribute
    /// does not take.
    Count(usize),
    /// Not used: the text holds these numbers, and those of the second are
    /// no value of the type, so the rule uses none.
    NoValue(Vec<f64>, Vec<f64>),
    /// Not used: a sentinel or bound stated as neither numbers nor one text,
    /// such as several strings (#2783). Its text is the container's
    /// rendering.
    NonText(Stated),
    /// Not used, and the array not unpacked: a `scale_factor` or
    /// `add_offset` stated as no number (#2783).
    UnusablePacking(Stated),
}

/// How a value that is no number was stated, for a message.
#[derive(Debug, Clone, PartialEq)]
enum Stated {
    /// As one text.
    Text,
    /// As these strings, decoded from the container's rendering.
    Strings(Vec<String>),
    /// As another value, whose rendering is the entry's text: a Zarr
    /// attribute's JSON.
    Other,
}

impl Stated {
    /// How `value`, which is no numbers, was stated.
    fn of(value: &AttributeValue) -> Self {
        match value {
            AttributeValue::Opaque(rendering) => {
                listed_strings(rendering).map_or(Self::Other, Self::Strings)
            }
            _ => Self::Text,
        }
    }

    /// The value in words, as a message puts it after "stated as", with the
    /// comma that closes a list: the text `"0.5"`, several strings, `"1"`
    /// and `"2"`, or the JSON value `true`.
    fn shown(&self, text: &str) -> String {
        /// The most strings a message names.
        const NAMED: usize = 8;
        match self {
            Self::Text => format!("the text {}", quoted(text)),
            Self::Other => format!("the JSON value {}", crate::error::bare_rendering(text)),
            Self::Strings(strings) => {
                let named: Vec<String> = strings.iter().take(NAMED).map(|s| quoted(s)).collect();
                let more = strings.len() - named.len();
                match (&named[..], more) {
                    ([one], 0) => format!("a list of one string, {one},"),
                    ([init @ .., last], 0) => {
                        format!("several strings, {} and {last},", init.join(", "))
                    }
                    _ => format!(
                        "{} strings, {} and {more} more,",
                        strings.len(),
                        named.join(", ")
                    ),
                }
            }
        }
    }
}

/// The strings an [`AttributeValue::Opaque`] rendering lists, decoded, or
/// `None` when it is no list of one or more strings. A NetCDF reader writes
/// several strings as `ncdump` does, `"a", "b"`, and a Zarr reader a list
/// of them as its JSON, `["a","b"]`. Both escape a string's own `"` and `\`
/// with a backslash, and a control character as `\n` and the like: `ncdump`
/// writes any other as three octal digits, and JSON as `\u` and four hex
/// digits. An escape for a UTF-16 surrogate is not decoded, and such a list
/// is shown as its JSON.
fn listed_strings(rendering: &str) -> Option<Vec<String>> {
    let text = rendering.trim();
    let inner = match text.strip_prefix('[') {
        Some(rest) => rest.strip_suffix(']')?,
        None => text,
    };
    let mut chars = inner.chars().peekable();
    let mut out = Vec::new();
    loop {
        while chars.next_if(|c| c.is_whitespace()).is_some() {}
        if chars.next()? != '"' {
            return None;
        }
        let mut string = String::new();
        loop {
            let c = match chars.next()? {
                '"' => break,
                '\\' => match chars.next()? {
                    'b' => '\u{8}',
                    'f' => '\u{c}',
                    'n' => '\n',
                    'r' => '\r',
                    't' => '\t',
                    'v' => '\u{b}',
                    c @ ('\\' | '\'' | '"' | '/') => c,
                    'u' => {
                        let hex: String = (0..4).map(|_| chars.next()).collect::<Option<_>>()?;
                        char::from_u32(u32::from_str_radix(&hex, 16).ok()?)?
                    }
                    first @ '0'..='7' => {
                        let mut byte = first.to_digit(8)?;
                        for _ in 0..2 {
                            byte = byte * 8 + chars.next()?.to_digit(8)?;
                        }
                        char::from_u32(byte)?
                    }
                    _ => return None,
                },
                c => c,
            };
            string.push(c);
        }
        out.push(string);
        while chars.next_if(|c| c.is_whitespace()).is_some() {}
        match chars.next() {
            None => return Some(out),
            Some(',') => {}
            Some(_) => return None,
        }
    }
}

impl TextStatedEntry {
    /// The attribute's name: `_FillValue`, `missing_value`, `valid_min`,
    /// `valid_max`, `valid_range`, `scale_factor` or `add_offset`.
    #[must_use]
    pub fn attribute(&self) -> &'static str {
        self.attribute
    }

    /// The rule the entry's finding cites: [`PACKING_TYPE`] for a
    /// `scale_factor` or `add_offset`, and [`VALUE_OF_TYPE`] otherwise.
    #[must_use]
    pub fn rule(&self) -> &'static crate::Rule {
        match self.kind {
            TextKind::UnusablePacking(_) => &PACKING_TYPE,
            _ => &VALUE_OF_TYPE,
        }
    }

    /// The text as stated, or for a value that is no text, such as several
    /// strings, the container's rendering of it (#2783).
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    /// The numbers the rule reads the text as, in their order, when it uses
    /// at least one of them; `None` when the text is not used.
    #[must_use]
    pub fn read_as(&self) -> Option<&[f64]> {
        match &self.kind {
            TextKind::Read(numbers) => Some(numbers),
            _ => None,
        }
    }

    /// The finding of the entry's [`rule`](Self::rule), located at
    /// `variable`, with the attribute as its object, naming the stored type
    /// as `type_name` (`short`, `int16`). An empty `variable`, such as a
    /// Zarr array at a store's root, which has no name there, is at no
    /// variable. Its `found` is the text, or the container's rendering of a
    /// value that is no text with only its control and invisible characters
    /// escaped, and its `expected` is numbers of the type, or a number for
    /// a `scale_factor` or `add_offset`. A text read as numbers is a repair,
    /// whose `used` is those numbers; any other is ignored, and its message
    /// says why: for a `scale_factor` or `add_offset`, that the array is
    /// not unpacked.
    /// `in_place` is the value a container masks in place of a sentinel it
    /// does not use, as the container writes it, such as netCDF's default
    /// fill for a `_FillValue` that holds no value of its variable's type,
    /// which an ignored finding gives as its `used`; a repair does not name
    /// it.
    #[must_use]
    pub fn finding(
        &self,
        variable: &str,
        type_name: &str,
        in_place: Option<&str>,
    ) -> crate::Finding {
        let named = if variable.is_empty() {
            " array".to_string()
        } else {
            format!(" {}", quoted(variable))
        };
        // The numbers the text holds, each shown as stated when it is an
        // integer, so one past 2^53 is not shown as the `f64` it rounds to:
        // all of them by position, and some of them by the value they read as.
        let stated = stated_numbers(&self.text).unwrap_or_default();
        let shown = |numbers: &[f64]| {
            let whole = |i: usize| {
                if numbers.len() == stated.len() {
                    stated[i].1
                } else {
                    let read = numbers[i].to_bits();
                    stated.iter().find(|(v, _)| v.to_bits() == read)?.1
                }
            };
            numbers
                .iter()
                .enumerate()
                .map(|(i, &v)| whole(i).map_or_else(|| shown_number(v), |w| w.to_string()))
                .collect::<Vec<_>>()
                .join(", ")
        };
        let attribute = self.attribute;
        let what = match &self.kind {
            TextKind::Read(numbers) => {
                format!("; it is read as the numbers it holds, {}", shown(numbers))
            }
            TextKind::NoNumbers => ", and holds no numbers alone, so it is not used".to_string(),
            TextKind::Count(held) => format!(
                ", and holds {held} numbers, where {attribute} takes {}, so it is not used",
                takes_shown(attribute)
            ),
            TextKind::NoValue(held, unused) => format!(
                ", and holds {}, where {} is no value of its type, so it is not used",
                shown(held),
                shown(unused)
            ),
            TextKind::NonText(_) | TextKind::UnusablePacking(_) => String::new(),
        };
        let mut message = match &self.kind {
            TextKind::NonText(stated) => format!(
                "{attribute} is stated as {} on the {type_name}{named}, not as numbers of its \
                 type, so it is not used",
                stated.shown(&self.text)
            ),
            TextKind::UnusablePacking(stated) => format!(
                "{attribute} is stated as {} on the {type_name}{named}, not as a number, so the \
                 variable is not unpacked",
                stated.shown(&self.text)
            ),
            _ => format!(
                "{attribute} is stated as the text {text} on the {type_name}{named}, not as \
                 numbers of its type{what}",
                text = quoted(&self.text),
            ),
        };
        let read = self.read_as().map(shown);
        let in_place = in_place.filter(|_| read.is_none());
        if let Some(fill) = in_place {
            let _ = write!(message, "; its default fill {fill} is masked in its place");
        }
        let found = match &self.kind {
            TextKind::NonText(stated) | TextKind::UnusablePacking(stated)
                if *stated != Stated::Text =>
            {
                crate::error::bare_rendering(&self.text)
            }
            _ => crate::error::bare_text(&self.text),
        };
        let finding = crate::Finding::new(
            self.rule(),
            if read.is_some() {
                crate::ReaderAction::Repaired
            } else {
                crate::ReaderAction::Ignored
            },
            if variable.is_empty() {
                crate::FieldglassErrorLocation::default()
            } else {
                crate::FieldglassErrorLocation::variable(variable.to_string())
            },
            message,
        )
        .with_found(found)
        .with_expected(if matches!(self.kind, TextKind::UnusablePacking(_)) {
            "a number".to_string()
        } else {
            format!("numbers of {type_name}")
        })
        .with_object(format!("attribute {}", quoted(self.attribute)));
        match (read, in_place) {
            (Some(numbers), _) => finding.with_used(numbers),
            (None, Some(fill)) => finding.with_used(fill),
            (None, None) => finding,
        }
    }
}

/// How many numbers a CF numeric attribute takes: the least, and the most
/// when there is one. A `_FillValue` is one value, as the conventions give
/// it; a `missing_value` may be several.
fn takes(attribute: &str) -> (usize, Option<usize>) {
    match attribute {
        "valid_range" => (2, Some(2)),
        "missing_value" => (1, None),
        _ => (1, Some(1)),
    }
}

/// [`takes`], in words.
fn takes_shown(attribute: &str) -> String {
    match takes(attribute) {
        (least, Some(most)) if least == most => least.to_string(),
        (least, _) => format!("{least} or more"),
    }
}

/// The numbers `text` holds and nothing else, or `None`: numbers split by
/// white space or commas, the whole in one pair of square brackets or
/// none, as numpy prints an array (`[    0 10000]`, `[0.  1.5]`) or a
/// scalar (`-9999`, `1e+20`, `nan`). `None` for a text holding no number.
/// Each is the `f64` it reads as, with the integer it states when it is
/// written as one, which an `f64` may not hold (`9007199254740993`).
fn stated_numbers(text: &str) -> Option<Vec<(f64, Option<i128>)>> {
    let text = text.trim();
    // A lone bracket is left in a number, which then does not parse.
    let inner = text
        .strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
        .unwrap_or(text);
    let numbers = inner
        .split(|c: char| c.is_whitespace() || c == ',')
        .filter(|token| !token.is_empty())
        .map(|token| Some((token.parse::<f64>().ok()?, token.parse::<i128>().ok())))
        .collect::<Option<Vec<_>>>()?;
    (!numbers.is_empty()).then_some(numbers)
}

/// [`stated_numbers`], as the `f64`s they read as.
fn numbers_in_text(text: &str) -> Option<Vec<f64>> {
    Some(stated_numbers(text)?.into_iter().map(|(v, _)| v).collect())
}

/// What a text stated as `attribute` is read as: its numbers, when it holds
/// numbers alone, as many as the attribute takes; otherwise why not.
fn read_text(attribute: &str, text: &str) -> Result<Vec<f64>, TextKind> {
    let numbers = numbers_in_text(text).ok_or(TextKind::NoNumbers)?;
    let (least, most) = takes(attribute);
    if numbers.len() < least || most.is_some_and(|most| numbers.len() > most) {
        return Err(TextKind::Count(numbers.len()));
    }
    Ok(numbers)
}

/// Not advertised API: shared with `fieldglass-netcdf`, whose decode masks
/// a sentinel as the CF rule reads it.
///
/// The numbers a `_FillValue`, `missing_value`, `valid_range`, `valid_min`
/// or `valid_max` stated as `text` on a numeric array is read as
/// ([`TextStatedEntry`], #2719), or `None` when it is not read: it holds
/// something other than numbers, or a count the attribute does not take,
/// or `attribute` is none of the five. Each number comes with the integer
/// its text states, when it is written as one: `9007199254740993` is that
/// integer, which no `f64` holds.
#[doc(hidden)]
#[must_use]
pub fn cf_text_numbers(attribute: &str, text: &str) -> Option<Vec<(f64, Option<i128>)>> {
    if !CF_NUMERIC_ATTRIBUTES.contains(&attribute) {
        return None;
    }
    read_text(attribute, text).ok()?;
    stated_numbers(text)
}

/// Whether an array of `element_type` holds numbers, so its CF numeric
/// attributes are numbers of its type.
fn is_numeric(element_type: &ElementType) -> bool {
    matches!(
        element_type,
        ElementType::Int(_) | ElementType::Uint(_) | ElementType::Float(_)
    )
}

/// `attributes`, with each CF numeric attribute stated as text on a numeric
/// array read as the numbers it holds, when it holds as many as the
/// attribute takes ([`TextStatedEntry`], #2719). Borrowed, so allocating
/// nothing, when there is none to read.
pub(crate) fn text_read<'a>(
    element_type: &ElementType,
    attributes: &'a [Attribute],
) -> std::borrow::Cow<'a, [Attribute]> {
    // A text sentinel whose integer is past the type's exact range, such as
    // 2^63 on an `int64`, is no value of it, and the rule does not use it
    // (`holds_text_sentinel`), as the netCDF decode does not.
    let sentinel = |name: &str| name == "_FillValue" || name == "missing_value";
    let read = |a: &Attribute| match &a.value {
        AttributeValue::Text(text) => cf_text_numbers(&a.name, text).map(|numbers| {
            numbers
                .into_iter()
                .filter(|&(_, whole)| !sentinel(&a.name) || !past_exact_range(element_type, whole))
                .map(|(v, _)| v)
                .collect::<Vec<_>>()
        }),
        _ => None,
    };
    if !is_numeric(element_type) || !attributes.iter().any(|a| read(a).is_some()) {
        return std::borrow::Cow::Borrowed(attributes);
    }
    std::borrow::Cow::Owned(
        attributes
            .iter()
            .map(|a| match read(a) {
                Some(numbers) => Attribute::numbers(a.name.clone(), numbers),
                None => a.clone(),
            })
            .collect(),
    )
}

/// A stated number as a finding shows it: a whole number of up to 16
/// digits as an integer (`40000`), and anything else as Rust's shortest
/// round-trip spelling (`0.5`, `1e-46`, `NaN`).
fn shown_number(value: f64) -> String {
    if value.fract() == 0.0 && value.abs() < 1e16 {
        format!("{value}")
    } else {
        format!("{value:?}")
    }
}

impl CfUnpacking {
    /// Read the rule out of an array's attributes, with no `_Unsigned`
    /// view: without the element type the stored width is not known.
    /// [`from_typed_attributes`](Self::from_typed_attributes) reads it.
    ///
    /// When `scale_factor` or `add_offset` is stated as anything but
    /// numbers, text included, neither is used, and the rule unpacks
    /// nothing (#2783): netCDF4-python does no unpacking by a list of
    /// strings, and fails to read the variable by a single text. A Zarr
    /// `null` for either is read as absent. A `null` `_FillValue`,
    /// `missing_value` or bound is absent too.
    pub fn from_attributes(attributes: &[Attribute]) -> Self {
        // A pair with one of the two stated as no number unpacks nothing:
        // scaled but not offset, a value is in no unit (#2783).
        let packing = |name| attribute(attributes, name);
        let unpacks = CF_PACKING_ATTRIBUTES
            .into_iter()
            .all(|name| packing(name).and_then(unusable_packing).is_none());
        let number = |name| packing(name).and_then(AttributeValue::number);
        let (scale, offset) = if unpacks {
            (
                number("scale_factor").unwrap_or(1.0),
                number("add_offset").unwrap_or(0.0),
            )
        } else {
            (1.0, 0.0)
        };

        // `valid_range` is a pair and wins over the separate bounds, which is
        // what the conventions say and what the reference readers do. Its two
        // values are ordered rather than assumed, because a file may state them
        // either way round.
        let (low, high) = match attribute(attributes, "valid_range").map(AttributeValue::numbers) {
            Some([a, b, ..]) => (Some(a.min(*b)), Some(a.max(*b))),
            _ => (
                attribute(attributes, "valid_min").and_then(AttributeValue::number),
                attribute(attributes, "valid_max").and_then(AttributeValue::number),
            ),
        };

        // **Every** value of a multi-valued sentinel, not just the first. A
        // container may declare several, and honoring one of them leaves the
        // others in the field as ordinary numbers.
        let mut fill = Vec::new();
        for name in ["_FillValue", "missing_value"] {
            if let Some(value) = attribute(attributes, name) {
                fill.extend_from_slice(value.numbers());
            }
        }

        Self {
            scale,
            offset,
            low,
            high,
            fill: Fills::new(fill),
            unsigned: UnsignedView::default(),
        }
    }

    /// Read the rule out of the attributes of an array of `element_type`:
    /// [`from_attributes`](Self::from_attributes), with its bounds read in
    /// the stored type (see the type's section on an entry that is no value
    /// of the type, sentinels on a `float` included), and for a signed
    /// integer array that states
    /// `_Unsigned = "true"`, the unsigned view of its values and of its
    /// sentinels and bounds (see the type's section on `_Unsigned`). On a
    /// numeric array, a sentinel or bound stated as text that holds as many
    /// numbers as it takes, and nothing else, is read as those numbers
    /// ([`TextStatedEntry`], #2719).
    pub fn from_typed_attributes(element_type: &ElementType, attributes: &[Attribute]) -> Self {
        Self::typed(element_type, attributes, false)
    }

    /// [`from_typed_attributes`](Self::from_typed_attributes), with the NUG's
    /// exception for byte data (#2570): a `byte` with no `_Unsigned` whose
    /// valid range has a low end of 0 or more and a high end from 128 to
    /// 255, such as the 0 to 255 GDAL's netCDF driver writes, is read as
    /// unsigned bytes, as under `_Unsigned`, with that range in unsigned
    /// values. A netCDF reader's rule: the NUG allows such a byte's bounds
    /// "of a signed integral type to specify the intended range", which a
    /// netCDF attribute's own type can be. netCDF4-python 1.7.4 does not
    /// read them so; it ignores such a bound as one it cannot cast.
    ///
    /// The unsigned reading comes from bounds stated as numbers only. A
    /// `valid_range`, `valid_min` or `valid_max` stated as text, such as
    /// `valid_range = "0 255"`, has no integral type for the exception to
    /// apply to, so it does not make the byte unsigned (#2784), and its
    /// numbers are read as the `byte` they are stated on (#2719). When no
    /// bound stated as numbers makes the byte unsigned either, the bytes
    /// stay signed and 255 is no value of the type: that range is not
    /// used, nor a `_FillValue` or `missing_value` of 255, and each is
    /// listed as not used
    /// ([`stated_as_text_nug`](Self::stated_as_text_nug) for a text,
    /// [`out_of_type_nug`](Self::out_of_type_nug) for a number). When one
    /// does, such as a `valid_min` of 0 and a `valid_max` of 255 stated as
    /// `short`s beside that text range, the bytes read as unsigned, and the
    /// text range is read in unsigned bytes and used. netCDF-C
    /// does not read a text attribute as numbers at all ("Attempt to
    /// convert between text & numbers"), and netCDF4-python uses no such
    /// bound.
    #[must_use]
    pub fn from_nug_attributes(element_type: &ElementType, attributes: &[Attribute]) -> Self {
        Self::typed(element_type, attributes, true)
    }

    /// [`from_nug_attributes`](Self::from_nug_attributes) for a container
    /// whose [attributes are typed](ArraySource::attributes_are_typed), and
    /// [`from_typed_attributes`](Self::from_typed_attributes) otherwise.
    #[must_use]
    pub fn for_container(
        source: &dyn ArraySource,
        element_type: &ElementType,
        attributes: &[Attribute],
    ) -> Self {
        Self::typed(element_type, attributes, source.attributes_are_typed())
    }

    /// `nug` is a netCDF reader's rule: its attributes have types of their
    /// own, and the NUG's byte exception holds.
    fn typed(element_type: &ElementType, attributes: &[Attribute], nug: bool) -> Self {
        // The view is read off the attributes as stated: a netCDF decode
        // reads a byte's unsigned range from its typed bounds alone, so a
        // range stated as text makes no byte unsigned (#2719).
        let view = UnsignedView::of_nug(element_type, attributes, nug);
        let attributes = &*text_read(element_type, attributes);
        let mut rule = Self::from_attributes(attributes);
        // A `float` sentinel that is no `float` is the nearest one (#2700),
        // and one stated as the unsigned value of a stored one is that
        // stored value (#2718). The two never meet: one is a `float`'s, the
        // other a signed integer's.
        for fill in &mut rule.fill.stated {
            if let Some(read) =
                narrowed_sentinel(element_type, *fill).or_else(|| view.stored_sentinel(*fill))
            {
                *fill = read;
            }
        }
        rule.fill.index();
        // A bound that is no value of the stored type is not used (#2570),
        // as netCDF4-python does not use it: taken as stated, a `valid_min`
        // of 40000 on a `short` would mask every value.
        (rule.low, rule.high, _) = typed_bounds(element_type, view, attributes);
        if view.is_unsigned() {
            // The bounds as stated, ordered again in unsigned order: a
            // `valid_range` of 1 and -3 on a `short` is 1 to 65533, so -3 is
            // the high end.
            (rule.low, rule.high) = match (rule.low, rule.high) {
                (Some(a), Some(b)) if view.below(b, a) => (Some(b), Some(a)),
                other => other,
            };
            rule.unsigned = view;
        }
        rule
    }

    /// Every `_FillValue`, `missing_value`, `valid_min`, `valid_max` and
    /// `valid_range` entry stated on an array of `element_type` that is no
    /// value of that type (#2570), in that order, each once, the numbers of
    /// one stated as text included, but for a text of which the rule uses
    /// no number, whose [`TextStatedEntry`] says so instead
    /// ([`stated_as_text`](Self::stated_as_text), #2719). What
    /// [`from_typed_attributes`](Self::from_typed_attributes) does with each
    /// is on [`OutOfTypeEntry`]. Empty for an array that states none.
    ///
    /// The type is the stored one, so for an `_Unsigned` array it is the
    /// signed type its bits are stored in: a `valid_max` of 65535 is no
    /// value of a `short`. A sentinel the rule reads as the stored value it
    /// stands for, such as a `_FillValue` of 65535 there, is not listed: it
    /// is a repair, listed by [`unsigned_sentinels`](Self::unsigned_sentinels)
    /// (#2718). An integer type takes a
    /// whole number in its range, as a sentinel or a bound; a `float` takes
    /// a sentinel that is the same once narrowed to 32 bits, and a bound
    /// that is a `float` or `NaN`. A sentinel that rounds inside a `float`'s range but
    /// is no `float` is listed as read as the nearest one, as
    /// [`from_typed_attributes`](Self::from_typed_attributes) reads it
    /// (#2620, #2700). A `double`, a half-precision float and a
    /// non-numeric array take any value. A 64-bit integer's range is
    /// compared in `f64`, as the attribute holds its numbers, so a value one
    /// rounding past an end, such as 2^63 on an `int64`, is taken as in it. A
    /// sentinel stated as text as an integer is checked against the exact
    /// range as well, so the text `"9223372036854775808"` is no value of an
    /// `int64`, and the rule does not use it; its finding shows the integer
    /// as stated (#2772). A container that states a numeric sentinel more
    /// exactly than an `f64`, as a Zarr store's JSON does, lists one past
    /// the range by [`ExactSentinels::out_of_type`].
    ///
    /// Only the entries the rule reads are checked: the two of a
    /// `valid_range` that has two or more, and the first of `valid_min` and
    /// of `valid_max` when there is no such range or it is not used. A
    /// bound that rounds inside a `float`'s range but is no `float` is listed too, and
    /// is read as the nearest one.
    #[must_use]
    pub fn out_of_type(
        element_type: &ElementType,
        attributes: &[Attribute],
    ) -> Vec<OutOfTypeEntry> {
        Self::entries(element_type, attributes, false)
    }

    /// [`out_of_type`](Self::out_of_type) for the rule
    /// [`from_nug_attributes`](Self::from_nug_attributes) reads: a `byte`
    /// read as unsigned by its range takes bounds from 0 to 255. A sentinel
    /// that rounds inside a `float`'s range but is no `float` is listed as read as the
    /// nearest one, as that rule reads it (#2700).
    #[must_use]
    pub fn out_of_type_nug(
        element_type: &ElementType,
        attributes: &[Attribute],
    ) -> Vec<OutOfTypeEntry> {
        Self::entries(element_type, attributes, true)
    }

    /// The entries [`raw_entries`](Self::raw_entries) lists, less each of a
    /// text the [`TextStatedEntry`] of which reports it, as no number of
    /// the text is used (#2719).
    fn entries(
        element_type: &ElementType,
        attributes: &[Attribute],
        nug: bool,
    ) -> Vec<OutOfTypeEntry> {
        let raw = Self::raw_entries(element_type, attributes, nug);
        let text = Self::text_entries(element_type, attributes, &raw);
        let unused = |name: &str| {
            text.iter()
                .any(|t| t.attribute == name && matches!(t.kind, TextKind::NoValue(..)))
        };
        raw.into_iter().filter(|e| !unused(e.attribute)).collect()
    }

    /// Every entry of the attributes, once any stated as text is read as
    /// its numbers, that is no value of the type.
    fn raw_entries(
        element_type: &ElementType,
        attributes: &[Attribute],
        nug: bool,
    ) -> Vec<OutOfTypeEntry> {
        let mut out = Vec::new();
        let view = UnsignedView::of_nug(element_type, attributes, nug);
        let stated_attributes = attributes;
        let attributes = &*text_read(element_type, attributes);
        // Each entry with the integer its text states, when it is stated as
        // text: the rule's numbers leave out one past the type's exact
        // range, which is listed here.
        let numbers = |name: &str| -> Vec<(f64, Option<i128>)> {
            if is_numeric(element_type)
                && let Some(AttributeValue::Text(text)) = attribute(stated_attributes, name)
                && let Some(numbers) = cf_text_numbers(name, text)
            {
                return numbers;
            }
            attribute(attributes, name)
                .map_or(&[][..], AttributeValue::numbers)
                .iter()
                .map(|&v| (v, None))
                .collect()
        };
        for name in ["_FillValue", "missing_value"] {
            for (stated, whole) in numbers(name) {
                // One the view reads as a stored value is a value, repaired
                // ([`Self::unsigned_sentinels`]).
                if holds_text_sentinel(element_type, stated, whole)
                    || view.stored_sentinel(stated).is_some()
                {
                    continue;
                }
                let kind = match narrowed_sentinel(element_type, stated) {
                    Some(narrowed) => EntryKind::Narrowed(narrowed),
                    None => EntryKind::Unused,
                };
                out.push(OutOfTypeEntry::new(name, stated, kind).stating(whole));
            }
        }
        out.append(&mut typed_bounds(element_type, view, attributes).2);
        out
    }

    /// The `_FillValue` and `missing_value` entries of an array of
    /// `element_type` that is a 64-bit integer, as the stored integers they
    /// state, to compare with stored values exactly (#2772). Empty for any
    /// other type, whose stored values an `f64` holds exactly.
    ///
    /// The entries are those the rule
    /// [`from_typed_attributes`](Self::from_typed_attributes) reads as
    /// sentinels: every one of both attributes, and the numbers of one
    /// stated as text when the rule reads the text. Each is the integer it
    /// states: one stated as text as an integer is that integer
    /// ([`TextStatedEntry`], #2719), and a number the attribute holds is
    /// the integer `exact` gives for it, when the container states it more
    /// exactly than the `f64` the attribute holds, such as a JSON
    /// `9223372036854775807`, held as 2^63. `exact` is asked with the
    /// attribute's name and the entry's position in it, and answers `None`
    /// to have the entry read as the whole number its `f64` is, as for a
    /// text number such as `5e3`. An entry that is no whole number, or whose
    /// integer is past the type's range, masks no stored value and is left
    /// out. One past the range that [`out_of_type`](Self::out_of_type) does
    /// not list, because its `f64` is in the range, is listed by
    /// [`ExactSentinels::out_of_type`].
    ///
    /// A 64-bit array that states `_Unsigned = "true"` has its entries read
    /// as stated, in the signed type, as the rule reads them: it reads the
    /// unsigned value of a stored one as that stored value only up to 32
    /// bits ([`unsigned_sentinel_stored`]).
    #[must_use]
    pub fn exact_sentinels(
        element_type: &ElementType,
        attributes: &[Attribute],
        exact: impl Fn(&str, usize) -> Option<i128>,
    ) -> ExactSentinels {
        let signed = match element_type {
            ElementType::Int(64) => true,
            ElementType::Uint(64) => false,
            _ => return ExactSentinels::default(),
        };
        let Some((low, high)) = exact_integer_range(element_type) else {
            return ExactSentinels::default();
        };
        let whole_of =
            |value: f64| (value.is_finite() && value.fract() == 0.0).then_some(value as i128);
        let mut out = ExactSentinels {
            signed,
            ..ExactSentinels::default()
        };
        for name in ["_FillValue", "missing_value"] {
            // Each entry, with the integer its text states when it is text.
            let entries: Vec<(f64, Option<i128>, Option<i128>)> = match attribute(attributes, name)
            {
                Some(AttributeValue::Text(text)) => cf_text_numbers(name, text)
                    .unwrap_or_default()
                    .into_iter()
                    .map(|(value, stated)| (value, stated, None))
                    .collect(),
                Some(AttributeValue::Numbers(values)) => values
                    .iter()
                    .enumerate()
                    .map(|(at, &value)| (value, None, exact(name, at)))
                    .collect(),
                _ => Vec::new(),
            };
            for (value, stated, given) in entries {
                let Some(whole) = stated.or(given).or_else(|| whole_of(value)) else {
                    continue;
                };
                if (low..=high).contains(&whole) {
                    out.values.push(whole);
                } else if stated.is_none() && holds_sentinel(element_type, value) {
                    out.past.push(
                        OutOfTypeEntry::new(name, value, EntryKind::Unused).stating(Some(whole)),
                    );
                }
            }
        }
        out.values.sort_unstable();
        out.values.dedup();
        out
    }

    /// This rule without its `_FillValue` and `missing_value`: for a
    /// container that has masked them itself, compared more exactly than
    /// the rule compares them ([`ExactSentinels`], #2772). The bounds, the
    /// scale and offset and the unsigned view are kept.
    #[must_use]
    pub fn without_sentinels(mut self) -> Self {
        self.fill = Fills::default();
        self
    }

    /// Every `_FillValue` and `missing_value` entry stated on a signed
    /// integer array of `element_type` that the rule
    /// [`from_typed_attributes`](Self::from_typed_attributes) reads as the
    /// stored value it stands for, in that order, the `_FillValue`'s first:
    /// for an array of up to 32 bits that states `_Unsigned = "true"`, each
    /// entry past the signed range that is a value of the unsigned type,
    /// such as 65535 on a `short`, read as -1 (#2550, #2718). What a
    /// container reports as [`UNSIGNED_SENTINEL`] repairs. Empty for an
    /// array read as signed, and for one that states none.
    #[must_use]
    pub fn unsigned_sentinels(
        element_type: &ElementType,
        attributes: &[Attribute],
    ) -> Vec<UnsignedSentinelEntry> {
        Self::repairs(element_type, attributes, false)
    }

    /// [`unsigned_sentinels`](Self::unsigned_sentinels) for the rule
    /// [`from_nug_attributes`](Self::from_nug_attributes) reads: also a
    /// `byte` with no `_Unsigned` read as unsigned because its valid range
    /// is one of unsigned bytes, whose entries from 128 to 255 are read as
    /// the stored bytes they stand for, 255 as -1 (#2596).
    #[must_use]
    pub fn unsigned_sentinels_nug(
        element_type: &ElementType,
        attributes: &[Attribute],
    ) -> Vec<UnsignedSentinelEntry> {
        Self::repairs(element_type, attributes, true)
    }

    fn repairs(
        element_type: &ElementType,
        attributes: &[Attribute],
        nug: bool,
    ) -> Vec<UnsignedSentinelEntry> {
        let view = UnsignedView::of_nug(element_type, attributes, nug);
        if !view.is_unsigned() {
            return Vec::new();
        }
        let attributes = &*text_read(element_type, attributes);
        let mut out = Vec::new();
        for name in ["_FillValue", "missing_value"] {
            let stated = attribute(attributes, name).map_or(&[][..], AttributeValue::numbers);
            for &stated in stated {
                if let Some(stored) = view.stored_sentinel(stated) {
                    out.push(UnsignedSentinelEntry {
                        attribute: name,
                        stated,
                        stored,
                        by_range: view.bounds_unsigned,
                    });
                }
            }
        }
        out
    }

    /// Every `_FillValue`, `missing_value`, `valid_min`, `valid_max` and
    /// `valid_range` stated as text on an array of `element_type`, in that
    /// order, the first of each name, when the type is a number's: an
    /// integer or a float (#2719). A text array's `_FillValue` is text of
    /// its type, and is not listed. Each of the five stated as a value that
    /// is neither numbers nor one text, such as several strings, is listed
    /// in its place, and after them a `scale_factor` and then an
    /// `add_offset` stated as anything but numbers (#2783); the rule uses
    /// none of these, so each is ignored. What
    /// [`from_typed_attributes`](Self::from_typed_attributes) does with each
    /// is on [`TextStatedEntry`]: a text holding as many numbers as the
    /// attribute takes, and nothing else, is read as them, and those numbers
    /// are then read as any stated number is. One of which the rule uses
    /// none is ignored, and its numbers are not listed by
    /// [`out_of_type`](Self::out_of_type) as well. Empty for an array that
    /// states none.
    #[must_use]
    pub fn stated_as_text(
        element_type: &ElementType,
        attributes: &[Attribute],
    ) -> Vec<TextStatedEntry> {
        let raw = Self::raw_entries(element_type, attributes, false);
        Self::text_entries(element_type, attributes, &raw)
    }

    /// [`stated_as_text`](Self::stated_as_text) for the rule
    /// [`from_nug_attributes`](Self::from_nug_attributes) reads, as
    /// [`out_of_type_nug`](Self::out_of_type_nug) is for
    /// [`out_of_type`](Self::out_of_type). A `byte`'s bounds stated as text
    /// do not make it unsigned (#2784). So when no bound stated as numbers
    /// makes it unsigned, a text range of 0 to 255 is one ignored entry,
    /// "255 is no value of its type", as is a text `missing_value` of 255
    /// beside it; when one does, the text range is a repair, read in
    /// unsigned bytes.
    #[must_use]
    pub fn stated_as_text_nug(
        element_type: &ElementType,
        attributes: &[Attribute],
    ) -> Vec<TextStatedEntry> {
        let raw = Self::raw_entries(element_type, attributes, true);
        Self::text_entries(element_type, attributes, &raw)
    }

    /// The text entries of `attributes`, `raw` being its
    /// [`raw_entries`](Self::raw_entries) under the same rule.
    fn text_entries(
        element_type: &ElementType,
        attributes: &[Attribute],
        raw: &[OutOfTypeEntry],
    ) -> Vec<TextStatedEntry> {
        if !is_numeric(element_type) {
            return Vec::new();
        }
        let mut out: Vec<TextStatedEntry> = CF_NUMERIC_ATTRIBUTES
            .into_iter()
            .filter_map(|name| {
                // A `null` is no attribute stated (#2783).
                let text = match attribute(attributes, name).filter(|v| !is_null(v))? {
                    AttributeValue::Text(text) => text,
                    // Several strings, or another value no number is read
                    // from (#2783).
                    value @ AttributeValue::Opaque(rendering) => {
                        return Some(TextStatedEntry {
                            attribute: name,
                            text: rendering.clone(),
                            kind: TextKind::NonText(Stated::of(value)),
                        });
                    }
                    AttributeValue::Numbers(_) => return None,
                };
                let kind = match read_text(name, text) {
                    Err(kind) => kind,
                    Ok(numbers) => {
                        let unused: Vec<f64> = raw
                            .iter()
                            .filter(|e| {
                                e.attribute == name
                                    && matches!(e.kind, EntryKind::Unused | EntryKind::RangeUnused)
                            })
                            .map(|e| e.stated)
                            .collect();
                        // A range is used whole or not at all; a list of
                        // sentinels is used when any of them is.
                        let none_used = if name == "valid_range" {
                            !unused.is_empty()
                        } else {
                            unused.len() == numbers.len()
                        };
                        if none_used {
                            TextKind::NoValue(numbers, unused)
                        } else {
                            TextKind::Read(numbers)
                        }
                    }
                };
                Some(TextStatedEntry {
                    attribute: name,
                    text: text.clone(),
                    kind,
                })
            })
            .collect();
        // The rule reads a `scale_factor` or `add_offset` as a number only,
        // as netCDF4-python does (#2783).
        out.extend(CF_PACKING_ATTRIBUTES.into_iter().filter_map(|name| {
            let value = attribute(attributes, name)?;
            let text = unusable_packing(value)?;
            Some(TextStatedEntry {
                attribute: name,
                text: text.to_string(),
                kind: TextKind::UnusablePacking(Stated::of(value)),
            })
        }));
        out
    }

    /// The unsigned integer type this rule reads stored values as, or `None`
    /// when it reads each as the stored value it is (#2561): `Uint(w)` for a
    /// signed integer of `w` bits read as unsigned under `_Unsigned`
    /// (#2550), and `Uint(8)` for a `byte` that
    /// [`from_nug_attributes`](Self::from_nug_attributes) reads as unsigned
    /// by its valid range (#2570). What a listing names as the type a
    /// variable's values read as, from the same view [`value`](Self::value)
    /// reads them through.
    #[must_use]
    pub fn unsigned_type(&self) -> Option<ElementType> {
        [8u8, 16, 32, 64]
            .into_iter()
            .find(|&width| self.unsigned.modulus == 2f64.powi(i32::from(width)))
            .map(ElementType::Uint)
    }

    /// Whether this does nothing, so a caller can skip it.
    pub fn is_identity(&self) -> bool {
        self.scale == 1.0
            && self.offset == 0.0
            && self.low.is_none()
            && self.high.is_none()
            && self.fill.stated.is_empty()
            && !self.unsigned.is_unsigned()
    }

    /// The valid range in physical units, low end first: `valid_range`, or
    /// `valid_min` and `valid_max`, unpacked by `scale_factor` and
    /// `add_offset` as a stored value is. `None` unless both ends are given.
    #[must_use]
    pub fn valid_range(&self) -> Option<[f64; 2]> {
        let unpack = |packed: f64| self.unsigned.apply(packed) * self.scale + self.offset;
        let (a, b) = (unpack(self.low?), unpack(self.high?));
        Some([a.min(b), a.max(b)])
    }

    /// `scale_factor`, defaulting to 1 when it is absent or `null`. 1 as well
    /// when either of `scale_factor` and `add_offset` is stated as no
    /// number, text included, even when the other is a number: the pair is
    /// then not used (#2783).
    pub fn scale(&self) -> f64 {
        self.scale
    }

    /// `add_offset`, defaulting to 0 when it is absent or `null`. 0 as well
    /// when either of `scale_factor` and `add_offset` is stated as no
    /// number, text included, even when the other is a number: the pair is
    /// then not used (#2783).
    pub fn offset(&self) -> f64 {
        self.offset
    }

    /// The declared fill sentinels, in packed units, every one as stated,
    /// but for one the rule reads as the nearest `float`
    /// ([`narrowed_sentinel`], #2620, #2700). For an `_Unsigned` array, in
    /// the stored type, one stated as the unsigned value of a stored one
    /// read as that stored value: 65535 on a `short` is -1
    /// ([`unsigned_sentinel_stored`], #2718). For a rule built from an
    /// array's type, one stated as text on a numeric array is the numbers
    /// the text holds ([`TextStatedEntry`], #2719).
    pub fn fill_values(&self) -> &[f64] {
        &self.fill.stated
    }

    /// Whether one packed value is a declared sentinel. For an `_Unsigned`
    /// array the value and the sentinels are both the stored ones.
    ///
    /// Exact equality, because a sentinel is a stored bit pattern rather than a
    /// measurement: `-9999` means absent and `-9998.9` is data. A `NaN`
    /// sentinel, which a GeoTIFF's `GDAL_NODATA` and a float Zarr
    /// `fill_value` may state, matches every `NaN` (#1980): no `NaN` equals
    /// another, so under `==` alone such a fill would mask nothing.
    ///
    /// A list of more than a few entries is looked up in a sorted copy made
    /// once, with the rule, so a crafted attribute of a million entries costs
    /// a search per value, not a million compares (#2789).
    pub fn is_fill(&self, packed: f64) -> bool {
        self.fill.contains(packed)
    }

    /// Apply the rule to one packed value. `None` when the cell means nothing.
    pub fn value(&self, packed: f64) -> Option<f64> {
        if self.unsigned.is_unsigned() {
            self.unsigned_value(packed)
        } else {
            self.signed_value(packed)
        }
    }

    /// [`value`](Self::value) for a rule with no unsigned view: the stored
    /// value is the value. Kept apart so a plane's loop picks one of the two
    /// once, not per value.
    #[inline(always)]
    fn signed_value(&self, packed: f64) -> Option<f64> {
        if self.fill.sorted.is_some() {
            self.signed_value_by::<true>(packed)
        } else {
            self.signed_value_by::<false>(packed)
        }
    }

    /// [`signed_value`](Self::signed_value) for a rule whose sentinels are
    /// `SORTED` or not, which a plane's loop asks once.
    #[inline(always)]
    fn signed_value_by<const SORTED: bool>(&self, packed: f64) -> Option<f64> {
        if self.fill.contains_as::<SORTED>(packed) {
            return None;
        }
        if self.low.is_some_and(|low| packed < low) || self.high.is_some_and(|high| packed > high) {
            return None;
        }
        Some(packed * self.scale + self.offset)
    }

    /// [`value`](Self::value) for an `_Unsigned` rule: the sentinels compared
    /// with the stored value, the bounds in unsigned order on it, which is
    /// exact, and only then the view.
    #[inline(always)]
    fn unsigned_value(&self, packed: f64) -> Option<f64> {
        if self.fill.sorted.is_some() {
            self.unsigned_value_by::<true>(packed)
        } else {
            self.unsigned_value_by::<false>(packed)
        }
    }

    /// [`unsigned_value`](Self::unsigned_value) for a rule whose sentinels
    /// are `SORTED` or not, which a plane's loop asks once.
    #[inline(always)]
    fn unsigned_value_by<const SORTED: bool>(&self, packed: f64) -> Option<f64> {
        if self.fill.contains_as::<SORTED>(packed) {
            return None;
        }
        let view = self.unsigned;
        if self.low.is_some_and(|low| view.below(packed, low))
            || self.high.is_some_and(|high| view.below(high, packed))
        {
            return None;
        }
        Some(view.apply(packed) * self.scale + self.offset)
    }

    /// Apply the rule to a plane. Cells already absent stay absent.
    pub fn apply(&self, packed: &[Option<f64>]) -> Vec<Option<f64>> {
        self.apply_owned(packed.to_vec())
    }

    /// [`apply`](Self::apply) to values the caller owns, in place: no second
    /// plane is allocated, and the identity rule touches nothing (#939). A
    /// region read hands its result straight here, so a plane in physical units
    /// costs one allocation rather than two.
    pub fn apply_owned(&self, mut packed: Vec<Option<f64>>) -> Vec<Option<f64>> {
        if self.fill.sorted.is_some() {
            self.apply_searched(&mut packed);
        } else if self.unsigned.is_unsigned() {
            for cell in &mut packed {
                *cell = cell.and_then(|v| self.unsigned_value_by::<false>(v));
            }
        } else if !self.is_identity() {
            for cell in &mut packed {
                *cell = cell.and_then(|v| self.signed_value_by::<false>(v));
            }
        }
        packed
    }

    /// [`apply_owned`](Self::apply_owned) for a rule with a long sentinel
    /// list, which is sorted. Kept out of line, so the common plane's loop, with a fill
    /// or two, is compiled as it was before the rule held a lookup.
    #[inline(never)]
    fn apply_searched(&self, packed: &mut [Option<f64>]) {
        if self.unsigned.is_unsigned() {
            for cell in packed {
                *cell = cell.and_then(|v| self.unsigned_value_by::<true>(v));
            }
        } else {
            for cell in packed {
                *cell = cell.and_then(|v| self.signed_value_by::<true>(v));
            }
        }
    }
}

#[cfg(test)]
mod array_index_tests {
    use super::*;

    fn array(name: &str) -> ArrayDescription {
        ArrayDescription {
            name: name.to_owned(),
            element_type: ElementType::Float(32),
            dimensions: Vec::new(),
            attributes: Vec::new(),
            chunk_grid: None,
        }
    }

    fn group(name: &str, arrays: &[&str], groups: Vec<Group>) -> Group {
        Group {
            name: name.to_owned(),
            arrays: arrays.iter().map(|a| array(a)).collect(),
            groups,
            ..Group::default()
        }
    }

    /// A tree with every spelling hazard the descent handles: unnamed
    /// groups at the root and further down, a root array whose name has a
    /// `/` and so spells what a nested one does, a name held twice, and
    /// enough arrays (`fill`) to be indexed or not.
    fn hazards(fill: usize) -> Group {
        let filler: Vec<String> = (0..fill).map(|i| format!("v{i:05}")).collect();
        let mut root_arrays: Vec<&str> = vec!["z", "g/x", "dup", "a"];
        root_arrays.extend(filler.iter().map(String::as_str));
        root_arrays.push("dup");
        group(
            "",
            &root_arrays,
            vec![
                group(
                    "g",
                    &["x", "y", "v00001"],
                    vec![group(
                        "",
                        &["inner", "x"],
                        vec![group("h", &["deep"], vec![])],
                    )],
                ),
                group("", &["anon", "a", "g/y"], vec![]),
                group("g", &["late"], vec![]),
                group("a/b", &["c"], vec![]),
            ],
        )
    }

    /// The index answers what the descent does, by address, for every name
    /// the walk spells and for names it does not, built or not.
    #[test]
    fn the_index_finds_what_the_descent_finds() {
        for fill in [0, ArrayIndex::BUILT_FROM, 1000] {
            let root = hazards(fill);
            let index = ArrayIndex::new();
            let listed = root.arrays_qualified();
            let mut names: Vec<String> = listed.iter().map(|(n, _)| n.clone()).collect();
            names.extend(
                [
                    "", "/", "no", "g", "g/", "g/h", "g/zz", "zz", "a/b", "a/b/c/",
                ]
                .map(String::from),
            );
            for name in &names {
                let want = root.array_qualified(name);
                let got = index.array(&root, name);
                assert_eq!(
                    want.map(std::ptr::from_ref),
                    got.map(std::ptr::from_ref),
                    "fill {fill}: {name:?}"
                );
            }
            assert!(names.len() > ArrayIndex::SEARCHES_BEFORE_BUILDING as usize);
            let built = index.built.get().expect("asked enough").is_some();
            assert_eq!(built, fill >= ArrayIndex::BUILT_FROM, "fill {fill}");
        }
    }

    /// A container asked for a few arrays builds nothing.
    #[test]
    fn a_few_lookups_build_nothing() {
        let root = hazards(1000);
        let index = ArrayIndex::new();
        for _ in 0..ArrayIndex::SEARCHES_BEFORE_BUILDING {
            assert!(index.array(&root, "v00500").is_some());
        }
        assert!(index.built.get().is_none());
        assert!(index.array(&root, "v00500").is_some());
        assert!(index.built.get().is_some_and(Option::is_some));
    }

    /// A name held twice resolves to the first the walk lists, as the
    /// descent does, wherever the two sit in the sorted order.
    #[test]
    fn a_name_held_twice_is_the_first_listed() {
        let root = hazards(1000);
        let index = ArrayIndex::new();
        for _ in 0..=ArrayIndex::SEARCHES_BEFORE_BUILDING {
            index.array(&root, "z");
        }
        for name in ["dup", "g/x", "a", "g/y"] {
            let first = root
                .arrays_qualified()
                .into_iter()
                .find(|(n, _)| n == name)
                .map(|(_, a)| std::ptr::from_ref(a));
            assert_eq!(
                index.array(&root, name).map(std::ptr::from_ref),
                first,
                "{name}"
            );
        }
    }

    /// Given a tree it was not built from, an index whose entries the tree
    /// lacks answers by the descent rather than guessing.
    #[test]
    fn another_tree_is_answered_by_the_descent() {
        let index = ArrayIndex::new();
        let built = hazards(1000);
        for _ in 0..=ArrayIndex::SEARCHES_BEFORE_BUILDING {
            assert!(index.array(&built, "v00999").is_some());
        }
        assert!(index.built.get().is_some_and(Option::is_some), "built");
        let other = group("", &["only"], vec![]);
        assert_eq!(
            index.array(&other, "only").map(std::ptr::from_ref),
            other.array_qualified("only").map(std::ptr::from_ref)
        );
        assert!(index.array(&other, "v00999").is_none());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `one_of_each` holds each code once (#2055), so a test that walks it
    /// sees every code and no code twice.
    #[test]
    fn one_of_each_left_out_cause_names_each_code_once() {
        let all = LeftOutCause::one_of_each();
        let codes: std::collections::HashSet<_> = all.iter().map(std::mem::discriminant).collect();
        assert_eq!(codes.len(), all.len(), "a code listed twice: {all:?}");
    }

    /// Every refusal that says the file is fine ends its sentence with a
    /// period (#1677), the one a host shows as the note's last word. Those
    /// left are the two whose cause the reader found rather than read from a
    /// size the file states (#2508).
    #[test]
    fn the_refusals_that_say_the_file_is_fine_end_with_a_period() {
        let messages = [
            ArrayError::ListingTooLarge {
                what: "objects",
                limit: 4,
            },
            ArrayError::SharedStorage { what: "local heap" },
        ];
        for e in messages {
            let message = e.to_string();
            assert!(message.ends_with("The file itself is fine."), "{message}");
        }
    }

    /// Every read-path cap is met at a size the file states, which a damaged
    /// file can state as well as a valid one, so each says the file may be
    /// fine or may be damaged, and none says it is fine (#2508).
    #[test]
    fn the_read_caps_on_a_stated_size_say_the_file_may_be_fine() {
        let messages = [
            ArrayError::VariableTooLarge {
                elements: 1,
                element_bytes: 8,
                bytes: 2 << 30,
                limit: 1 << 30,
            },
            ArrayError::FieldTooLarge {
                elements: 9,
                limit: 4,
            },
            ArrayError::ChunkTooLarge {
                bytes: 2 << 30,
                limit: 1 << 30,
            },
            ArrayError::StoredChunkTooLarge {
                bytes: 2 << 30,
                limit: 1 << 30,
            },
            ArrayError::listing_may_be_too_large("chunks in one HDF5 chunk index", 4, None),
            ArrayError::listing_may_be_too_large("chunks in one HDF5 chunk index", 4, Some(9)),
            ArrayError::WindowTooLarge {
                codec: "zstd",
                window: 2 << 30,
                limit: 1 << 30,
            },
        ];
        for e in messages {
            let message = e.to_string();
            assert!(
                message.ends_with(" The file may be fine, or it may be damaged."),
                "{message}"
            );
            assert!(!message.contains("itself is fine"), "{message}");
        }
    }

    /// A chunk decodes to at most 256 MiB, and one byte past it is refused
    /// with both sizes (#2804).
    #[test]
    fn a_chunk_past_the_ceiling_is_refused_and_one_at_it_is_not() {
        assert_eq!(MAX_CHUNK_BYTES, 268_435_456);
        assert_eq!(check_chunk_bytes(MAX_CHUNK_BYTES), Ok(268_435_456));
        assert_eq!(check_chunk_bytes(0), Ok(0));
        for bytes in [MAX_CHUNK_BYTES + 1, u64::MAX] {
            assert_eq!(
                check_chunk_bytes(bytes),
                Err(ArrayError::ChunkTooLarge {
                    bytes,
                    limit: MAX_CHUNK_BYTES,
                })
            );
        }
    }

    /// A chunk too large to decode says so in sizes a reader can take in, and
    /// says the file may be fine or damaged (#970, #2508).
    #[test]
    fn a_chunk_too_large_says_the_file_may_be_fine() {
        let message = ArrayError::ChunkTooLarge {
            bytes: 320 << 20,
            limit: 256 << 20,
        }
        .to_string();
        assert_eq!(
            message,
            "this variable is stored in chunks that decode to 320.0 MiB each, and a \
             chunk is decoded whole: more than the 256.0 MiB one chunk may decode to. \
             The file may be fine, or it may be damaged."
        );
    }

    /// A zstd window too large to keep says how large, and that the file may
    /// be fine or damaged (#989, #2508).
    #[test]
    fn a_window_too_large_says_the_file_may_be_fine() {
        let message = ArrayError::WindowTooLarge {
            codec: "zstd",
            window: 64 << 20,
            limit: 8 << 20,
        }
        .to_string();
        assert_eq!(
            message,
            "this variable's zstd chunks ask to keep 64.0 MiB of history while they \
             decode, more than the 8.0 MiB this reader keeps for a chunk this size. \
             The file may be fine, or it may be damaged."
        );
    }

    /// A chunk stored too large to read says it is stored that size, not
    /// that it decodes to it (#997), and that the file may be fine (#2508).
    #[test]
    fn a_chunk_stored_too_large_says_stored_not_decoded() {
        let message = ArrayError::StoredChunkTooLarge {
            bytes: 2 << 30,
            limit: 256 << 20,
        }
        .to_string();
        assert_eq!(
            message,
            "this variable is stored in chunks of 2.0 GiB each, and a chunk is read \
             whole: more than the 256.0 MiB one chunk may decode to. The file may be \
             fine, or it may be damaged."
        );
    }

    /// A read past the one-field cap says how many values it asks for, and
    /// that the file may be fine or damaged (#942, #2508).
    #[test]
    fn a_field_too_large_says_the_file_may_be_fine() {
        let message = ArrayError::FieldTooLarge {
            elements: 9,
            limit: 4,
        }
        .to_string();
        assert_eq!(
            message,
            "this read asks for 9 values at once, more than the 4 one field may hold. \
             The file may be fine, or it may be damaged."
        );
    }

    /// A chunk decoded whole past the one-field cap names the chunk's count,
    /// not the region's, which may be a few values (#2813).
    #[test]
    fn a_chunk_past_the_field_cap_names_the_chunk() {
        assert_eq!(check_chunk_points(&[8192, 8192]), Ok(MAX_FIELD_POINTS));
        let refused = check_chunk_points(&[8200, 8192]).unwrap_err();
        assert_eq!(
            refused,
            ArrayError::ChunkFieldTooLarge {
                elements: 67_174_400,
                limit: MAX_FIELD_POINTS as u64,
            }
        );
        assert_eq!(
            refused.to_string(),
            "a chunk of 67174400 values is decoded whole, more than the 67108864 one \
             field may hold. The file may be fine, or it may be damaged."
        );
        assert!(matches!(
            check_chunk_points(&[u64::MAX, 2]),
            Err(ArrayError::ChunkFieldTooLarge {
                elements: u64::MAX,
                ..
            })
        ));
    }

    /// A listing too large to hold says what it counted and that the file is
    /// fine (#921).
    #[test]
    fn a_listing_too_large_says_the_file_is_fine() {
        let message = ArrayError::ListingTooLarge {
            what: "objects",
            limit: 1 << 20,
        }
        .to_string();
        assert_eq!(
            message,
            "this file has more than 1048576 objects, which is more than this \
             reader holds at once. The file itself is fine."
        );
    }

    /// A limit on a size the file states may be met by damage as well as by
    /// a valid file, so its message says the file may be either (#2472).
    #[test]
    fn a_listing_past_a_stated_size_says_the_file_may_be_fine() {
        let message =
            ArrayError::listing_may_be_too_large("bytes in one HDF5 object header", 16 << 20, None)
                .to_string();
        assert_eq!(
            message,
            "this file has more than 16777216 bytes in one HDF5 object header, which is \
             more than this reader holds at once. The file may be fine, or it may be damaged."
        );
    }

    /// A count the file states whole is named beside the limit (#2508).
    #[test]
    fn a_listing_past_a_stated_count_names_the_count() {
        let message = ArrayError::listing_may_be_too_large(
            "chunks in one HDF5 Fixed Array chunk index",
            1 << 20,
            Some(1 << 34),
        )
        .to_string();
        assert_eq!(
            message,
            "this file has more than 1048576 chunks in one HDF5 Fixed Array chunk index \
             (it states 17179869184), which is more than this reader holds at once. The \
             file may be fine, or it may be damaged."
        );
    }

    /// The whole-variable budget counts the output and the stored bytes, and
    /// its edge is inclusive.
    #[test]
    fn a_whole_variable_read_is_bounded_in_bytes() {
        // The #847 seed: 146,800,704 four-byte elements, about 2.9 GB.
        assert_eq!(
            whole_variable_read_bytes(146_800_704, 4),
            Err(ArrayError::VariableTooLarge {
                elements: 146_800_704,
                element_bytes: 4,
                bytes: 146_800_704 * 20,
                limit: MAX_VARIABLE_BYTES,
            })
        );

        // The message gives sizes a reader can take in, and says the file may
        // be fine or damaged (#2508).
        let message = whole_variable_read_bytes(146_800_704, 4)
            .unwrap_err()
            .to_string();
        assert!(message.contains("would take 2.7 GiB"), "{message}");
        assert!(message.contains("more than the 2.0 GiB"), "{message}");
        assert!(
            message.ends_with("The file may be fine, or it may be damaged."),
            "{message}"
        );
        assert!(!message.contains("on disk"), "{message}");
        assert_eq!(human_bytes(3 << 19), "1.5 MiB");

        // Exactly at the budget is allowed, one element past it is not.
        let at_edge = MAX_VARIABLE_BYTES / 16;
        assert_eq!(
            whole_variable_read_bytes(at_edge, 0),
            Ok(MAX_VARIABLE_BYTES)
        );
        assert!(whole_variable_read_bytes(at_edge + 1, 0).is_err());

        // A wider type is refused at a smaller count.
        let f32_most = MAX_VARIABLE_BYTES / 20;
        assert!(whole_variable_read_bytes(f32_most, 4).is_ok());
        assert!(whole_variable_read_bytes(f32_most + 1, 4).is_err());
        assert!(whole_variable_read_bytes(f32_most, 8).is_err());

        // The element cap is the count for the narrowest type, so a count past
        // it fails for every type and one at it passes for a one-byte type.
        let most = MAX_VARIABLE_ELEMENTS as u64;
        assert!(whole_variable_read_bytes(most, 1).is_ok());
        assert!(whole_variable_read_bytes(most + 1, 1).is_err());

        // An overflowing product saturates rather than wrapping small.
        assert!(matches!(
            whole_variable_read_bytes(u64::MAX / 2, 8),
            Err(ArrayError::VariableTooLarge {
                bytes: u64::MAX,
                ..
            })
        ));

        // On a 32-bit target the output alone must stay allocatable: past
        // `isize::MAX` bytes `Vec::with_capacity` panics instead of failing.
        assert!(MAX_VARIABLE_ELEMENTS as u64 * DECODED_ELEMENT_BYTES <= i32::MAX as u64);
    }

    /// `index_of` reads back exactly what `key` writes, for both encodings,
    /// both separators and every rank — and nothing that `key` would not.
    #[test]
    fn a_key_reads_back_to_the_index_it_spells() {
        for encoding in [ChunkKeyEncoding::Default, ChunkKeyEncoding::V2] {
            for separator in ['.', '/'] {
                for index in [vec![], vec![0], vec![7], vec![1, 0], vec![12, 3, 400]] {
                    let key = encoding.key(&index, separator);
                    assert_eq!(
                        encoding.index_of(&key, separator, index.len()),
                        Some(index.clone()),
                        "{encoding:?} {separator:?} {key}"
                    );
                }
            }
        }
        // V2's zero-dimensional chunk and a one-dimensional array's first chunk
        // are the same text, and only the rank tells them apart.
        assert_eq!(ChunkKeyEncoding::V2.index_of("0", '.', 0), Some(vec![]));
        assert_eq!(ChunkKeyEncoding::V2.index_of("0", '.', 1), Some(vec![0]));

        // Not chunk keys: the wrong rank, no prefix, a leading zero, a sign, an
        // empty position, a metadata document, the other encoding's prefix,
        // and a position past `u64`.
        let d = ChunkKeyEncoding::Default;
        assert_eq!(d.index_of("c/1/0", '/', 3), None);
        assert_eq!(d.index_of("1/0", '/', 2), None);
        assert_eq!(d.index_of("c/01/0", '/', 2), None);
        assert_eq!(d.index_of("c/+1/0", '/', 2), None);
        assert_eq!(d.index_of("c//0", '/', 2), None);
        let v2 = ChunkKeyEncoding::V2;
        assert_eq!(v2.index_of(".zarray", '.', 1), None);
        assert_eq!(v2.index_of("c.1.0", '.', 2), None);
        assert_eq!(v2.index_of("18446744073709551616", '.', 1), None);
    }

    /// The two encodings spell one grid two ways. Pinned against the values
    /// the reference implementation emits, read off its own encoders rather
    /// than out of prose about the specification.
    #[test]
    fn the_two_encodings_spell_one_index_two_ways() {
        assert_eq!(ChunkKeyEncoding::V2.key(&[1, 0], '.'), "1.0");
        assert_eq!(ChunkKeyEncoding::Default.key(&[1, 0], '/'), "c/1/0");
        // The separator is the array's, not the encoding's, once one is stated.
        assert_eq!(ChunkKeyEncoding::Default.key(&[1, 0], '.'), "c.1.0");
        assert_eq!(ChunkKeyEncoding::V2.key(&[3], '/'), "3");
    }

    /// The default separator is a property of the *encoding*. An array naming
    /// `v2` and no separator means `.`, even though the encoding beside it in
    /// the same specification would have meant `/`.
    #[test]
    fn each_encoding_has_its_own_default_separator() {
        assert_eq!(ChunkKeyEncoding::Default.default_separator(), '/');
        assert_eq!(ChunkKeyEncoding::V2.default_separator(), '.');
    }

    /// The zero-dimensional cases, which are not what the pattern suggests and
    /// are the reason this is a table rather than a join.
    #[test]
    fn a_zero_dimensional_array_has_one_chunk_with_a_name_of_its_own() {
        assert_eq!(ChunkKeyEncoding::Default.key(&[], '/'), "c");
        assert_eq!(ChunkKeyEncoding::V2.key(&[], '.'), "0");
    }

    /// Only the two separators the conventions use, so a key built here always
    /// has a chance of finding an object.
    #[test]
    fn a_separator_outside_the_conventions_is_refused() {
        assert_eq!(ChunkKeyEncoding::separator_from_str("."), Ok('.'));
        assert_eq!(ChunkKeyEncoding::separator_from_str("/"), Ok('/'));
        assert!(matches!(
            ChunkKeyEncoding::separator_from_str("-"),
            Err(ArrayError::BadSeparator { found }) if found == "-"
        ));
        assert!(ChunkKeyEncoding::separator_from_str("").is_err());
    }

    /// A ragged edge rounds up: the grid has to cover the array, and the last
    /// chunk is stored full-size regardless.
    #[test]
    fn the_grid_covers_a_shape_that_is_not_a_multiple_of_the_chunk() {
        let grid = ChunkGrid::new(vec![7, 10], vec![3, 4]).unwrap();
        assert_eq!(grid.grid_shape(), vec![3, 3]);
        assert_eq!(grid.chunk_containing(&[6, 9]).unwrap(), vec![2, 2]);
        // There is no chunk past the last one.
        assert!(grid.chunk_extent(&[3, 0]).is_err());
    }

    /// The trim at a ragged edge. A reader that took the chunk shape here
    /// would read padding as data.
    #[test]
    fn a_ragged_edge_chunk_reports_how_much_of_it_is_real() {
        let grid = ChunkGrid::new(vec![7, 10], vec![3, 4]).unwrap();
        // Interior chunks are full.
        assert_eq!(grid.chunk_extent(&[0, 0]).unwrap(), vec![3, 4]);
        assert_eq!(grid.chunk_extent(&[1, 1]).unwrap(), vec![3, 4]);
        // 7 = 3 + 3 + 1, so the last row of chunks holds one element.
        assert_eq!(grid.chunk_extent(&[2, 0]).unwrap(), vec![1, 4]);
        // 10 = 4 + 4 + 2, so the last column holds two.
        assert_eq!(grid.chunk_extent(&[0, 2]).unwrap(), vec![3, 2]);
        // The far corner is ragged on both axes at once.
        assert_eq!(grid.chunk_extent(&[2, 2]).unwrap(), vec![1, 2]);

        // An array that divides evenly is never trimmed.
        let even = ChunkGrid::new(vec![4, 6], vec![2, 3]).unwrap();
        for index in [[0, 0], [0, 1], [1, 0], [1, 1]] {
            assert_eq!(even.chunk_extent(&index).unwrap(), vec![2, 3]);
        }
    }

    /// A region ending exactly on a chunk boundary must not pull in the chunk
    /// after it — the off-by-one that fetches twice the bytes it needs.
    #[test]
    fn a_region_covers_the_chunks_it_touches_and_no_more() {
        let grid = ChunkGrid::new(vec![4, 6], vec![2, 3]).unwrap();

        assert_eq!(
            grid.chunks_covering(&[0..2, 0..3]).unwrap(),
            vec![vec![0, 0]]
        );
        assert_eq!(
            grid.chunks_covering(&[0..2, 0..4]).unwrap(),
            vec![vec![0, 0], vec![0, 1]]
        );
        assert_eq!(
            grid.chunks_covering(&[0..4, 0..6]).unwrap(),
            vec![vec![0, 0], vec![0, 1], vec![1, 0], vec![1, 1]]
        );
        assert!(grid.chunks_covering(&[0..0, 0..6]).unwrap().is_empty());
        assert!(grid.chunks_covering(&[0..5, 0..6]).is_err());
    }

    /// A range that starts after it ends is refused on any axis, an axis
    /// after an empty one included, and before the rank is (#2748). One that
    /// starts where it ends is empty.
    #[test]
    // The regions are written backward on purpose.
    #[allow(clippy::reversed_empty_ranges, clippy::single_range_in_vec_init)]
    fn a_region_that_runs_backward_is_refused_on_any_axis() {
        let grid = ChunkGrid::new(vec![4, 6], vec![2, 3]).unwrap();
        let backward = |axis, start, end| ArrayError::RangeRunsBackward { axis, start, end };
        assert_eq!(grid.chunks_covering(&[3..1, 0..6]), Err(backward(0, 3, 1)));
        assert_eq!(grid.chunks_covering(&[0..4, 5..2]), Err(backward(1, 5, 2)));
        assert_eq!(grid.chunks_covering(&[2..2, 5..2]), Err(backward(1, 5, 2)));
        assert_eq!(grid.chunks_covering(&[3..1]), Err(backward(0, 3, 1)));
        assert_eq!(
            backward(1, 5, 2).to_string(),
            "the range 5..2 on axis 1 runs backward: it starts after it ends"
        );
        for empty in [[2..2, 0..6], [0..4, 6..6], [4..4, 0..0]] {
            assert!(
                grid.chunks_covering(&empty).unwrap().is_empty(),
                "{empty:?}"
            );
        }
    }

    /// The reader's form of the same refusal: `InvalidRequest`, worded as
    /// the grid words it, and not a failure of the source (#2748).
    #[test]
    // The regions are written backward on purpose.
    #[allow(clippy::reversed_empty_ranges, clippy::single_range_in_vec_init)]
    fn a_reader_refuses_a_backward_range_as_the_callers_request() {
        for (region, said) in [
            (vec![3..1, 0..6], "the range 3..1 on axis 0 runs backward"),
            (vec![0..4, 5..2], "the range 5..2 on axis 1 runs backward"),
            (
                vec![0..0, 9..2, 1..0],
                "the range 9..2 on axis 1 runs backward",
            ),
        ] {
            let err = check_region_runs_forward(&region).unwrap_err();
            match &err {
                crate::FieldglassError::InvalidRequest { detail, .. } => {
                    assert!(detail.starts_with(said), "{detail}");
                }
                other => panic!("not InvalidRequest: {other:?}"),
            }
            assert!(!err.is_source_failure());
        }
        for region in [
            vec![],
            vec![0..0],
            vec![2..2, 0..6],
            vec![0..u64::MAX, 5..5],
        ] {
            assert!(check_region_runs_forward(&region).is_ok(), "{region:?}");
        }
    }

    /// A chunk extent of zero is a division by zero, and arrives from a
    /// document rather than from a caller.
    #[test]
    fn a_zero_chunk_extent_is_refused_at_construction() {
        assert!(matches!(
            ChunkGrid::new(vec![4, 6], vec![2, 0]),
            Err(ArrayError::ZeroChunkExtent { axis: 1 })
        ));
        assert!(matches!(
            ChunkGrid::new(vec![4, 6], vec![2]),
            Err(ArrayError::RankMismatch {
                shape: 2,
                chunks: 1
            })
        ));
    }

    /// A region is counted before it is built. The shape comes out of metadata
    /// somebody else wrote, so "how many chunks is that" is an untrusted
    /// number, and the list this would otherwise allocate is measured in
    /// terabytes.
    #[test]
    fn an_enormous_region_is_refused_rather_than_allocated() {
        let grid = ChunkGrid::new(vec![1_000_000, 1_000_000], vec![1, 1]).unwrap();
        assert_eq!(grid.grid_shape(), vec![1_000_000, 1_000_000]);
        assert!(matches!(
            grid.chunks_covering(&[0..1_000_000, 0..1_000_000]),
            Err(ArrayError::RegionTooLarge { .. })
        ));
        // Neither axis alone is over the cap, so a check that looked at one
        // span at a time would have let this through.
        assert!(grid.chunks_covering(&[0..1_000_000, 0..1]).is_ok());

        // The product of the spans wraps a `u64` long before it exhausts
        // memory, so the count is checked and not merely compared.
        let wide = ChunkGrid::new(vec![u64::MAX, u64::MAX, u64::MAX], vec![1, 1, 1]).unwrap();
        assert!(matches!(
            wide.chunks_covering(&[0..u64::MAX, 0..u64::MAX, 0..u64::MAX]),
            Err(ArrayError::RegionTooLarge { .. })
        ));

        // A region inside the cap is still planned.
        let ordinary = ChunkGrid::new(vec![64, 64], vec![1, 1]).unwrap();
        assert_eq!(
            ordinary.chunks_covering(&[0..64, 0..64]).unwrap().len(),
            4096
        );
    }

    /// Every entry point refuses a rank the array does not have, before it
    /// indexes anything.
    #[test]
    fn a_wrong_rank_is_refused_by_every_entry_point() {
        let grid = ChunkGrid::new(vec![4, 6], vec![2, 3]).unwrap();
        assert!(matches!(
            grid.chunk_containing(&[0]),
            Err(ArrayError::WrongRank {
                expected: 2,
                found: 1
            })
        ));
        assert!(matches!(
            grid.chunk_extent(&[0, 0, 0]),
            Err(ArrayError::WrongRank { expected: 2, .. })
        ));
        // Three axes against a two-axis grid. Too *many* rather than too few,
        // because a single-element array of `Range` reads to clippy as a
        // `vec![start..end]` that meant to be a range; the property under test
        // is the same either way.
        assert!(matches!(
            grid.chunks_covering(&[0..1, 0..1, 0..1]),
            Err(ArrayError::WrongRank {
                expected: 2,
                found: 3
            })
        ));
    }

    /// A zero-length axis is a legal array with no chunks on it, which is a
    /// different thing from a zero chunk extent.
    #[test]
    fn an_empty_axis_holds_no_chunks_and_is_not_an_error() {
        let grid = ChunkGrid::new(vec![0, 6], vec![2, 3]).unwrap();
        assert_eq!(grid.grid_shape(), vec![0, 2]);
        assert!(grid.chunks_covering(&[0..0, 0..6]).unwrap().is_empty());
    }

    /// The grid checks an index before spelling it, which the encoding alone
    /// cannot do.
    #[test]
    fn spelling_a_key_through_the_grid_checks_it_against_the_grid() {
        let grid = ChunkGrid::new(vec![4, 6], vec![2, 3]).unwrap();
        assert_eq!(
            grid.chunk_key(&[1, 1], ChunkKeyEncoding::V2, '.').unwrap(),
            "1.1"
        );
        assert!(matches!(
            grid.chunk_key(&[2, 0], ChunkKeyEncoding::V2, '.'),
            Err(ArrayError::ChunkIndexOutOfRange {
                axis: 0,
                index: 2,
                extent: 2
            })
        ));
        // The encoding on its own still spells anything, which is what a
        // writer naming a chunk it is creating needs.
        assert_eq!(ChunkKeyEncoding::V2.key(&[2, 0], '.'), "2.0");
    }

    // ── The dataset structure types (#678) ──────────────────────────────────

    fn packed_attributes() -> Vec<Attribute> {
        vec![
            Attribute::number("scale_factor", 0.0625),
            Attribute::number("add_offset", 250.0),
            Attribute::number("_FillValue", -9999.0),
            Attribute::numbers("valid_range", vec![0.0, 10000.0]),
            Attribute::text("units", "kelvin"),
        ]
    }

    /// The three steps in the order that matters. Testing the order is the
    /// point: applying the transform first compares a physical value against a
    /// packed threshold and throws away good data, and every number below is
    /// still finite either way, so only the order distinguishes them.
    #[test]
    fn cf_masks_then_bounds_then_scales() {
        let cf = CfUnpacking::from_attributes(&packed_attributes());

        // In range: 250 * 0.0625 + 250.
        assert_eq!(cf.value(250.0), Some(265.625));
        // The bounds are inclusive and in packed units.
        assert_eq!(cf.value(0.0), Some(250.0));
        assert_eq!(cf.value(10000.0), Some(875.0));
        // Outside them, either side.
        assert_eq!(cf.value(-50.0), None);
        assert_eq!(cf.value(15000.0), None);
        // The sentinel, which is itself outside the range — masked either way,
        // but by the first rule.
        assert_eq!(cf.value(-9999.0), None);
        assert!(cf.is_fill(-9999.0));

        // Had the transform run first, 15000 would have become 1187.5 and been
        // compared against a packed 10000 — and survived.
        assert!(
            15000.0 * cf.scale() + cf.offset() < 10000.0,
            "this fixture only tests the ordering if the scaled value is inside \
             the packed bound"
        );
    }

    /// A plane keeps its absent cells absent, and the no-op case is untouched.
    #[test]
    fn cf_over_a_plane_preserves_absence() {
        let cf = CfUnpacking::from_attributes(&packed_attributes());
        let packed = [Some(0.0), None, Some(250.0), Some(-9999.0), Some(15000.0)];
        assert_eq!(
            cf.apply(&packed),
            [Some(250.0), None, Some(265.625), None, None]
        );

        let identity = CfUnpacking::from_attributes(&[Attribute::text("units", "K")]);
        assert!(identity.is_identity());
        assert_eq!(identity.apply(&packed), packed);
    }

    /// A `NaN` sentinel masks a `NaN` cell, whatever its bits, and nothing
    /// else (#1980). No `NaN` equals another, so `==` alone masked nothing.
    #[test]
    fn a_nan_sentinel_masks_every_nan() {
        let cf = CfUnpacking::from_attributes(&[Attribute::number("_FillValue", f64::NAN)]);
        let other_nan = f64::from_bits(f64::NAN.to_bits() ^ 1);
        assert!(other_nan.is_nan());
        for nan in [f64::NAN, -f64::NAN, other_nan] {
            assert!(cf.is_fill(nan));
            assert_eq!(cf.value(nan), None);
        }
        assert!(!cf.is_fill(0.0));
        assert_eq!(cf.value(1.5), Some(1.5));
        // A finite sentinel still does not mask a NaN.
        let finite = CfUnpacking::from_attributes(&[Attribute::number("_FillValue", -9999.0)]);
        assert!(!finite.is_fill(f64::NAN));
        assert_eq!(
            cf.apply(&[Some(f64::NAN), Some(2.0), None]),
            [None, Some(2.0), None]
        );
    }

    /// `_Unsigned = "true"` on a signed integer reads its stored bits as
    /// unsigned, sentinels and bounds included, and only there (#2550). The
    /// numbers are netCDF4-python 1.7.4's for the same attributes
    /// (`tests/fixtures/NOTICE.md`, the `_Unsigned` fixtures).
    #[test]
    fn an_unsigned_flag_views_values_sentinels_and_bounds() {
        let flag = || Attribute::text("_Unsigned", "true");
        let short = ElementType::Int(16);
        let plain = CfUnpacking::from_typed_attributes(&short, &[flag()]);
        assert!(!plain.is_identity());
        assert_eq!(
            plain.apply(&[Some(-32767.0), Some(-1.0), Some(1.0), None]),
            [Some(32769.0), Some(65535.0), Some(1.0), None]
        );
        // A sentinel stated in the stored type is viewed too.
        let fill = CfUnpacking::from_typed_attributes(
            &short,
            &[flag(), Attribute::number("_FillValue", -1.0)],
        );
        assert_eq!(fill.fill_values(), [-1.0]);
        assert!(fill.is_fill(-1.0));
        assert_eq!(fill.value(-1.0), None);
        // A `valid_range` of 1 and -3 is 1 to 65533, ordered after the view.
        let range = CfUnpacking::from_typed_attributes(
            &short,
            &[flag(), Attribute::numbers("valid_range", vec![1.0, -3.0])],
        );
        assert_eq!(range.valid_range(), Some([1.0, 65533.0]));
        assert_eq!(
            range.apply(&[Some(-2.0), Some(-3.0), Some(1.0), Some(0.0)]),
            [None, Some(65533.0), Some(1.0), None]
        );
        // Each bound alone.
        let low = CfUnpacking::from_typed_attributes(
            &short,
            &[flag(), Attribute::number("valid_min", 2.0)],
        );
        assert_eq!(low.value(1.0), None);
        assert_eq!(low.value(-3.0), Some(65533.0));
        let high = CfUnpacking::from_typed_attributes(
            &short,
            &[flag(), Attribute::number("valid_max", -3.0)],
        );
        assert_eq!(high.value(-2.0), None);
        assert_eq!(high.value(-3.0), Some(65533.0));
        // Scaled after the view.
        let packed = CfUnpacking::from_typed_attributes(
            &short,
            &[
                flag(),
                Attribute::number("scale_factor", 0.5),
                Attribute::number("add_offset", 10.0),
            ],
        );
        assert_eq!(packed.value(-1.0), Some(32777.5));
        // Every width, to its own modulus.
        for (width, stored, unsigned) in [
            (8, -127.0, 129.0),
            (32, -1.0, 4_294_967_295.0),
            (64, -2.0, 18_446_744_073_709_551_614_u64 as f64),
        ] {
            let rule = CfUnpacking::from_typed_attributes(&ElementType::Int(width), &[flag()]);
            assert_eq!(rule.value(stored), Some(unsigned), "width {width}");
        }
        // The signed minimum is the middle of the unsigned range.
        assert_eq!(plain.value(-32768.0), Some(32768.0));
        assert_eq!(plain.value(32767.0), Some(32767.0));
        // A bound that is no value of the stored type is not used, as
        // netCDF4-python does not use it: 65534 and -40000 on a `short`. A
        // sentinel stated as the unsigned value of a stored one, 65534, is
        // that stored value, -2 (#2718); any other is kept as stated, and
        // matches no stored value (#2570).
        let wide = CfUnpacking::from_typed_attributes(
            &short,
            &[
                flag(),
                Attribute::numbers("missing_value", vec![65534.0, -40000.0, -0.5]),
                Attribute::number("valid_min", 65534.0),
                Attribute::number("valid_max", -40000.0),
            ],
        );
        assert_eq!(wide.fill_values(), [-2.0, -40000.0, -0.5]);
        assert_eq!(wide.value(-2.0), None);
        assert_eq!(wide.value(-3.0), Some(65533.0));
        assert_eq!(wide.value(0.0), Some(0.0));
        assert_eq!(wide.valid_range(), None);
        // 32768 is the first value past a `short`, so a `valid_max` of it is
        // not used either, where taken as stated it would mask every value
        // whose top bit is set.
        let edge = CfUnpacking::from_typed_attributes(
            &short,
            &[flag(), Attribute::number("valid_max", 32768.0)],
        );
        assert_eq!(edge.value(-1.0), Some(65535.0));
    }

    /// A bound outside an integer array's stored range is not used, signed,
    /// unsigned or `_Unsigned` alike, and each entry that is no value of the
    /// type is listed once (#2570). netCDF4-python 1.7.4 ignores the same
    /// entries ("cannot be safely cast").
    #[test]
    fn a_bound_outside_the_stored_type_is_not_used() {
        let short = ElementType::Int(16);
        // Taken as stated, a `valid_min` of 40000 masks every `short`, and a
        // `valid_max` of -40000 too.
        for (name, value) in [("valid_min", 40000.0), ("valid_max", -40000.0)] {
            let rule =
                CfUnpacking::from_typed_attributes(&short, &[Attribute::number(name, value)]);
            assert_eq!(rule.value(7.0), Some(7.0), "{name}");
            assert!(rule.is_identity(), "{name}");
            let unsigned = CfUnpacking::from_typed_attributes(
                &short,
                &[
                    Attribute::text("_Unsigned", "true"),
                    Attribute::number(name, value),
                ],
            );
            assert_eq!(unsigned.value(7.0), Some(7.0), "{name} _Unsigned");
        }
        // One end of a `valid_range` past the type: the range is not used
        // at all, as netCDF4-python does not use it, and the separate
        // bounds are read in its place.
        let range = CfUnpacking::from_typed_attributes(
            &short,
            &[Attribute::numbers("valid_range", vec![40000.0, 1.0])],
        );
        assert_eq!(range.value(0.0), Some(0.0));
        assert!(range.is_identity());
        let fallback = CfUnpacking::from_typed_attributes(
            &short,
            &[
                Attribute::numbers("valid_range", vec![1.0, 40000.0]),
                Attribute::number("valid_min", 2.0),
                Attribute::number("valid_max", 32768.0),
            ],
        );
        assert_eq!(fallback.value(1.0), None);
        assert_eq!(fallback.value(32767.0), Some(32767.0));
        // The ends of the range are values: kept. A fraction is no value
        // of an integer type, and nor is a `NaN` or an infinity.
        let edge = CfUnpacking::from_typed_attributes(
            &short,
            &[Attribute::numbers("valid_range", vec![-32768.0, 32767.0])],
        );
        assert_eq!(edge.valid_range(), Some([-32768.0, 32767.0]));
        // Stated either way round.
        let reversed = CfUnpacking::from_typed_attributes(
            &short,
            &[Attribute::numbers("valid_range", vec![10.0, 1.0])],
        );
        assert_eq!(
            reversed.apply(&[Some(0.0), Some(5.0), Some(11.0)]),
            [None, Some(5.0), None]
        );
        for value in [0.5, f64::NEG_INFINITY] {
            let rule = CfUnpacking::from_typed_attributes(
                &short,
                &[Attribute::number("valid_min", value)],
            );
            assert_eq!(rule.value(0.0), Some(0.0), "{value}");
        }
        let nan = CfUnpacking::from_typed_attributes(
            &short,
            &[
                Attribute::text("_Unsigned", "true"),
                Attribute::number("valid_max", f64::NAN),
            ],
        );
        assert_eq!(nan.value(-1.0), Some(65535.0));
        // An unsigned type's range starts at 0.
        let ushort = ElementType::Uint(16);
        let low =
            CfUnpacking::from_typed_attributes(&ushort, &[Attribute::number("valid_max", -1.0)]);
        assert_eq!(low.value(5.0), Some(5.0));
        let top =
            CfUnpacking::from_typed_attributes(&ushort, &[Attribute::number("valid_min", 65536.0)]);
        assert_eq!(top.value(65535.0), Some(65535.0));
        let kept =
            CfUnpacking::from_typed_attributes(&ushort, &[Attribute::number("valid_min", 65535.0)]);
        assert_eq!(kept.value(65534.0), None);
        // A float's bound past its range is not used: netCDF4-python masks
        // nothing for a `double` `valid_min` of 1e40.
        let float = ElementType::Float(32);
        for (name, value) in [("valid_min", 1e40), ("valid_max", -1e40)] {
            let rule =
                CfUnpacking::from_typed_attributes(&float, &[Attribute::number(name, value)]);
            assert_eq!(rule.value(1.0), Some(1.0), "{name}");
        }
        // One just past it that rounds to the largest float is that float
        // (#2717), so a `valid_range` with it for an end is used.
        let max = f64::from(f32::MAX);
        let ranged = CfUnpacking::from_typed_attributes(
            &float,
            &[Attribute::numbers(
                "valid_range",
                vec![-3.402_823_466_385_29e38, 10.0],
            )],
        );
        assert_eq!(ranged.value(-max), Some(-max));
        assert_eq!(ranged.value(20.0), None);
        // An infinite end is no overflow: it is a `float`, and the range is
        // used.
        let open = CfUnpacking::from_typed_attributes(
            &float,
            &[Attribute::numbers(
                "valid_range",
                vec![f64::NEG_INFINITY, 10.0],
            )],
        );
        assert_eq!(open.value(-max), Some(-max));
        assert_eq!(open.value(20.0), None);
        // One inside its range that is no float is read as the nearest
        // float, so the stored float 1.1 is inside a `double` `valid_max` of
        // 1.1, which it is past as an `f64`.
        let stored = f64::from(1.1_f32);
        let narrowed =
            CfUnpacking::from_typed_attributes(&float, &[Attribute::number("valid_max", 1.1)]);
        assert_eq!(narrowed.value(stored), Some(stored));
        assert_eq!(narrowed.value(f64::from(1.1000001_f32)), None);
        let range = CfUnpacking::from_typed_attributes(
            &float,
            &[Attribute::numbers("valid_range", vec![0.1, 1.1])],
        );
        assert_eq!(range.valid_range(), Some([f64::from(0.1_f32), stored]));
        // A double's bounds are kept, whatever they are.
        let double = CfUnpacking::from_typed_attributes(
            &ElementType::Float(64),
            &[Attribute::number("valid_min", 1e40)],
        );
        assert_eq!(double.value(1.0), None);
    }

    /// A netCDF reader's `byte` whose valid range is one of unsigned bytes
    /// is read as unsigned, its range as unsigned values (#2570). NUG
    /// Appendix A: a bound has "the type of its variable (except that for
    /// byte data, these can be of a signed integral type to specify the
    /// intended range)", and `valid_min` 0 with `valid_max` 255 says a byte
    /// stores "only non-negative values". The range read is decided first:
    /// any other bound past a byte is no value of it and flips nothing.
    /// netCDF4-python 1.7.4 reads no byte as unsigned by its range.
    #[test]
    fn a_byte_with_an_unsigned_range_reads_as_unsigned() {
        let byte = ElementType::Int(8);
        let read = |attributes: &[Attribute], values: &[f64]| {
            let values: Vec<Option<f64>> = values.iter().copied().map(Some).collect();
            CfUnpacking::from_nug_attributes(&byte, attributes).apply(&values)
        };
        let listed = |attributes: &[Attribute]| {
            CfUnpacking::out_of_type_nug(&byte, attributes)
                .iter()
                .map(|e| (e.attribute(), e.stated()))
                .collect::<Vec<_>>()
        };
        let range = |a: f64, b: f64| Attribute::numbers("valid_range", vec![a, b]);
        let min = |v: f64| Attribute::number("valid_min", v);
        let max = |v: f64| Attribute::number("valid_max", v);
        let held = [-50.0, -1.0, 5.0];

        // 0 to 255, as GDAL's netCDF driver writes it: nothing is masked.
        let full = [range(0.0, 255.0)];
        assert_eq!(
            read(&full, &[0.0, 1.0, -1.0, -128.0]),
            [Some(0.0), Some(1.0), Some(255.0), Some(128.0)]
        );
        assert_eq!(
            CfUnpacking::from_nug_attributes(&byte, &full).valid_range(),
            Some([0.0, 255.0])
        );
        assert!(listed(&full).is_empty());
        // 0 to 200 masks the stored bytes above 200 unsigned.
        assert_eq!(read(&[range(0.0, 200.0)], &held), [None, None, Some(5.0)]);
        // A `valid_min` and `valid_max` pair alike.
        assert_eq!(
            read(&[min(10.0), max(200.0)], &[9.0, 10.0, -56.0, -55.0]),
            [None, Some(10.0), Some(200.0), None]
        );
        // Stated high end first.
        assert_eq!(read(&[range(200.0, 0.0)], &held), [None, None, Some(5.0)]);
        // A high end below 128 is a signed range, and one past 255 or a
        // fraction is no unsigned one: the bytes stay signed.
        assert_eq!(read(&[range(0.0, 100.0)], &held), [None, None, Some(5.0)]);
        for high in [300.0, 200.5] {
            assert_eq!(read(&[range(0.0, high)], &held), held.map(Some), "{high}");
            assert_eq!(listed(&[range(0.0, high)]), [("valid_range", high)]);
        }
        let fraction = [range(0.5, 200.0)];
        assert_eq!(read(&fraction, &held), held.map(Some));
        assert_eq!(
            listed(&fraction),
            [("valid_range", 0.5), ("valid_range", 200.0)]
        );
        // 127 is the last byte the same either way.
        assert_eq!(
            read(&[range(127.0, 255.0)], &[126.0, 127.0, -128.0]),
            [None, Some(127.0), Some(128.0)]
        );

        // The range read is a byte range: a `valid_max` of 200 beside it is
        // not read, and flips nothing.
        let beside = [range(-100.0, 100.0), max(200.0)];
        assert_eq!(read(&beside, &held), held.map(Some));
        assert!(listed(&beside).is_empty());
        // A range that is no unsigned one: the end past a byte is no value,
        // so the range is not used, and that end alone is named.
        let mixed = [range(-10.0, 200.0)];
        assert_eq!(read(&mixed, &held), held.map(Some));
        assert_eq!(listed(&mixed), [("valid_range", 200.0)]);
        // A bound alone is no range.
        let alone = [min(200.0)];
        assert_eq!(read(&alone, &held), held.map(Some));
        assert_eq!(listed(&alone), [("valid_min", 200.0)]);
        // A pair whose low end is below 0: the high end is no value, and
        // the low end is used.
        let below = [min(-1.0), max(255.0)];
        assert_eq!(read(&below, &held), [None, Some(-1.0), Some(5.0)]);
        assert_eq!(listed(&below), [("valid_max", 255.0)]);
        // A pair the wrong way round is no range either.
        let reversed = [min(300.0), max(255.0)];
        assert_eq!(read(&reversed, &held), held.map(Some));
        assert_eq!(
            listed(&reversed),
            [("valid_min", 300.0), ("valid_max", 255.0)]
        );

        // A `valid_range` that is no range of bytes beside a pair of unsigned
        // ones, which the NUG forbids stating together: the range is not
        // used, named by its end past a byte, and the pair is read.
        let both = [range(0.0, 300.0), min(0.0), max(255.0)];
        assert_eq!(read(&both, &held), [Some(206.0), Some(255.0), Some(5.0)]);
        assert_eq!(listed(&both), [("valid_range", 300.0)]);
        // A range of bytes is read, signed, and the pair is not.
        let signed = [range(-10.0, 100.0), min(0.0), max(255.0)];
        assert_eq!(read(&signed, &held), [None, Some(-1.0), Some(5.0)]);
        assert!(listed(&signed).is_empty());
        // The sentinels still match the stored bytes: a `_FillValue` of -1
        // is the stored 0xFF, and a `missing_value` of -128 the stored 0x80.
        assert_eq!(
            read(
                &[
                    range(0.0, 255.0),
                    Attribute::number("_FillValue", -1.0),
                    Attribute::number("missing_value", -128.0),
                ],
                &[0.0, -1.0, -128.0, -127.0],
            ),
            [Some(0.0), None, None, Some(129.0)]
        );

        // A rule with no NUG exception, as a Zarr store's, whose numbers
        // carry no type: 255 is no byte, and the range is not used.
        let typed = CfUnpacking::from_typed_attributes(&byte, &full);
        assert_eq!(typed.value(-1.0), Some(-1.0));
        assert_eq!(CfUnpacking::out_of_type(&byte, &full).len(), 1);
        // Under `_Unsigned`, stated `true` or not, the bounds are in the
        // stored type, so 255 is no value; and a `short` is no byte.
        for flag in ["true", "false"] {
            let flagged = [Attribute::text("_Unsigned", flag), range(0.0, 255.0)];
            assert_eq!(listed(&flagged).len(), 1, "{flag}");
        }
        let short = CfUnpacking::from_nug_attributes(&ElementType::Int(16), &full);
        assert_eq!(short.value(-1.0), None);
    }

    /// The type a rule reads values as (#2561): the unsigned one of the same
    /// width under `_Unsigned`, an unsigned byte for a NUG byte range, and
    /// none otherwise, as the rule's own `value` reads them.
    #[test]
    fn a_rule_names_the_unsigned_type_it_reads_values_as() {
        let flag = [Attribute::text("_Unsigned", "true")];
        for width in [8u8, 16, 32, 64] {
            let rule = CfUnpacking::from_typed_attributes(&ElementType::Int(width), &flag);
            assert_eq!(rule.unsigned_type(), Some(ElementType::Uint(width)));
            assert_eq!(rule.value(-1.0), Some(2f64.powi(i32::from(width)) - 1.0));
        }
        let off = [Attribute::text("_Unsigned", "false")];
        let short = ElementType::Int(16);
        assert_eq!(
            CfUnpacking::from_typed_attributes(&short, &off).unsigned_type(),
            None
        );
        assert_eq!(
            CfUnpacking::from_typed_attributes(&short, &[]).unsigned_type(),
            None
        );
        // On a type that is already unsigned, or a float, it changes nothing.
        for other in [ElementType::Uint(16), ElementType::Float(32)] {
            assert_eq!(
                CfUnpacking::from_typed_attributes(&other, &flag).unsigned_type(),
                None
            );
        }
        // A byte read as unsigned by its range, by the NUG rule only.
        let byte = ElementType::Int(8);
        let range = [Attribute::numbers("valid_range", vec![0.0, 255.0])];
        assert_eq!(
            CfUnpacking::from_nug_attributes(&byte, &range).unsigned_type(),
            Some(ElementType::Uint(8))
        );
        assert_eq!(
            CfUnpacking::from_typed_attributes(&byte, &range).unsigned_type(),
            None
        );
        // A rule that knows no element type reads nothing as unsigned.
        assert_eq!(CfUnpacking::from_attributes(&flag).unsigned_type(), None);
    }

    /// The range test the netCDF decode shares with the rule (#2596): a
    /// `valid_range` with a `NaN` end is no range, so `valid_min` and
    /// `valid_max` decide, as the rule reads them; and only its first two
    /// entries are read.
    #[test]
    fn the_unsigned_byte_range_test_reads_the_range_the_rule_reads() {
        let nan = f64::NAN;
        assert!(nug_unsigned_byte_range(&[0.0, 255.0], &[], &[]));
        assert!(!nug_unsigned_byte_range(&[nan, 200.0], &[], &[]));
        assert!(!nug_unsigned_byte_range(&[200.0, nan], &[], &[]));
        assert!(nug_unsigned_byte_range(&[nan, 200.0], &[0.0], &[255.0]));
        assert!(!nug_unsigned_byte_range(&[0.0, 100.0], &[0.0], &[255.0]));
        assert!(nug_unsigned_byte_range(&[0.0, 255.0, 7.0], &[], &[]));
        assert!(!nug_unsigned_byte_range(&[0.0, 100.0, 255.0], &[], &[]));
        assert!(!nug_unsigned_byte_range(&[255.0], &[], &[]));
        // The rule agrees: with a `NaN` end and nothing else, signed.
        let byte = ElementType::Int(8);
        let attributes = [Attribute::numbers("valid_range", vec![nan, 200.0])];
        let rule = CfUnpacking::from_nug_attributes(&byte, &attributes);
        assert_eq!(rule.value(-1.0), Some(-1.0));
        assert_eq!(rule.valid_range(), None);
    }

    #[test]
    fn every_entry_that_is_no_value_of_the_type_is_listed() {
        let listed = |element_type: &ElementType, attributes: &[Attribute]| {
            CfUnpacking::out_of_type(element_type, attributes)
                .iter()
                .map(|e| (e.attribute(), e.stated(), e.is_sentinel()))
                .collect::<Vec<_>>()
        };
        let short = ElementType::Int(16);
        assert_eq!(
            listed(
                &short,
                &[
                    Attribute::numbers("_FillValue", vec![40000.0, -1.0]),
                    Attribute::numbers("missing_value", vec![0.5, f64::INFINITY, -32768.0]),
                    Attribute::number("valid_min", -32769.0),
                    Attribute::number("valid_max", 32768.0),
                ]
            ),
            [
                ("_FillValue", 40000.0, true),
                ("missing_value", 0.5, true),
                ("missing_value", f64::INFINITY, true),
                ("valid_min", -32769.0, false),
                ("valid_max", 32768.0, false),
            ]
        );
        // A `valid_range` of two wins, so the separate bounds are not read;
        // only its first two entries are. With an entry that is no value,
        // it is not used, and the separate bounds are read.
        assert_eq!(
            listed(
                &short,
                &[
                    Attribute::numbers("valid_range", vec![1.0, 2.0, 50000.0]),
                    Attribute::number("valid_max", 32768.0),
                ]
            ),
            []
        );
        assert_eq!(
            listed(
                &short,
                &[
                    Attribute::numbers("valid_range", vec![1.0, 40000.0, 50000.0]),
                    Attribute::number("valid_max", 32768.0),
                ]
            ),
            [
                ("valid_range", 40000.0, false),
                ("valid_max", 32768.0, false)
            ]
        );
        // One entry is no range: the separate bounds are read.
        assert_eq!(
            listed(
                &short,
                &[
                    Attribute::numbers("valid_range", vec![40000.0]),
                    Attribute::numbers("valid_min", vec![1.0, 40000.0]),
                    Attribute::number("valid_max", 32768.0),
                ]
            ),
            [("valid_max", 32768.0, false)]
        );
        // A fraction is no value of an integer type, as a bound or a
        // sentinel.
        assert_eq!(
            listed(&short, &[Attribute::number("valid_max", 10.5)]),
            [("valid_max", 10.5, false)]
        );
        let nan = listed(&short, &[Attribute::number("_FillValue", f64::NAN)]);
        assert!(
            matches!(nan[..], [("_FillValue", v, true)] if v.is_nan()),
            "{nan:?}"
        );
        // Unsigned and 8-bit.
        assert_eq!(
            listed(
                &ElementType::Uint(8),
                &[Attribute::number("_FillValue", -1.0)]
            ),
            [("_FillValue", -1.0, true)]
        );
        assert_eq!(
            listed(
                &ElementType::Int(8),
                &[Attribute::number("missing_value", 128.0)]
            ),
            [("missing_value", 128.0, true)]
        );
        // 64 bits, compared in `f64`: i64::MAX widens to 2^63, which is
        // taken as in the range, and the next `f64` above it is not.
        let long = ElementType::Int(64);
        assert!(listed(&long, &[Attribute::number("_FillValue", i64::MAX as f64)]).is_empty());
        assert_eq!(
            listed(
                &long,
                &[Attribute::number("_FillValue", 9_223_372_036_854_777_856.0)]
            ),
            [("_FillValue", 9_223_372_036_854_777_856.0, true)]
        );
        assert!(
            listed(
                &ElementType::Uint(64),
                &[Attribute::number("_FillValue", u64::MAX as f64)]
            )
            .is_empty()
        );
        // A float takes a sentinel that is one once narrowed, and a bound in
        // its range, which is read as the nearest float when it is no float.
        let float = ElementType::Float(32);
        assert_eq!(
            listed(
                &float,
                &[
                    Attribute::numbers("_FillValue", vec![1.1, 1.5, f64::NAN, 1e-46]),
                    Attribute::number("valid_max", 1e40),
                ]
            ),
            [
                ("_FillValue", 1.1, true),
                ("_FillValue", 1e-46, true),
                ("valid_max", 1e40, false)
            ]
        );
        let narrowed = CfUnpacking::out_of_type(
            &float,
            &[
                Attribute::number("valid_min", 1.5),
                Attribute::number("valid_max", 1.1),
            ],
        );
        assert_eq!(narrowed.len(), 1);
        assert_eq!(narrowed[0].read_as(), Some(f64::from(1.1_f32)));
        assert!(listed(&float, &[Attribute::number("valid_max", f64::NAN)]).is_empty());
        // A sentinel inside the range that is no float is read as the
        // nearest one, by a typed rule (#2620) and a netCDF one alike
        // (#2700).
        let tenth = f64::from(0.1_f32);
        let max = f64::from(f32::MAX);
        // Each is just past the largest float as stated and rounds to it.
        assert!(3.402_823_5e38 > max && -3.402_823_466_385_29e38 < -max);
        for (stated, read) in [
            (3.402_823_5e38, Some(max)),
            (-3.402_823_466_385_29e38, Some(-max)),
            (1e40, None),
            (-1e40, None),
        ] {
            assert_eq!(narrowed_sentinel(&float, stated), read, "{stated:e}");
        }
        let stated = [Attribute::numbers(
            "missing_value",
            vec![0.1, 1e-46, 1e40, 3.402_823_5e38, -3.402_823_466_385_29e38],
        )];
        let read_as = |entries: Vec<OutOfTypeEntry>| {
            entries
                .iter()
                .map(|e| (e.stated(), e.read_as()))
                .collect::<Vec<_>>()
        };
        for (rule, entries) in [
            (
                CfUnpacking::from_typed_attributes(&float, &stated),
                CfUnpacking::out_of_type(&float, &stated),
            ),
            (
                CfUnpacking::from_nug_attributes(&float, &stated),
                CfUnpacking::out_of_type_nug(&float, &stated),
            ),
        ] {
            assert_eq!(rule.fill_values(), [tenth, 1e-46, 1e40, max, -max]);
            assert_eq!(rule.value(tenth), None);
            // Rounding to zero, it is not read as a zero.
            assert_eq!(rule.value(0.0), Some(0.0));
            // Just past the range as stated, each rounds to the largest
            // float and is read as it (#2717); 1e40 rounds to an infinity
            // and is kept as stated.
            assert_eq!(rule.value(max), None);
            assert_eq!(rule.value(-max), None);
            assert_eq!(rule.value(f64::INFINITY), Some(f64::INFINITY));
            assert_eq!(
                read_as(entries),
                [
                    (0.1, Some(tenth)),
                    (1e-46, None),
                    (1e40, None),
                    (3.402_823_5e38, Some(max)),
                    (-3.402_823_466_385_29e38, Some(-max)),
                ]
            );
        }
        // A `double` keeps it as stated.
        let double = CfUnpacking::from_typed_attributes(&ElementType::Float(64), &stated);
        assert_eq!(
            double.fill_values(),
            [0.1, 1e-46, 1e40, 3.402_823_5e38, -3.402_823_466_385_29e38]
        );
        // A range used lists the end it narrows.
        assert_eq!(
            listed(&float, &[Attribute::numbers("valid_range", vec![1.5, 1.1])]),
            [("valid_range", 1.1, false)]
        );
        // A range not used reads neither end, so only the end that is no
        // value is listed, not the one it would have narrowed.
        assert_eq!(
            listed(
                &float,
                &[Attribute::numbers("valid_range", vec![1.1, 1e40])]
            ),
            [("valid_range", 1e40, false)]
        );
        // A double, text, and no attributes: nothing.
        assert!(
            listed(
                &ElementType::Float(64),
                &[Attribute::number("_FillValue", 1.1)]
            )
            .is_empty()
        );
        assert!(listed(&ElementType::Text, &[Attribute::number("_FillValue", 0.5)]).is_empty());
        assert!(listed(&short, &[Attribute::text("_FillValue", "x")]).is_empty());
        // `_Unsigned` reads the stored type: 65535 is no `short`, but as a
        // sentinel it is the stored -1, a repair and not listed (#2718).
        // 65536 is no value of either type.
        assert_eq!(
            listed(
                &short,
                &[
                    Attribute::text("_Unsigned", "true"),
                    Attribute::numbers("_FillValue", vec![65535.0, 65536.0]),
                    Attribute::number("valid_max", 65535.0),
                ]
            ),
            [("_FillValue", 65536.0, true), ("valid_max", 65535.0, false)]
        );
    }

    /// A sentinel stated as the unsigned value of a stored one, on a signed
    /// integer of up to 32 bits read as unsigned, is that stored value:
    /// the rule masks it, and lists it as a repair (#2718). Every other
    /// entry is read as before.
    #[test]
    fn an_unsigned_sentinel_is_read_as_the_stored_value_it_stands_for() {
        let flag = Attribute::text("_Unsigned", "true");
        let short = ElementType::Int(16);
        // The ends of the unsigned values past the signed range, per width.
        for (width, low, high) in [
            (8, 128.0, 255.0),
            (16, 32768.0, 65535.0),
            (32, 2_147_483_648.0, 4_294_967_295.0),
        ] {
            let ty = ElementType::Int(width);
            let modulus = 2f64.powi(i32::from(width));
            for v in [low, high] {
                assert_eq!(
                    unsigned_sentinel_stored(&ty, v),
                    Some(v - modulus),
                    "{width} {v}"
                );
            }
            // In the stored type, past the unsigned one, or a fraction.
            for v in [low - 1.0, -1.0, modulus, high + 0.5, low + 0.5, f64::NAN] {
                assert_eq!(unsigned_sentinel_stored(&ty, v), None, "{width} {v}");
            }
        }
        // Past 32 bits, and for any type but a signed integer, none.
        for (ty, v) in [
            (ElementType::Int(64), 18_446_744_073_709_551_615_f64),
            (ElementType::Int(64), 9_223_372_036_854_775_808_f64),
            (ElementType::Uint(16), 65535.0),
            (ElementType::Float(32), 65535.0),
        ] {
            assert_eq!(unsigned_sentinel_stored(&ty, v), None, "{ty:?}");
        }

        let attributes = [
            flag.clone(),
            Attribute::numbers("_FillValue", vec![65535.0, 70000.0]),
            Attribute::numbers("missing_value", vec![65534.0, -3.0]),
        ];
        let rule = CfUnpacking::from_typed_attributes(&short, &attributes);
        assert_eq!(rule.fill_values(), [-1.0, 70000.0, -2.0, -3.0]);
        assert_eq!(rule.value(-1.0), None);
        assert_eq!(rule.value(-2.0), None);
        assert_eq!(rule.value(-4.0), Some(65532.0));
        let repairs: Vec<_> = CfUnpacking::unsigned_sentinels(&short, &attributes)
            .iter()
            .map(|e| (e.attribute(), e.stated(), e.stored()))
            .collect();
        assert_eq!(
            repairs,
            [
                ("_FillValue", 65535.0, -1.0),
                ("missing_value", 65534.0, -2.0)
            ]
        );
        // The one entry no value of either type is the one listed so.
        let listed: Vec<_> = CfUnpacking::out_of_type(&short, &attributes)
            .iter()
            .map(|e| (e.attribute(), e.stated()))
            .collect();
        assert_eq!(listed, [("_FillValue", 70000.0)]);

        // Read as signed, nothing is repaired: no flag, `false`, a number.
        for unflagged in [
            vec![],
            vec![Attribute::text("_Unsigned", "false")],
            vec![Attribute::number("_Unsigned", 1.0)],
        ] {
            let mut attributes = unflagged;
            attributes.push(Attribute::number("missing_value", 65535.0));
            assert!(CfUnpacking::unsigned_sentinels(&short, &attributes).is_empty());
            let rule = CfUnpacking::from_typed_attributes(&short, &attributes);
            assert_eq!(rule.fill_values(), [65535.0]);
            assert_eq!(rule.value(-1.0), Some(-1.0));
        }
        // A byte read as unsigned by its range is repaired only by a netCDF
        // reader's rule, which reads it so.
        let byte = ElementType::Int(8);
        let nug = [
            Attribute::numbers("valid_range", vec![0.0, 255.0]),
            Attribute::number("missing_value", 255.0),
        ];
        assert!(CfUnpacking::unsigned_sentinels(&byte, &nug).is_empty());
        let by_range = CfUnpacking::unsigned_sentinels_nug(&byte, &nug);
        assert_eq!(by_range.len(), 1);
        assert_eq!(by_range[0].stored(), -1.0);
        assert_eq!(
            CfUnpacking::from_nug_attributes(&byte, &nug).fill_values(),
            [-1.0]
        );
        assert_eq!(
            CfUnpacking::from_typed_attributes(&byte, &nug).fill_values(),
            [255.0]
        );
    }

    #[test]
    fn an_unsigned_sentinel_s_finding_is_a_repair_naming_both_values() {
        let short = ElementType::Int(16);
        let attributes = [
            Attribute::text("_Unsigned", "true"),
            Attribute::number("missing_value", 65535.0),
        ];
        let entry = &CfUnpacking::unsigned_sentinels(&short, &attributes)[0];
        let finding = entry.finding("v", "int16");
        assert_eq!(finding.rule().id(), "netcdf.attribute.unsigned-sentinel");
        assert_eq!(finding.action(), crate::ReaderAction::Repaired);
        assert_eq!(finding.location().variable.as_deref(), Some("v"));
        assert_eq!(finding.object(), Some("attribute \"missing_value\""));
        assert_eq!(finding.found(), Some("65535"));
        assert_eq!(finding.expected(), Some("a value of int16"));
        assert_eq!(finding.used(), Some("-1"));
        assert_eq!(
            finding.message(),
            "missing_value 65535 is stated as an unsigned value on the _Unsigned int16 \"v\", \
             which is no value of its stored type; read as the stored value -1"
        );
        let root = entry.finding("", "int16");
        assert_eq!(root.location().variable, None);
        assert!(
            root.message()
                .contains("on the _Unsigned int16 array, which")
        );
        let byte = [
            Attribute::numbers("valid_range", vec![0.0, 255.0]),
            Attribute::number("_FillValue", 200.0),
        ];
        let entry = &CfUnpacking::unsigned_sentinels_nug(&ElementType::Int(8), &byte)[0];
        assert_eq!(
            entry.finding("b", "byte").message(),
            "_FillValue 200 is stated as an unsigned value on the byte \"b\", read as \
             unsigned by its valid range, which is no value of its stored type; read as the \
             stored value -56"
        );
        assert!(
            CF_RULES
                .iter()
                .any(|r| std::ptr::eq(*r, &UNSIGNED_SENTINEL))
        );
    }

    #[test]
    fn an_out_of_type_entry_s_finding_names_the_attribute_value_and_type() {
        let entries = CfUnpacking::out_of_type(
            &ElementType::Int(16),
            &[
                Attribute::number("_FillValue", 40000.0),
                Attribute::number("valid_max", 32768.0),
            ],
        );
        let fill = entries[0].finding("s", "short", Some("-32767"));
        assert_eq!(fill.rule().id(), "cf.attribute.value-of-type");
        assert_eq!(fill.action(), crate::ReaderAction::Ignored);
        assert_eq!(
            fill.message(),
            "_FillValue 40000 on the short \"s\" is no value of its type, so no stored value \
             matches it; its default fill -32767 is masked in its place"
        );
        assert_eq!(fill.found(), Some("40000"));
        assert_eq!(fill.expected(), Some("a value of short"));
        assert_eq!(fill.used(), Some("-32767"));
        assert_eq!(fill.object(), Some("attribute \"_FillValue\""));
        assert_eq!(fill.location().variable.as_deref(), Some("s"));
        let bound = entries[1].finding("g/s", "int16", None);
        assert_eq!(
            bound.message(),
            "valid_max 32768 on the int16 \"g/s\" is no value of its type, so it is not used"
        );
        assert_eq!(bound.used(), None);
        // An array with no name, at a Zarr store's root, is at no variable.
        let root = entries[1].finding("", "int16", None);
        assert_eq!(root.location().variable, None);
        assert_eq!(
            root.message(),
            "valid_max 32768 on the int16 array is no value of its type, so it is not used"
        );
        assert_eq!(
            CfUnpacking::out_of_type(
                &ElementType::Float(32),
                &[Attribute::number("_FillValue", 1e-46)]
            )[0]
            .finding("f", "float", None)
            .found(),
            Some("1e-46")
        );
        let range = CfUnpacking::out_of_type(
            &ElementType::Int(16),
            &[Attribute::numbers("valid_range", vec![1.0, 40000.0])],
        );
        let range = range[0].finding("vr", "short", None);
        assert_eq!(
            range.message(),
            "valid_range 40000 on the short \"vr\" is no value of its type, so the range is not \
             used"
        );
        assert_eq!(range.action(), crate::ReaderAction::Ignored);
        let narrowed = CfUnpacking::out_of_type(
            &ElementType::Float(32),
            &[Attribute::number("valid_max", 1.1)],
        );
        let narrowed = narrowed[0].finding("f", "float", Some("ignored"));
        assert_eq!(
            narrowed.message(),
            "valid_max 1.1 on the float \"f\" is no value of its type; it is read as the \
             nearest float, 1.100000023841858"
        );
        assert_eq!(narrowed.action(), crate::ReaderAction::Repaired);
        assert_eq!(narrowed.used(), Some("1.100000023841858"));
    }

    /// A 64-bit `_Unsigned` array compares its sentinels and bounds with the
    /// stored values, so each is exact: viewed in `f64` first, every value
    /// from 2^64 - 1 down to about 2^64 - 1024 is one number (#2550).
    #[test]
    fn a_64_bit_unsigned_rule_compares_stored_values_exactly() {
        let flag = Attribute::text("_Unsigned", "true");
        let long = ElementType::Int(64);
        let top = 18_446_744_073_709_551_616.0;
        let fill = CfUnpacking::from_typed_attributes(
            &long,
            &[flag.clone(), Attribute::number("_FillValue", -1.0)],
        );
        assert_eq!(fill.value(-1.0), None);
        assert_eq!(fill.value(-2.0), Some(top));
        assert_eq!(fill.value(-100.0), Some(top));
        assert_eq!(fill.value(2.0), Some(2.0));
        // `valid_max` -3, 2^64 - 3: 2^64 - 1 and 2^64 - 2 are past it.
        let high = CfUnpacking::from_typed_attributes(
            &long,
            &[flag.clone(), Attribute::number("valid_max", -3.0)],
        );
        assert_eq!(high.value(-1.0), None);
        assert_eq!(high.value(-2.0), None);
        assert_eq!(high.value(-3.0), Some(top));
        assert_eq!(
            high.value(i64::MIN as f64),
            Some(9_223_372_036_854_775_808.0)
        );
        // `valid_range` 1 and -3 is 1 to 2^64 - 3, either way round.
        for range in [vec![1.0, -3.0], vec![-3.0, 1.0]] {
            let rule = CfUnpacking::from_typed_attributes(
                &long,
                &[flag.clone(), Attribute::numbers("valid_range", range)],
            );
            assert_eq!(rule.value(0.0), None);
            assert_eq!(rule.value(1.0), Some(1.0));
            assert_eq!(rule.value(-3.0), Some(top));
            assert_eq!(rule.value(-2.0), None);
            assert_eq!(rule.valid_range(), Some([1.0, top]));
        }
    }

    /// The flag is read as netCDF4-python reads it, and nowhere else: the
    /// text `true` or `True` on a signed integer array (#2550).
    #[test]
    fn an_unsigned_flag_is_read_only_where_it_means_something() {
        let short = ElementType::Int(16);
        for text in ["true", "True", "true\0"] {
            let rule =
                CfUnpacking::from_typed_attributes(&short, &[Attribute::text("_Unsigned", text)]);
            assert_eq!(rule.value(-1.0), Some(65535.0), "{text:?}");
        }
        let signed = |element_type: &ElementType, value: AttributeValue| {
            let attributes = [Attribute {
                name: "_Unsigned".into(),
                value,
            }];
            CfUnpacking::from_typed_attributes(element_type, &attributes).value(-1.0)
        };
        for text in ["false", "TRUE", " true", "yes", ""] {
            assert_eq!(
                signed(&short, AttributeValue::Text(text.into())),
                Some(-1.0),
                "{text:?}"
            );
        }
        assert_eq!(
            signed(&short, AttributeValue::Numbers(vec![1.0])),
            Some(-1.0)
        );
        for other in [
            ElementType::Uint(16),
            ElementType::Float(32),
            ElementType::Int(12),
        ] {
            assert_eq!(
                signed(&other, AttributeValue::Text("true".into())),
                Some(-1.0)
            );
        }
        // Without the element type, no view.
        let untyped = CfUnpacking::from_attributes(&[Attribute::text("_Unsigned", "true")]);
        assert!(untyped.is_identity());
        assert_eq!(untyped.value(-1.0), Some(-1.0));
    }

    /// Every value of a multi-valued sentinel is honored, not just the first.
    /// Honoring one leaves the others in the field as ordinary numbers.
    #[test]
    fn every_declared_sentinel_masks() {
        let cf = CfUnpacking::from_attributes(&[
            Attribute::numbers("missing_value", vec![-999.0, -888.0]),
            Attribute::number("_FillValue", -9999.0),
        ]);
        assert_eq!(cf.fill_values(), [-9999.0, -999.0, -888.0]);
        for sentinel in [-9999.0, -999.0, -888.0] {
            assert_eq!(cf.value(sentinel), None, "{sentinel} should be absent");
        }
        assert_eq!(cf.value(-9998.0), Some(-9998.0));
    }

    /// The valid range a host reads is unpacked, as the values are.
    #[test]
    fn the_valid_range_is_unpacked_and_ordered() {
        let packed = CfUnpacking::from_attributes(&[
            Attribute::numbers("valid_range", vec![-18000.0, 18000.0]),
            Attribute::number("scale_factor", 0.01),
        ]);
        assert_eq!(packed.valid_range(), Some([-180.0, 180.0]));
        // A negative scale turns the ends round.
        let flipped = CfUnpacking::from_attributes(&[
            Attribute::number("valid_min", 0.0),
            Attribute::number("valid_max", 10.0),
            Attribute::number("scale_factor", -2.0),
            Attribute::number("add_offset", 5.0),
        ]);
        assert_eq!(flipped.valid_range(), Some([-15.0, 5.0]));
        // One end is no range.
        let half = CfUnpacking::from_attributes(&[Attribute::number("valid_min", 0.0)]);
        assert_eq!(half.valid_range(), None);
    }

    /// `valid_range` wins over the separate bounds, and its pair is ordered
    /// rather than assumed — a file may state them either way round.
    #[test]
    fn valid_range_wins_and_is_ordered() {
        let both = CfUnpacking::from_attributes(&[
            Attribute::numbers("valid_range", vec![10.0, 20.0]),
            Attribute::number("valid_min", 0.0),
            Attribute::number("valid_max", 100.0),
        ]);
        assert_eq!(both.value(5.0), None);
        assert_eq!(both.value(15.0), Some(15.0));

        let backwards =
            CfUnpacking::from_attributes(&[Attribute::numbers("valid_range", vec![20.0, 10.0])]);
        assert_eq!(backwards.value(15.0), Some(15.0));
        assert_eq!(backwards.value(25.0), None);

        let separate = CfUnpacking::from_attributes(&[
            Attribute::number("valid_min", 10.0),
            Attribute::number("valid_max", 20.0),
        ]);
        assert_eq!(separate.value(5.0), None);
        assert_eq!(separate.value(15.0), Some(15.0));
    }

    /// A `NaN` survives the bounds test and stays `NaN`, which is what the
    /// reference readers do: they mask the declared sentinels and nothing else.
    #[test]
    fn a_nan_is_not_masked_by_the_bounds() {
        let cf = CfUnpacking::from_attributes(&packed_attributes());
        assert!(cf.value(f64::NAN).is_some_and(f64::is_nan));
    }

    /// Numbers stay numbers. The view this replaces round-tripped them through
    /// a display string, where a GOES scale factor near 6.7e-7 could round to
    /// `0.000001` and mis-scale a whole grid.
    #[test]
    fn a_numeric_attribute_keeps_its_precision() {
        let tiny = 6.7e-7_f64;
        let cf = CfUnpacking::from_attributes(&[Attribute::number("scale_factor", tiny)]);
        assert_eq!(cf.scale(), tiny, "the f64 must survive exactly");
        assert_eq!(cf.value(2.0), Some(2.0 * tiny));
    }

    /// A group tree resolves to path-qualified names, with the root
    /// contributing no segment.
    #[test]
    fn a_group_tree_qualifies_its_names() {
        let tree = Group {
            name: String::new(),
            dimensions: vec![Dimension {
                name: "time".into(),
                length: 3,
            }],
            arrays: vec![ArrayDescription {
                name: "surface".into(),
                element_type: ElementType::Float(32),
                dimensions: vec!["time".into()],
                attributes: Vec::new(),
                chunk_grid: None,
            }],
            groups: vec![Group {
                name: "forecast".into(),
                dimensions: vec![Dimension {
                    name: "level".into(),
                    length: 5,
                }],
                arrays: vec![ArrayDescription {
                    name: "temp".into(),
                    element_type: ElementType::Int(16),
                    dimensions: vec!["level".into()],
                    attributes: Vec::new(),
                    chunk_grid: Some(ChunkGrid::new(vec![5], vec![2]).unwrap()),
                }],
                groups: vec![Group {
                    name: "inner".into(),
                    arrays: vec![ArrayDescription {
                        name: "wind".into(),
                        element_type: ElementType::Float(64),
                        dimensions: Vec::new(),
                        attributes: Vec::new(),
                        chunk_grid: None,
                    }],
                    ..Group::default()
                }],
                ..Group::default()
            }],
            ..Group::default()
        };

        let names: Vec<String> = tree
            .arrays_qualified()
            .into_iter()
            .map(|(name, _)| name)
            .collect();
        assert_eq!(names, ["surface", "forecast/temp", "forecast/inner/wind"]);

        let dims: Vec<String> = tree
            .dimensions_qualified()
            .into_iter()
            .map(|(name, _)| name)
            .collect();
        assert_eq!(dims, ["time", "forecast/level"]);
    }

    /// An attribute this model does not interpret is kept, not dropped: a user
    /// reading a variable's metadata is often looking for the odd one.
    #[test]
    fn an_uninterpreted_attribute_survives() {
        let attrs = vec![
            Attribute {
                name: "history".into(),
                value: AttributeValue::Opaque("{nested: json}".into()),
            },
            Attribute::text("units", "K"),
        ];
        assert_eq!(
            attribute(&attrs, "history").and_then(AttributeValue::text),
            Some("{nested: json}")
        );
        assert!(
            attribute(&attrs, "units")
                .and_then(AttributeValue::number)
                .is_none()
        );
        assert!(attribute(&attrs, "absent").is_none());
    }
}

/// The anonymous-axis rule, pinned against netCDF-C (moved with
/// [`PhonyDimensions`] from `fieldglass-netcdf` for #704).
///
/// These are the exact names netCDF-C gives a scale-less file whose datasets
/// repeat, differ and transpose their shapes — read back through netCDF4-python
/// and reproduced here so the rule cannot drift silently. `fieldglass-netcdf`'s
/// `hdf5_phony_dims.rs` checks the same expectations end to end on the
/// fixture `build_hdf5_fixtures.py` writes.
#[cfg(test)]
mod phony_tests {
    use super::*;

    fn lengths(phony: &PhonyDimensions) -> Vec<u64> {
        phony.dimensions().iter().map(|d| d.length).collect()
    }

    /// A reserved name is passed over, once, and only a name the allocator
    /// could give is one (#2459).
    #[test]
    fn a_reserved_name_is_never_handed_out() {
        let mut phony = PhonyDimensions::default();
        for name in [
            "phony_dim_0",
            "phony_dim_2",
            "phony_dim_03",
            "phony_dim_+4",
            "x",
        ] {
            phony.reserve(name);
        }
        phony.reserve("phony_dim_99999999999999999999999");
        assert_eq!(
            phony.axes_for(&[8, 8, 8], &[]),
            ["phony_dim_1", "phony_dim_3", "phony_dim_4"]
        );
        // A passed-over number is no axis to reuse, nor a dimension.
        assert_eq!(phony.axes_for(&[0], &[]), ["phony_dim_5"]);
        let names: Vec<String> = phony.dimensions().into_iter().map(|d| d.name).collect();
        assert_eq!(
            names,
            ["phony_dim_1", "phony_dim_3", "phony_dim_4", "phony_dim_5"]
        );
        // One handed out stays in use.
        phony.reserve("phony_dim_1");
        assert_eq!(phony.axes_for(&[8], &[]), ["phony_dim_1"]);
    }

    /// A rank past the table threshold follows the same rule: each axis a
    /// number of its own, and a second array of the shape reuses them.
    #[test]
    fn a_large_rank_is_numbered_by_the_same_rule() {
        let rank = PHONY_TABLE_RANK + 4;
        let mut phony = PhonyDimensions::default();
        let want: Vec<String> = (0..rank).map(|i| format!("phony_dim_{i}")).collect();
        assert_eq!(phony.axes_for(&vec![8; rank], &[]), want);
        assert_eq!(phony.axes_for(&vec![8; rank], &[]), want);
        let mut wider = vec![8; rank];
        wider.push(8);
        let mut want_wider = want.clone();
        want_wider.push(format!("phony_dim_{rank}"));
        assert_eq!(phony.axes_for(&wider, &[]), want_wider);
    }

    #[test]
    fn the_length_clause_counts_values() {
        assert_eq!(
            axis_length_clause("x", 3, 5),
            r#"its dimension "x" has 3 values but this axis has 5"#
        );
        assert_eq!(
            axis_length_clause("x", 1, 5),
            r#"its dimension "x" has 1 value but this axis has 5"#
        );
    }

    #[test]
    fn anonymous_dimensions_are_numbered_the_way_netcdf_c_numbers_them() {
        let mut phony = PhonyDimensions::default();

        // Two axes of the same length still get two dimensions: an anonymous
        // dimension is per axis, not per distinct length.
        assert_eq!(phony.axes_for(&[8, 8], &[]), ["phony_dim_0", "phony_dim_1"]);
        // An identical shape reuses them rather than allocating more.
        assert_eq!(phony.axes_for(&[8, 8], &[]), ["phony_dim_0", "phony_dim_1"]);
        // New extents allocate.
        assert_eq!(phony.axes_for(&[4, 6], &[]), ["phony_dim_2", "phony_dim_3"]);
        // A transposed shape reuses the same pair the other way round, which is
        // what rules out matching whole shapes instead of individual extents.
        assert_eq!(phony.axes_for(&[6, 4], &[]), ["phony_dim_3", "phony_dim_2"]);
        assert_eq!(phony.axes_for(&[7], &[]), ["phony_dim_4"]);

        assert_eq!(
            phony
                .dimensions()
                .iter()
                .map(|d| (d.name.as_str(), d.length, d.unlimited))
                .collect::<Vec<_>>(),
            [
                ("phony_dim_0", 8, false),
                ("phony_dim_1", 8, false),
                ("phony_dim_2", 4, false),
                ("phony_dim_3", 6, false),
                ("phony_dim_4", 7, false),
            ]
        );
    }

    /// Three axes of one length need three dimensions, not two — the `taken`
    /// check has to exclude everything this array already holds, not just the
    /// one it matched last.
    #[test]
    fn an_array_never_reuses_a_dimension_within_itself() {
        let mut phony = PhonyDimensions::default();
        assert_eq!(
            phony.axes_for(&[5, 5, 5], &[]),
            ["phony_dim_0", "phony_dim_1", "phony_dim_2"]
        );
        assert_eq!(lengths(&phony), [5, 5, 5]);
    }

    /// An extensible axis and a fixed one of the same extent are two
    /// dimensions, as netCDF-C's `create_phony_dims` matches only a phony
    /// dimension that agrees about growing (`unlim_mix.h5` reads back as
    /// `phony_dim_0 = 4 (unlimited)` and `phony_dim_1 = 4`, #2752).
    #[test]
    fn an_axis_reuses_only_a_dimension_that_agrees_about_growing() {
        let mut phony = PhonyDimensions::default();
        assert_eq!(phony.axes_in(0, &[4], &[true]), ["phony_dim_0"]);
        assert_eq!(phony.axes_in(0, &[4], &[false]), ["phony_dim_1"]);
        assert_eq!(phony.axes_in(0, &[4], &[true]), ["phony_dim_0"]);
        assert_eq!(phony.axes_in(0, &[4], &[]), ["phony_dim_1"]);
        assert_eq!(
            phony
                .dimensions()
                .iter()
                .map(|d| d.unlimited)
                .collect::<Vec<_>>(),
            [true, false]
        );

        // Per axis: one array can hold one of each.
        let mut mixed = PhonyDimensions::default();
        assert_eq!(
            mixed.axes_in(0, &[4, 9], &[true, false]),
            ["phony_dim_0", "phony_dim_1"]
        );
        assert_eq!(
            mixed.axes_in(0, &[9, 4], &[false, true]),
            ["phony_dim_1", "phony_dim_0"]
        );
        assert_eq!(mixed.axes_in(0, &[9], &[true]), ["phony_dim_2"]);
    }

    /// Through `axes_for`, as in 0.6, a dimension is shared by extent, so two
    /// arrays can disagree about whether that axis grows. One writer saying
    /// it does is enough: the dimension describes what the container
    /// permits.
    #[test]
    fn a_shared_dimension_is_unlimited_if_any_user_says_so() {
        let mut phony = PhonyDimensions::default();
        // Bounded first, then the same extent declared extensible.
        assert_eq!(phony.axes_for(&[4], &[false]), ["phony_dim_0"]);
        assert_eq!(phony.axes_for(&[4], &[true]), ["phony_dim_0"]);
        assert!(phony.dimensions()[0].unlimited);

        // And it does not leak the other way: an untouched dimension stays bounded.
        let mut bounded = PhonyDimensions::default();
        bounded.axes_for(&[4, 9], &[true, false]);
        assert_eq!(
            bounded
                .dimensions()
                .iter()
                .map(|d| d.unlimited)
                .collect::<Vec<_>>(),
            [true, false]
        );
    }

    /// netCDF-C's numbering across groups (#2752): an axis reuses only an
    /// axis of its own group, and every new one takes the next number of
    /// one counter. `groups.h5` reads back with `/g/h`'s `d` (3 x 4) on
    /// `phony_dim_0`, `phony_dim_1`, `/g`'s `b` (5) and `c` (3) on
    /// `phony_dim_2`, `phony_dim_3`, and the root's `a` (3) on `phony_dim_4`.
    #[test]
    fn an_axis_is_reused_within_its_group_and_numbered_across_them() {
        let mut phony = PhonyDimensions::default();
        assert_eq!(
            phony.axes_in(2, &[3, 4], &[]),
            ["phony_dim_0", "phony_dim_1"]
        );
        assert_eq!(phony.axes_in(1, &[5], &[]), ["phony_dim_2"]);
        assert_eq!(phony.axes_in(1, &[3], &[]), ["phony_dim_3"]);
        assert_eq!(phony.axes_in(0, &[3], &[]), ["phony_dim_4"]);
        // Within a group, reused as before.
        assert_eq!(
            phony.axes_in(2, &[4, 3], &[]),
            ["phony_dim_1", "phony_dim_0"]
        );
        assert_eq!(phony.axes_for(&[3], &[]), ["phony_dim_4"]);
        assert_eq!(
            phony
                .grouped_dimensions()
                .into_iter()
                .map(|(g, d)| (g, d.name, d.length))
                .collect::<Vec<_>>(),
            [
                (2, "phony_dim_0".to_string(), 3),
                (2, "phony_dim_1".to_string(), 4),
                (1, "phony_dim_2".to_string(), 5),
                (1, "phony_dim_3".to_string(), 3),
                (0, "phony_dim_4".to_string(), 3),
            ]
        );
    }

    /// The counter starts where the caller says, never moves back, and a
    /// name is reserved only in its own group (#2752).
    #[test]
    fn numbering_starts_past_the_named_dimensions_and_reserves_per_group() {
        let mut phony = PhonyDimensions::default();
        phony.number_from(2);
        phony.reserve_in(1, "phony_dim_3");
        assert_eq!(phony.axes_in(0, &[5], &[]), ["phony_dim_2"]);
        // 3 is reserved in group 1 only, so group 0 takes it.
        assert_eq!(phony.axes_in(0, &[6], &[]), ["phony_dim_3"]);
        phony.reserve_in(1, "phony_dim_4");
        assert_eq!(phony.axes_in(1, &[7], &[]), ["phony_dim_5"]);
        phony.number_from(1);
        assert_eq!(phony.axes_in(0, &[8], &[]), ["phony_dim_6"]);
        // The largest start a file's dimension ids can call for still
        // leaves each new axis a number of its own.
        let past_every_id = i64::MAX.unsigned_abs() + 1;
        phony.number_from(past_every_id);
        assert_eq!(
            phony.axes_in(0, &[9, 10], &[]),
            [
                format!("phony_dim_{past_every_id}"),
                format!("phony_dim_{}", past_every_id + 1)
            ]
        );
    }

    /// A scalar array has no axes, and must not invent one.
    #[test]
    fn a_scalar_array_allocates_nothing() {
        let mut phony = PhonyDimensions::default();
        assert!(phony.axes_for(&[], &[]).is_empty());
        assert!(phony.dimensions().is_empty());
    }
}

#[cfg(test)]
mod text_stated_tests {
    use super::*;

    /// Each entry of `attributes` on a `short`: its attribute, whether the
    /// rule reads it, and its finding's message.
    fn listed(attributes: &[Attribute]) -> Vec<(&'static str, Option<Vec<f64>>, String)> {
        CfUnpacking::stated_as_text(&ElementType::Int(16), attributes)
            .into_iter()
            .map(|e| {
                (
                    e.attribute(),
                    e.read_as().map(<[f64]>::to_vec),
                    e.finding("t", "short", None).message().to_string(),
                )
            })
            .collect()
    }

    #[test]
    fn a_text_holds_numbers_as_numpy_prints_them_or_none() {
        let read = |text: &str| numbers_in_text(text);
        assert_eq!(read("[    0 10000]"), Some(vec![0.0, 10000.0]));
        assert_eq!(read("[0.  1.5]"), Some(vec![0.0, 1.5]));
        assert_eq!(read("-9999"), Some(vec![-9999.0]));
        assert_eq!(read(" 1e+20 "), Some(vec![1e20]));
        assert_eq!(read("0, 10"), Some(vec![0.0, 10.0]));
        assert_eq!(read("[1\n 2]"), Some(vec![1.0, 2.0]));
        assert!(read("nan").is_some_and(|v| v.len() == 1 && v[0].is_nan()));
        for none in [
            "", "[]", " ", "[0", "0]", "zero", "[0 ten]", "[[0 1]]", "0x10",
        ] {
            assert_eq!(read(none), None, "{none:?}");
        }
    }

    #[test]
    fn a_text_of_another_count_than_its_attribute_takes_is_not_read() {
        let message = |attribute: &str, text: &str, held: usize, takes: &str| {
            format!(
                "{attribute} is stated as the text \"{text}\" on the short \"t\", not as numbers \
                 of its type, and holds {held} numbers, where {attribute} takes {takes}, so it \
                 is not used"
            )
        };
        let cases = [
            ("valid_range", "5", 1, "2"),
            ("valid_range", "0 10 20", 3, "2"),
            ("valid_min", "0,5", 2, "1"),
            ("_FillValue", "1 2", 2, "1"),
        ];
        for (attribute, text, held, takes) in cases {
            let attributes = [Attribute::text(attribute, text)];
            assert_eq!(
                listed(&attributes),
                [(
                    CF_NUMERIC_ATTRIBUTES
                        .into_iter()
                        .find(|&n| n == attribute)
                        .unwrap(),
                    None,
                    message(attribute, text, held, takes)
                )],
                "{attribute} {text:?}"
            );
            let rule = CfUnpacking::from_typed_attributes(&ElementType::Int(16), &attributes);
            assert!(rule.is_identity(), "{attribute} {text:?}: {rule:?}");
            assert!(CfUnpacking::out_of_type(&ElementType::Int(16), &attributes).is_empty());
        }
        // A `missing_value` takes one or more.
        let several = [Attribute::text("missing_value", "1 2 3")];
        assert_eq!(listed(&several)[0].1, Some(vec![1.0, 2.0, 3.0]));
        let rule = CfUnpacking::from_typed_attributes(&ElementType::Int(16), &several);
        assert_eq!(rule.fill_values(), [1.0, 2.0, 3.0]);
        assert_eq!(cf_text_numbers("valid_range", "5"), None);
        assert_eq!(cf_text_numbers("units", "5"), None);
        assert_eq!(
            cf_text_numbers("_FillValue", "[5]"),
            Some(vec![(5.0, Some(5))])
        );
        assert_eq!(
            cf_text_numbers("missing_value", "9007199254740993, 1.5 1e3"),
            Some(vec![
                (9_007_199_254_740_992.0, Some(9_007_199_254_740_993)),
                (1.5, None),
                (1000.0, None),
            ])
        );
    }

    #[test]
    fn only_a_numeric_arrays_text_cf_attribute_is_listed_and_read() {
        let attributes = [
            Attribute::text("units", "K"),
            Attribute::text("valid_range", "[0 10]"),
            Attribute::text("missing_value", "none"),
            Attribute::number("_FillValue", -1.0),
        ];
        let short = ElementType::Int(16);
        let listed: Vec<_> = CfUnpacking::stated_as_text(&short, &attributes)
            .into_iter()
            .map(|e| {
                (
                    e.attribute(),
                    e.text().to_string(),
                    e.read_as().map(<[f64]>::to_vec),
                )
            })
            .collect();
        assert_eq!(
            listed,
            [
                ("missing_value", "none".to_string(), None),
                ("valid_range", "[0 10]".to_string(), Some(vec![0.0, 10.0])),
            ]
        );
        let rule = CfUnpacking::from_typed_attributes(&short, &attributes);
        assert_eq!(rule.valid_range(), Some([0.0, 10.0]));
        assert_eq!(rule.fill_values(), [-1.0]);
        // A text array's `_FillValue` is text of its type: listed and read
        // by no rule.
        for other in [ElementType::Text, ElementType::Other("x".into())] {
            assert!(CfUnpacking::stated_as_text(&other, &attributes).is_empty());
            let fill = [Attribute::text("_FillValue", "5")];
            assert!(
                CfUnpacking::from_typed_attributes(&other, &fill)
                    .fill_values()
                    .is_empty()
            );
        }
        // The untyped rule reads no text, as before.
        assert_eq!(
            CfUnpacking::from_attributes(&attributes).valid_range(),
            None
        );
    }

    #[test]
    fn a_text_of_no_value_of_the_type_is_one_ignored_entry() {
        let short = ElementType::Int(16);
        let out = [Attribute::text("valid_max", "40000")];
        assert_eq!(
            listed(&out),
            [(
                "valid_max",
                None,
                "valid_max is stated as the text \"40000\" on the short \"t\", not as numbers of \
                 its type, and holds 40000, where 40000 is no value of its type, so it is not \
                 used"
                    .to_string()
            )]
        );
        assert!(CfUnpacking::out_of_type(&short, &out).is_empty());
        assert_eq!(
            CfUnpacking::from_typed_attributes(&short, &out).valid_range(),
            None
        );
        // A sentinel list of which one is used is a repair, and the other
        // is an entry of its own.
        let some = [Attribute::text("missing_value", "5 40000")];
        assert_eq!(listed(&some)[0].1, Some(vec![5.0, 40000.0]));
        let entries = CfUnpacking::out_of_type(&short, &some);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].stated(), 40000.0);
        // Under `_Unsigned`, a text sentinel is read as the stored value it
        // stands for.
        let unsigned = [
            Attribute::text("_Unsigned", "true"),
            Attribute::text("_FillValue", "65535"),
        ];
        let repairs = CfUnpacking::unsigned_sentinels(&short, &unsigned);
        assert_eq!(repairs.len(), 1);
        assert_eq!((repairs[0].stated(), repairs[0].stored()), (65535.0, -1.0));
        assert!(CfUnpacking::from_typed_attributes(&short, &unsigned).is_fill(-1.0));
        assert!(
            CfUnpacking::stated_as_text(&short, &unsigned)[0]
                .read_as()
                .is_some()
        );
        // A text range does not make a netCDF byte unsigned (#2784): the
        // NUG's exception is for a bound of a signed integral type, and a
        // text has none. Its 255 is no byte, so the range is not used, and
        // the text's entry says so.
        let byte = ElementType::Int(8);
        let range = [Attribute::text("valid_range", "0 255")];
        let rule = CfUnpacking::from_nug_attributes(&byte, &range);
        assert_eq!(rule.unsigned_type(), None);
        assert_eq!(rule.valid_range(), None);
        assert!(CfUnpacking::out_of_type_nug(&byte, &range).is_empty());
        let text = CfUnpacking::stated_as_text_nug(&byte, &range);
        assert_eq!(
            text[0].finding("f", "byte", None).message(),
            "valid_range is stated as the text \"0 255\" on the byte \"f\", not as numbers of its \
             type, and holds 0, 255, where 255 is no value of its type, so it is not used"
        );
    }

    #[test]
    fn a_text_finding_names_the_text_and_what_is_read() {
        let entries = CfUnpacking::stated_as_text(
            &ElementType::Int(16),
            &[
                Attribute::text("valid_min", ""),
                Attribute::text("valid_max", "7"),
            ],
        );
        let ignored = entries[0].finding("", "int16", Some("-32767"));
        assert_eq!(ignored.action(), crate::ReaderAction::Ignored);
        assert_eq!(ignored.location().variable, None);
        assert_eq!(ignored.found(), Some("an empty string"));
        assert_eq!(ignored.used(), Some("-32767"));
        assert_eq!(
            ignored.message(),
            "valid_min is stated as the text \"\" on the int16 array, not as numbers of its \
             type, and holds no numbers alone, so it is not used; its default fill -32767 is \
             masked in its place"
        );
        // A repair names no fill in its place.
        let repaired = entries[1].finding("t", "int16", Some("-32767"));
        assert_eq!(repaired.action(), crate::ReaderAction::Repaired);
        assert_eq!(repaired.used(), Some("7"));
        assert_eq!(repaired.expected(), Some("numbers of int16"));
        assert!(!repaired.message().contains("default fill"));
    }

    #[test]
    fn a_text_finding_shows_an_integer_as_stated() {
        // 2^53 + 1, which no `f64` holds: shown as the text states it, not
        // as the 2^53 it reads as.
        let entries = CfUnpacking::stated_as_text(
            &ElementType::Int(64),
            &[Attribute::text(
                "missing_value",
                "[9007199254740993, 1.5e3]",
            )],
        );
        let finding = entries[0].finding("t", "int64", None);
        assert_eq!(finding.used(), Some("9007199254740993, 1500"));
        assert!(
            finding
                .message()
                .ends_with("read as the numbers it holds, 9007199254740993, 1500"),
            "{}",
            finding.message()
        );
        // Two that read as one `f64` are each shown as stated.
        let two = CfUnpacking::stated_as_text(
            &ElementType::Int(64),
            &[Attribute::text(
                "missing_value",
                "9007199254740992 9007199254740993",
            )],
        );
        assert_eq!(
            two[0].finding("t", "int64", None).used(),
            Some("9007199254740992, 9007199254740993")
        );
        // One past a 64-bit type is no value of it, though it is the `f64`
        // the largest one widens to, so the rule does not use it.
        for (element_type, text) in [
            (ElementType::Int(64), "9223372036854775808"),
            (ElementType::Uint(64), "18446744073709551616"),
        ] {
            let stated = [Attribute::text("_FillValue", text)];
            let entries = CfUnpacking::stated_as_text(&element_type, &stated);
            assert_eq!(entries[0].read_as(), None, "{text}");
            assert!(CfUnpacking::out_of_type(&element_type, &stated).is_empty());
            let rule = CfUnpacking::from_typed_attributes(&element_type, &stated);
            assert!(rule.fill_values().is_empty(), "{text}: {rule:?}");
        }
        // The largest itself is one, beside it.
        let both = [Attribute::text(
            "missing_value",
            "9223372036854775807 9223372036854775808",
        )];
        let entries = CfUnpacking::stated_as_text(&ElementType::Int(64), &both);
        assert!(entries[0].read_as().is_some());
        let unused = CfUnpacking::out_of_type(&ElementType::Int(64), &both);
        assert_eq!(unused.len(), 1);
        assert_eq!(
            CfUnpacking::from_typed_attributes(&ElementType::Int(64), &both).fill_values(),
            [9_223_372_036_854_775_807_i64 as f64]
        );
        // So is one of the numbers the rule does not use.
        let some = CfUnpacking::stated_as_text(
            &ElementType::Int(16),
            &[Attribute::text("valid_range", "1 9007199254740993")],
        );
        let message = some[0].finding("t", "short", None).message().to_string();
        assert!(
            message.ends_with(
                "holds 1, 9007199254740993, where 9007199254740993 is no value of its type, so \
                 it is not used"
            ),
            "{message}"
        );
    }
}

#[cfg(test)]
mod exact_sentinel_tests {
    use super::*;

    const I64: ElementType = ElementType::Int(64);
    const U64: ElementType = ElementType::Uint(64);

    fn none(_: &str, _: usize) -> Option<i128> {
        None
    }

    #[test]
    fn a_text_sentinel_is_the_integer_it_states() {
        let attributes = [Attribute::text(
            "missing_value",
            "9223372036854775807 9223372036854775808",
        )];
        let exact = CfUnpacking::exact_sentinels(&I64, &attributes, none);
        assert!(exact.contains(i128::from(i64::MAX)));
        assert!(!exact.contains(i128::from(i64::MAX - 1)));
        assert!(exact.contains_bits(i64::MAX as u64));
        assert!(!exact.contains_bits((i64::MAX - 1) as u64));
        assert_eq!(exact.integers().collect::<Vec<_>>(), [i128::from(i64::MAX)]);
        // The one past the type is core's `out_of_type`'s, not this one's.
        assert!(exact.out_of_type().is_empty());
        let listed = CfUnpacking::out_of_type(&I64, &attributes);
        let [past] = &listed[..] else {
            panic!("{listed:?}");
        };
        let finding = past.finding("m", "int64", None);
        assert_eq!(finding.found(), Some("9223372036854775808"));
        assert_eq!(
            finding.message(),
            "missing_value 9223372036854775808 on the int64 \"m\" is no value of its type, so \
             no stored value matches it"
        );
    }

    #[test]
    fn a_number_is_the_integer_the_container_states_for_it() {
        // i64::MAX is held as 2^63.
        let attributes = [Attribute::numbers(
            "missing_value",
            vec![i64::MAX as f64, -5.0],
        )];
        let stated = |name: &str, at: usize| {
            (name == "missing_value" && at == 0).then_some(i128::from(i64::MAX))
        };
        let exact = CfUnpacking::exact_sentinels(&I64, &attributes, stated);
        assert_eq!(
            exact.integers().collect::<Vec<_>>(),
            [-5, i128::from(i64::MAX)]
        );
        // A negative `int64` is stored as its two's-complement bits.
        assert!(exact.contains_bits((-5_i64).cast_unsigned()));
        assert!(!exact.contains_bits(5));
        // Without the container's integer, 2^63 is past the type, and its
        // `f64` is in it: listed here, and masking nothing.
        let exact = CfUnpacking::exact_sentinels(&I64, &attributes, none);
        assert_eq!(exact.integers().collect::<Vec<_>>(), [-5]);
        let [past] = exact.out_of_type() else {
            panic!("{:?}", exact.out_of_type());
        };
        assert_eq!(past.attribute(), "missing_value");
        assert_eq!(
            past.finding("m", "int64", None).found(),
            Some("9223372036854775808")
        );
        // A `uint64` and a `_FillValue`, with a fraction and a NaN, which
        // mask nothing and are no entry.
        let attributes = [
            Attribute::numbers("_FillValue", vec![u64::MAX as f64, 0.5, f64::NAN]),
            Attribute::number("missing_value", 3.0),
        ];
        let stated = |name: &str, at: usize| {
            (name == "_FillValue" && at == 0).then_some(i128::from(u64::MAX))
        };
        let exact = CfUnpacking::exact_sentinels(&U64, &attributes, stated);
        assert_eq!(
            exact.integers().collect::<Vec<_>>(),
            [3, i128::from(u64::MAX)]
        );
        assert!(exact.contains_bits(u64::MAX) && !exact.contains_bits(u64::MAX - 1));
        assert!(exact.out_of_type().is_empty());
        // A negative integer is no `uint64`.
        assert!(!exact.contains(-1));
    }

    #[test]
    fn a_narrower_type_has_no_entry_and_the_rule_keeps_its_sentinels() {
        let attributes = [Attribute::number("missing_value", 7.0)];
        for narrow in [
            ElementType::Int(32),
            ElementType::Float(64),
            ElementType::Uint(16),
        ] {
            assert!(CfUnpacking::exact_sentinels(&narrow, &attributes, none).is_empty());
        }
        let rule = CfUnpacking::from_typed_attributes(&I64, &attributes);
        assert_eq!(rule.fill_values(), [7.0]);
        let bare = rule.clone().without_sentinels();
        assert!(bare.fill_values().is_empty());
        assert_eq!(bare.value(7.0), Some(7.0));
        // The rest of the rule stays.
        let packed = [
            Attribute::number("missing_value", 7.0),
            Attribute::number("scale_factor", 2.0),
            Attribute::number("valid_max", 10.0),
        ];
        let bare = CfUnpacking::from_typed_attributes(&I64, &packed).without_sentinels();
        assert_eq!(bare.value(7.0), Some(14.0));
        assert_eq!(bare.value(11.0), None);
    }

    #[test]
    fn a_text_the_rule_does_not_read_is_no_entry() {
        // Two numbers where `_FillValue` takes one, and no number at all.
        for text in ["1 2", "none"] {
            let attributes = [Attribute::text("_FillValue", text)];
            assert!(CfUnpacking::exact_sentinels(&I64, &attributes, none).is_empty());
        }
        // A number written as `5e3` is the whole number its `f64` is.
        let attributes = [Attribute::text("missing_value", "5e3")];
        let exact = CfUnpacking::exact_sentinels(&I64, &attributes, none);
        assert_eq!(exact.integers().collect::<Vec<_>>(), [5000]);
    }
}

#[cfg(test)]
mod sentinel_lookup_tests {
    use super::*;

    /// A deterministic stream of 64-bit values (splitmix64).
    struct Stream(u64);

    impl Stream {
        fn next(&mut self) -> u64 {
            self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = self.0;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^ (z >> 31)
        }

        /// A value a sentinel list or a cell might hold: the hazards a
        /// sorted lookup could get wrong (`NaN` of either sign, both
        /// zeros, the infinities, the 64-bit integer extremes an `f64`
        /// rounds) and small integers, which repeat, and any bits at all.
        fn value(&mut self) -> f64 {
            const HAZARDS: [f64; 16] = [
                f64::NAN,
                -f64::NAN,
                0.0,
                -0.0,
                f64::INFINITY,
                f64::NEG_INFINITY,
                i64::MAX as f64,
                i64::MIN as f64,
                u64::MAX as f64,
                (i64::MAX - 1) as f64,
                f64::MAX,
                f64::MIN,
                f64::MIN_POSITIVE,
                -f64::MIN_POSITIVE,
                5e-324,
                -9999.0,
            ];
            match self.next() % 4 {
                0 => HAZARDS[(self.next() % 16) as usize],
                1 => f64::from_bits(self.next()),
                _ => (self.next() % 21) as f64 - 10.0,
            }
        }
    }

    /// The compare `is_fill` made before it held a lookup.
    fn scanned(fill: &[f64], packed: f64) -> bool {
        fill.iter()
            .any(|&fill| fill == packed || (fill.is_nan() && packed.is_nan()))
    }

    /// `is_fill`, `value` and `apply_owned` mask what a scan of every entry
    /// masks, for lists on both sides of [`LINEAR_SENTINELS`], through the
    /// plain, the typed and the `_Unsigned` rule.
    #[test]
    fn a_lookup_masks_what_a_scan_of_every_entry_masks() {
        let mut stream = Stream(2789);
        let unsigned = [Attribute::text("_Unsigned", "true")];
        for trial in 0..3000 {
            let len = (stream.next() % 40) as usize;
            let list: Vec<f64> = (0..len).map(|_| stream.value()).collect();
            let mut attributes = vec![Attribute::numbers("missing_value", list.clone())];
            let rule = match trial % 3 {
                0 => CfUnpacking::from_attributes(&attributes),
                1 => CfUnpacking::from_typed_attributes(&ElementType::Float(64), &attributes),
                _ => {
                    attributes.extend(unsigned.iter().cloned());
                    CfUnpacking::from_typed_attributes(&ElementType::Int(64), &attributes)
                }
            };
            let fill = rule.fill_values().to_vec();
            if trial % 3 != 2 {
                assert_eq!(fill.len(), list.len());
            }
            let mut cells: Vec<f64> = (0..64).map(|_| stream.value()).collect();
            cells.extend(list.iter().copied());
            cells.extend(list.iter().map(|v| -v));
            let expected: Vec<Option<f64>> = cells
                .iter()
                .map(|&c| {
                    assert_eq!(rule.is_fill(c), scanned(&fill, c), "{list:?} at {c:?}");
                    if scanned(&fill, c) {
                        None
                    } else {
                        rule.value(c)
                    }
                })
                .collect();
            let applied = rule.apply_owned(cells.iter().copied().map(Some).collect());
            // Compared by bits, so a `NaN` value that passes compares too;
            // a zero by value, as the identity rule hands a `-0.0` back
            // untouched and `value` returns `0.0` for it.
            let bits = |v: &[Option<f64>]| {
                v.iter()
                    .map(|c| c.map(|v| (v + 0.0).to_bits()))
                    .collect::<Vec<_>>()
            };
            assert_eq!(bits(&applied), bits(&expected), "{list:?}");
        }
    }

    /// [`any_of`] matches what `contains` over each list matches, and never
    /// a `NaN`, as placement compared before.
    #[test]
    fn any_of_matches_what_contains_matches() {
        let mut stream = Stream(1305);
        for _ in 0..3000 {
            let lists: [Vec<f64>; 3] = std::array::from_fn(|_| {
                let len = (stream.next() % 12) as usize;
                (0..len).map(|_| stream.value()).collect()
            });
            let test = any_of([&lists[0][..], &lists[1][..], &lists[2][..]]);
            let mut cells: Vec<f64> = (0..64).map(|_| stream.value()).collect();
            cells.extend(lists.iter().flatten().copied());
            for c in cells {
                let expected = lists.iter().any(|list| list.contains(&c));
                assert_eq!(test(c), expected, "{lists:?} at {c:?}");
            }
        }
    }

    /// A long list is a lookup, a `NaN` entry masks every `NaN` and `-0.0`
    /// masks `0.0`; the rule without its sentinels masks none of them; and
    /// the rule still prints and compares as its entries.
    #[test]
    fn a_long_list_keeps_its_entries_and_loses_them_whole() {
        let mut list: Vec<f64> = (1..=100).map(|k| -f64::from(k)).collect();
        list.extend([f64::NAN, -0.0, i64::MAX as f64]);
        let attributes = [Attribute::numbers("missing_value", list.clone())];
        let rule = CfUnpacking::from_attributes(&attributes);
        assert!(rule.fill.sorted.is_some());
        assert_eq!(rule.fill_values().len(), list.len());
        assert!(rule.fill_values()[101].is_sign_negative());
        for hit in [
            -1.0,
            -50.0,
            -100.0,
            0.0,
            -0.0,
            f64::NAN,
            -f64::NAN,
            2f64.powi(63),
        ] {
            assert!(rule.is_fill(hit), "{hit}");
        }
        for miss in [-101.0, -0.5, 1.0, f64::INFINITY, f64::MAX] {
            assert!(!rule.is_fill(miss), "{miss}");
        }
        let bare = rule.clone().without_sentinels();
        assert!(bare.fill_values().is_empty() && bare.fill.sorted.is_none());
        assert!(!bare.is_fill(-1.0) && !bare.is_fill(f64::NAN));
        assert_eq!(bare.value(-1.0), Some(-1.0));
        // A short list holds no sorted copy, and a long one equals its twin.
        let short = CfUnpacking::from_attributes(&[Attribute::number("missing_value", -1.0)]);
        assert!(short.fill.sorted.is_none());
        let twin = CfUnpacking::from_attributes(&attributes);
        assert_eq!(format!("{twin:?}"), format!("{rule:?}"));
        assert!(format!("{short:?}").contains("fill: [-1.0]"), "{short:?}");
        // The typed rule looks up the entries it reads, after a `float`'s
        // are narrowed and an `_Unsigned` one's are taken as stored.
        let tenths: Vec<f64> = (1..=10).map(|k| f64::from(k) / 10.0).collect();
        let float = CfUnpacking::from_typed_attributes(
            &ElementType::Float(32),
            &[Attribute::numbers("missing_value", tenths)],
        );
        assert!(float.is_fill(f64::from(0.1f32)) && !float.is_fill(0.1));
        let mut wrapped: Vec<f64> = (1..=9).map(f64::from).collect();
        wrapped.push(65535.0);
        let short = CfUnpacking::from_typed_attributes(
            &ElementType::Int(16),
            &[
                Attribute::numbers("missing_value", wrapped),
                Attribute::text("_Unsigned", "true"),
            ],
        );
        assert!(short.is_fill(-1.0) && !short.is_fill(65535.0));
        let other =
            CfUnpacking::from_attributes(&[Attribute::numbers("missing_value", vec![-2.0; 9])]);
        assert_ne!(
            other,
            CfUnpacking::from_attributes(&[Attribute::numbers("missing_value", vec![-3.0; 9])])
        );
        assert_eq!(
            other,
            CfUnpacking::from_attributes(&[Attribute::numbers("missing_value", vec![-2.0; 9])])
        );
    }
}

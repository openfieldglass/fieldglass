//! The codec chain: what a stored chunk has to be run through, backwards, to
//! become an array again.
//!
//! The two editions state the chain differently and mean the same thing.
//!
//! * **v2** splits it in two. `filters` is a list applied to the array before
//!   serialization, and `compressor` is a single codec applied to the bytes
//!   afterwards. Together they are one ordered pipeline: filters, then the
//!   compressor. A numcodecs `fixedscaleoffset` filter is an array→array
//!   step in that pipeline, as zarrs and zarr-python 3 treat it.
//! * **v3** states one `codecs` list, and gives each codec a declared kind —
//!   array→array (`transpose`), array→bytes (`bytes`, `sharding_indexed`), and
//!   bytes→bytes (`blosc`, `gzip`, `zstd`, `crc32c`). The list is in the same
//!   order the encoder applied them.
//!
//! Decoding is the list reversed. Nothing here re-derives a codec's parameters
//! from the array metadata: blosc's container states its own element size,
//! block size and inner compressor, so a `.zarray` whose `compressor.cname`
//! disagrees with the bytes is the bytes' word that counts.
//!
//! **This crate reads the codec half of the metadata and nothing else.** Which
//! chunk key covers which region of the array is
//! [`fieldglass-fetchplan`](https://docs.rs/fieldglass-fetchplan)'s question,
//! and walking a store to find the keys is a host's. The chunk *shape* is read
//! here because decoding needs it — a transpose has to know the axes it is
//! permuting, and the number of elements a chunk should hold is the only
//! statement of how long the decode must come out.

use crate::dtype::{DType, Endian, ScalarKind};
use crate::fixedscaleoffset::FixedScaleOffset;
use crate::grib::GribCodec;
use crate::shard::Sharding;
use crate::{blosc, crc32c, deflate, lz4, shuffle, zstd};
use fieldglass_core::FieldglassError;
use fieldglass_core::array::{MAX_CHUNK_BYTES, check_chunk_bytes};
use fieldglass_core::error::counted;
use fieldglass_core::output_limits;
use fieldglass_core::quoted;
use serde_json::Value;

/// One stage of a chain, in the direction the encoder applied it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Codec {
    /// The blosc meta-compressor. Self-describing: its own header states the
    /// element size, the inner compressor and which shuffle ran, so the
    /// configuration in the metadata is not consulted.
    Blosc,
    /// An RFC 1950 zlib stream — the numcodecs `zlib` codec.
    Zlib,
    /// An RFC 1952 gzip member — the numcodecs `gzip` codec and v3's `gzip`.
    Gzip,
    /// A zstd frame.
    Zstd,
    /// The numcodecs `lz4` codec: a four-byte little-endian length, then an
    /// LZ4 block.
    Lz4,
    /// A trailing CRC-32C over everything before it.
    Crc32c,
    /// The byte-transposition filter, over elements of this many bytes.
    Shuffle {
        /// The element width the transpose groups by.
        element_size: usize,
    },
    /// v3's array→bytes codec. Carries no transformation of its own beyond
    /// stating the byte order the elements were written in.
    Bytes {
        /// The stored byte order, or `None` for a one-byte element type, where
        /// the codec's `endian` is absent.
        endian: Option<Endian>,
    },
    /// An axis permutation applied before serialization. `order[k]` is the
    /// array axis that became stored axis `k`.
    Transpose {
        /// The permutation, as long as the array has dimensions.
        order: Vec<usize>,
    },
    /// v3's `sharding_indexed`: many inner chunks in one stored object, with an
    /// index saying where each is. A shard is decoded through
    /// [`crate::ChunkDecoder::decode_shard`] rather than as a plain chunk.
    ///
    /// It is an array→bytes codec, so the spec lets codecs stand on both
    /// sides of it:
    ///
    /// - **Before it**, array→array codecs. `transpose` is the one this crate
    ///   reads: the shard's inner grid, and each inner chunk, are laid out in
    ///   the transposed axis order, and a read puts the values back in the
    ///   array's own (#1343). Any other codec before it is refused when the
    ///   metadata is read.
    /// - **After it**, bytes→bytes codecs over the whole shard, its inner
    ///   chunks and its index together, such as a `gzip` (#1303).
    ///   [`crate::ChunkDecoder::decode_shard`] undoes them and then reads the
    ///   shard they give back. The stored object is then a compressed shard
    ///   whose index cannot be fetched by range, so
    ///   [`CodecChain::sharding`] is `None` for such a chain, and a read
    ///   fetches each shard whole. A codec there that is not bytes→bytes is
    ///   refused when the metadata is read, as the specification forbids it.
    Sharding(Box<Sharding>),
    /// numcodecs' `fixedscaleoffset` filter (#1823, #1833): an array→array
    /// step that stores each element as an
    /// integer or float code, `round((x - offset) * scale)`.
    ///
    /// It changes the element type. It is handed
    /// [`dtype`](FixedScaleOffset::dtype) elements on encode and hands on
    /// [`astype`](FixedScaleOffset::astype) codes, so the steps after it in
    /// the chain work on the codes.
    ///
    /// Today it is read only from a Zarr v2 array's `filters`; a Zarr v3
    /// `numcodecs.fixedscaleoffset` codec is not read yet. Boxed, as
    /// [`Sharding`](Self::Sharding) is, so that every other step stays as
    /// small as it was.
    FixedScaleOffset(Box<FixedScaleOffset>),
    /// kerchunk's `grib` codec (#2065): the stored chunk is one whole GRIB
    /// message, which a [`GribDecode`](crate::GribDecode) the caller hands
    /// in turns into the array's values or the grid's coordinates. It stands
    /// alone in its chain: [`ChunkDecoder`](crate::ChunkDecoder) refuses one
    /// beside any other codec. Read from a Zarr v2 array's `filters` and from
    /// a v3 `codecs` list. Boxed, as [`Sharding`](Self::Sharding) is.
    Grib(Box<GribCodec>),
}

/// What numcodecs' `Shuffle` does with no `elementsize`: `__init__(elementsize=4)`,
/// confirmed against numcodecs 0.16.5.
const SHUFFLE_DEFAULT_ELEMENT_SIZE: usize = 4;

impl Codec {
    /// Parse one v2 codec object: `{"id": "...", ...}`.
    ///
    /// A `shuffle` filter that states no `elementsize` takes numcodecs'
    /// default of 4, which is what the writer's own default meant
    /// ([`SHUFFLE_DEFAULT_ELEMENT_SIZE`]).
    pub(crate) fn from_v2(value: &Value) -> Result<Self, FieldglassError> {
        let id = value.get("id").and_then(Value::as_str).ok_or_else(|| {
            FieldglassError::Parse(
                "a Zarr v2 codec object states no `id`, so nothing names what it is".to_string(),
            )
        })?;
        match id {
            "blosc" => Ok(Self::Blosc),
            "zlib" => Ok(Self::Zlib),
            "gzip" => Ok(Self::Gzip),
            "zstd" => Ok(Self::Zstd),
            "lz4" => Ok(Self::Lz4),
            "shuffle" => Ok(Self::Shuffle {
                // Absent is numcodecs' default, 4, whatever the array's width
                // (`Shuffle.__init__(elementsize=4)`): a bare filter on 8-byte
                // data was written as 4-byte shuffled. A value that is not a
                // whole number is a malformed filter, and shuffling at
                // another width would scramble the bytes without a word
                // (#1970).
                element_size: match value.get("elementsize") {
                    None => SHUFFLE_DEFAULT_ELEMENT_SIZE,
                    Some(stated) => stated
                        .as_u64()
                        .and_then(|n| usize::try_from(n).ok())
                        .ok_or_else(|| {
                            FieldglassError::Parse(format!(
                                "a Zarr v2 `shuffle` filter states `elementsize` {stated}, \
                                 which is not a whole number of bytes"
                            ))
                        })?,
                },
            }),
            // kerchunk writes it as the one filter, with no compressor, but
            // the chain is checked for that where it is assembled, so the
            // refusal can say what else it found.
            "grib" => Ok(Self::Grib(Box::new(GribCodec::from_options(
                Some(value),
                true,
            )?))),
            // Read by `CodecChain::from_v2` from the filters, where the
            // element type it is handed is known (#1823). As the compressor,
            // which must be bytes→bytes, it is refused.
            "fixedscaleoffset" => Err(FieldglassError::UnsupportedSection(
                "a Zarr v2 `fixedscaleoffset` codec is decoded only as a filter, not as the \
                 compressor"
                    .to_string(),
            )),
            other => Err(unsupported(other, V2_REFUSAL.0, V2_REFUSAL.1)),
        }
    }

    /// Parse one v3 codec object: `{"name": "...", "configuration": {...}}`.
    pub(crate) fn from_v3(value: &Value, dtype: DType) -> Result<Self, FieldglassError> {
        let name = value.get("name").and_then(Value::as_str).ok_or_else(|| {
            FieldglassError::Parse(
                "a Zarr v3 codec object states no `name`, so nothing names what it is".to_string(),
            )
        })?;
        let config = value.get("configuration");
        match name {
            "blosc" => Ok(Self::Blosc),
            "gzip" => Ok(Self::Gzip),
            "zstd" => Ok(Self::Zstd),
            "crc32c" => Ok(Self::Crc32c),
            "bytes" => {
                // Absent is the spec's default, and what zarr-python writes when
                // it writes nothing. A value that is not a string is refused,
                // not read as little-endian: `1` would give the wrong numbers
                // without a word (#1970).
                let endian = match config.and_then(|c| c.get("endian")) {
                    None => Endian::Little,
                    Some(Value::String(s)) if s == "little" => Endian::Little,
                    Some(Value::String(s)) if s == "big" => Endian::Big,
                    Some(other) => {
                        return Err(FieldglassError::Parse(format!(
                            "Zarr v3 `bytes` codec states endian {}",
                            match other {
                                Value::String(s) => quoted(s),
                                v => v.to_string(),
                            }
                        )));
                    }
                };
                Ok(Self::Bytes {
                    endian: (dtype.size > 1).then_some(endian),
                })
            }
            "transpose" => {
                let order = config
                    .and_then(|c| c.get("order"))
                    .and_then(Value::as_array)
                    .ok_or_else(|| {
                        FieldglassError::Parse(
                            "Zarr v3 `transpose` codec states no `order`".to_string(),
                        )
                    })?
                    .iter()
                    .map(|v| {
                        v.as_u64()
                            .and_then(|n| usize::try_from(n).ok())
                            .ok_or_else(|| {
                                FieldglassError::Parse(
                                    "Zarr v3 `transpose` order holds a value that is not an \
                                     axis number"
                                        .to_string(),
                                )
                            })
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                Ok(Self::Transpose { order })
            }
            "grib" => Ok(Self::Grib(Box::new(GribCodec::from_options(
                config, false,
            )?))),
            "sharding_indexed" => Ok(Self::Sharding(Box::new(Sharding::from_v3(
                config.ok_or_else(|| {
                    FieldglassError::Parse(
                        "Zarr v3 `sharding_indexed` codec states no configuration".to_string(),
                    )
                })?,
                dtype,
            )?))),
            other => Err(unsupported(other, V3_REFUSAL.0, V3_REFUSAL.1)),
        }
    }
}

/// A refusal of a codec this crate does not decode, naming those it does.
///
/// `also` follows the list, for what one metadata version alone decodes: the
/// `fixedscaleoffset` filter is read in v2 `filters` only, so a v3 refusal
/// must not name it as decoded.
fn unsupported(name: &str, kind: &str, also: &str) -> FieldglassError {
    FieldglassError::UnsupportedSection(format!(
        "Zarr {kind} {name} is not decoded (blosc, zlib, gzip, zstd, lz4, shuffle, \
         bytes, transpose, crc32c, sharding_indexed and kerchunk's grib are{also})",
        name = quoted(name)
    ))
}

/// What [`Codec::from_v2`] hands [`unsupported`] for a numcodecs id it does
/// not decode, as `(kind, also)`.
const V2_REFUSAL: (&str, &str) = ("numcodecs id", ", and fixedscaleoffset as a filter");

/// The same for a v3 codec name, which [`Codec::from_v3`] hands it.
const V3_REFUSAL: (&str, &str) = ("v3 codec name", "");

/// The codec `refusal` refuses as one this crate does not decode, of those
/// `source` names (#1136), or `None` when the refusal is anything else.
///
/// A store lists an array whose chain does not build, and marks it with the
/// read's refusal. This names the codec in that refusal as data, so a host can
/// say "can't be read in this build: bz2" in its own words. It is told by the
/// words [`unsupported`] gives, so the one list of what is decoded stays the
/// parsers' own arms. Every codec name `source` states is a candidate, at any
/// depth: a `sharding_indexed` codec's inner `codecs` and `index_codecs`
/// too.
pub(crate) fn refused_codec(
    refusal: &FieldglassError,
    source: &crate::metadata::CodecSource,
) -> Option<String> {
    let FieldglassError::UnsupportedSection(said) = refusal.kind() else {
        return None;
    };
    let mut pending: Vec<&Value> = Vec::new();
    match source {
        crate::metadata::CodecSource::V2 {
            compressor,
            filters,
            ..
        } => {
            pending.extend(compressor.iter());
            pending.extend(filters.iter());
        }
        crate::metadata::CodecSource::V3 { codecs } => pending.push(codecs),
    }
    // A stack rather than recursion: the document is somebody else's, and
    // shards nested deep must not grow the call stack.
    while let Some(value) = pending.pop() {
        match value {
            Value::Array(list) => pending.extend(list),
            Value::Object(codec) => {
                let named = |key: &str, (kind, also): (&str, &str)| {
                    let name = codec.get(key).and_then(Value::as_str)?;
                    matches!(
                        unsupported(name, kind, also),
                        FieldglassError::UnsupportedSection(m) if &m == said
                    )
                    .then(|| name.to_string())
                };
                if let Some(name) = named("id", V2_REFUSAL).or_else(|| named("name", V3_REFUSAL)) {
                    return Some(name);
                }
                if let Some(config) = codec.get("configuration") {
                    pending.extend(config.get("codecs"));
                    pending.extend(config.get("index_codecs"));
                }
            }
            _ => {}
        }
    }
    None
}

/// A dtype as a v2 document spells it, for a refusal.
fn spelled(dtype: DType) -> String {
    let order = match dtype.endian {
        Some(Endian::Little) => '<',
        Some(Endian::Big) => '>',
        None => '|',
    };
    let kind = match dtype.kind {
        ScalarKind::Bool => 'b',
        ScalarKind::Int => 'i',
        ScalarKind::Uint => 'u',
        ScalarKind::Float => 'f',
    };
    format!("{order}{kind}{}", dtype.size)
}

/// An ordered pipeline, held in the direction the encoder applied it.
///
/// [`steps`](Self::steps) is the whole chain: every stage the decode undoes,
/// a Zarr v2 `fixedscaleoffset` filter ([`Codec::FixedScaleOffset`])
/// included, so a chain built from that list with [`new`](Self::new) is equal
/// to the one it came from (#1833).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CodecChain {
    steps: Vec<Codec>,
}

impl CodecChain {
    /// A chain from an explicit list, in encode order.
    #[must_use]
    pub fn new(steps: Vec<Codec>) -> Self {
        Self { steps }
    }

    /// This chain with `step` applied before everything in it, such as the
    /// axis permutation of a v2 array in Fortran order.
    pub(crate) fn prepended(mut self, step: Codec) -> Self {
        self.steps.insert(0, step);
        self
    }

    /// Every stage of the chain, in the order the encoder applied them.
    ///
    /// The list is complete: a Zarr v2 `fixedscaleoffset` filter is listed
    /// as [`Codec::FixedScaleOffset`] in the place the encoder ran it, and
    /// [`new`](Self::new) over this list gives back an equal chain.
    #[must_use]
    pub fn steps(&self) -> &[Codec] {
        &self.steps
    }

    /// The refusal for a chunk of `shape`, of elements `element_size` bytes
    /// wide, whose length in bytes overflows a `usize`, as a 32-bit target's
    /// does past 4 GiB: past the ceiling one chunk may decode to when this
    /// chain decompresses it, as the HDF5 reader refuses the same chunk on
    /// every target (#970, #2813), and `parse` when it does not, since such
    /// a chunk is read at its stored size.
    pub(crate) fn overflow(
        &self,
        shape: &[usize],
        element_size: usize,
        parse: FieldglassError,
    ) -> FieldglassError {
        if !self.steps.iter().any(Codec::decompresses) {
            return parse;
        }
        let bytes = shape
            .iter()
            .fold(element_size as u64, |acc, &n| acc.saturating_mul(n as u64));
        fieldglass_core::array::ArrayError::ChunkTooLarge {
            bytes,
            limit: MAX_CHUNK_BYTES,
        }
        .into()
    }

    /// Whether [`steps`](Self::steps) holds a [`Codec::FixedScaleOffset`].
    ///
    /// When it does, the decode turns the filter's stored codes back into the
    /// array's values.
    #[deprecated(
        since = "0.7.0",
        note = "`steps()` lists the filter; look for `Codec::FixedScaleOffset` there"
    )]
    #[must_use]
    pub fn has_value_filters(&self) -> bool {
        self.steps
            .iter()
            .any(|step| matches!(step, Codec::FixedScaleOffset(_)))
    }

    /// kerchunk's `grib` codec, when it is this chain's one step (#2065).
    ///
    /// A chain that holds it beside another codec answers `None` here, and
    /// [`ChunkDecoder::from_metadata`](crate::ChunkDecoder::from_metadata)
    /// refuses that chain.
    #[must_use]
    pub fn grib(&self) -> Option<&GribCodec> {
        match self.steps.as_slice() {
            [Codec::Grib(codec)] => Some(codec),
            _ => None,
        }
    }

    /// The `sharding_indexed` codec at the end of this chain, if there is one.
    ///
    /// Only a sharding codec with nothing after it makes the array's chunks
    /// shards a read can index: see [`Codec::Sharding`]. A shard behind a
    /// bytes→bytes codec still decodes, whole, through
    /// [`ChunkDecoder::decode_shard`](crate::ChunkDecoder::decode_shard)
    /// (#1303), and [`split_at_sharding`](Self::split_at_sharding) finds its
    /// sharding codec.
    #[must_use]
    pub fn sharding(&self) -> Option<&Sharding> {
        match self.split_at_sharding() {
            Some((_, spec, [])) => Some(spec),
            _ => None,
        }
    }

    /// The chain split around its last `sharding_indexed` codec: the steps
    /// the encoder applied before it, the codec itself, and the steps after
    /// it, all in encode order. `None` for a chain with no sharding codec.
    #[must_use]
    pub fn split_at_sharding(&self) -> Option<(&[Codec], &Sharding, &[Codec])> {
        let at = self
            .steps
            .iter()
            .rposition(|step| matches!(step, Codec::Sharding(_)))?;
        let Codec::Sharding(spec) = &self.steps[at] else {
            return None;
        };
        Some((&self.steps[..at], spec, &self.steps[at + 1..]))
    }

    /// The one axis permutation the steps before this chain's sharding codec
    /// apply to a shard of `rank` dimensions (#1343): `order[k]` is the array
    /// axis that became the shard's stored axis `k`, as for
    /// [`Codec::Transpose`]. `None` when the shard is stored in the array's
    /// own axis order, which includes a chain that is not sharded.
    ///
    /// This is the route between the array's axis order and the one the
    /// public [`ShardLayout`](crate::ShardLayout) and
    /// [`Sharding`] methods work in. Their `outer_shape` is
    /// the array's chunk shape permuted into stored order,
    /// `outer[k] = chunk_shape[order[k]]`, which
    /// [`StoredShape::new`](crate::StoredShape::new) builds from this chain
    /// (#1368); the inner shape, inner grid and an
    /// inner chunk's bytes they return are in stored order, and `order` maps
    /// each stored axis back to the array's.
    ///
    /// Several transposes compose into one. Allocates only when there is a
    /// transpose to compose, so a plain sharded read pays nothing for it.
    ///
    /// # Errors
    ///
    /// A codec before the sharding codec that is not a `transpose`, which is
    /// the only array→array codec this crate reads, and an order that is not
    /// a permutation of `rank` axes.
    pub fn shard_order(&self, rank: usize) -> Result<Option<Vec<usize>>, FieldglassError> {
        match self.split_at_sharding() {
            Some((before, _, _)) => compose_transposes(before, rank),
            None => Ok(None),
        }
    }

    /// Read a v2 array's `filters` then `compressor` as one pipeline.
    ///
    /// `dtype` is the array's element type. A `fixedscaleoffset` filter must
    /// be handed elements of the type it states, and hands on its `astype`:
    /// the first one is handed the array's own type, and one after it the
    /// codes of the one before.
    pub(crate) fn from_v2(
        compressor: Option<&Value>,
        filters: Option<&Value>,
        dtype: DType,
    ) -> Result<Self, FieldglassError> {
        let mut steps = Vec::new();
        // The element type the next filter is handed on encode.
        let mut handed = dtype;
        // Filters run first on encode, so they are undone last on decode.
        if let Some(list) = filters.filter(|v| !v.is_null()) {
            let list = list.as_array().ok_or_else(|| {
                FieldglassError::Parse("Zarr v2 `filters` is not a list".to_string())
            })?;
            for filter in list {
                if filter.get("id").and_then(Value::as_str) == Some("fixedscaleoffset") {
                    let filter = FixedScaleOffset::from_v2(filter)?;
                    if filter.dtype != handed {
                        return Err(FieldglassError::Parse(format!(
                            "a Zarr v2 `fixedscaleoffset` filter states dtype {}, but is \
                             handed {} elements, so what it decodes is not what the array \
                             holds",
                            quoted(&spelled(filter.dtype)),
                            quoted(&spelled(handed))
                        )));
                    }
                    handed = filter.astype;
                    steps.push(Codec::FixedScaleOffset(Box::new(filter)));
                } else {
                    steps.push(Codec::from_v2(filter)?);
                }
            }
        }
        if let Some(codec) = compressor.filter(|v| !v.is_null()) {
            steps.push(Codec::from_v2(codec)?);
        }
        Ok(Self { steps })
    }

    /// Read a v3 array's `codecs` list.
    pub(crate) fn from_v3(codecs: &Value, dtype: DType) -> Result<Self, FieldglassError> {
        let list = codecs
            .as_array()
            .ok_or_else(|| FieldglassError::Parse("Zarr v3 `codecs` is not a list".to_string()))?;
        let steps = list
            .iter()
            .map(|codec| Codec::from_v3(codec, dtype))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self::new(steps))
    }

    /// The byte order the chain's `bytes` codec states, if it has one.
    ///
    /// A sharded array's own chain holds only `sharding_indexed`; the elements
    /// live in the inner chunks, so the `bytes` codec is in the *inner* chain
    /// and the order is read from there. Missing that is not a subtle failure —
    /// nothing states the order at all, and every sharded array is refused.
    pub(crate) fn declared_endian(&self) -> Option<Endian> {
        self.steps.iter().find_map(|step| match step {
            Codec::Bytes { endian } => *endian,
            Codec::Sharding(spec) => spec.inner_endian(),
            // The decode hands back numbers, not bytes, so no stored order
            // reaches them; little is the one `read_values` is then never
            // asked to apply.
            Codec::Grib(_) => Some(Endian::Little),
            _ => None,
        })
    }

    /// Run the chain backwards over one stored chunk.
    ///
    /// `expected` is how many bytes the chunk must come out as — the element
    /// count times the element width. A compressed chunk is attacker-controlled
    /// and its ratio unbounded, so without a ceiling a few hundred bytes on
    /// disk can name an arbitrary allocation. Each decompression step is held
    /// to the most its own output can be ([`ceilings`]), which is
    /// `expected` itself unless a codec ahead of it in the chain grows the
    /// bytes, and the result must be exactly `expected` at the end.
    ///
    /// Those lengths are the metadata's, so a compressed chunk past 256 MiB
    /// ([`MAX_CHUNK_BYTES`]) is refused before any step runs, as
    /// [`ArrayError::ChunkTooLarge`](fieldglass_core::array::ArrayError::ChunkTooLarge)
    /// ([`Self::check_ceiling`], #2804).
    pub(crate) fn decode(
        &self,
        stored: &[u8],
        expected: usize,
        shape: &[usize],
        element_size: usize,
    ) -> Result<Vec<u8>, FieldglassError> {
        // Refused before any step runs: behind a `gzip`, say, the codecs
        // after the sharding codec would otherwise be held to the chunk's
        // length, and a shard, which also holds its index, would be reported
        // as a corrupt stream (#1303).
        if self
            .steps
            .iter()
            .any(|step| matches!(step, Codec::Sharding(_)))
        {
            return Err(FieldglassError::WrongLayout(
                "this array's chunks are shards; decode them with `decode_shard`, \
                 which reads the index that says where each inner chunk is"
                    .to_string(),
            ));
        }
        self.check_ceiling(expected, element_size)?;
        let data = if self
            .steps
            .iter()
            .any(|step| matches!(step, Codec::FixedScaleOffset(_)))
        {
            self.undo_with_values(stored, expected, shape, element_size)?
        } else {
            undo(&self.steps, stored, expected, shape, element_size)?
        };
        if data.len() != expected {
            return Err(FieldglassError::Parse(format!(
                "chunk decoded to {counted_a}, not the {expected} its shape and element type \
                 require",
                counted_a = counted(data.len(), "byte")
            )));
        }
        Ok(data)
    }

    /// Refuse, as
    /// [`ArrayError::ChunkTooLarge`](fieldglass_core::array::ArrayError::ChunkTooLarge),
    /// a compressed chunk that decodes to more than [`MAX_CHUNK_BYTES`], or
    /// whose decompressors would be asked to produce more than that (#2804):
    /// the refusal the HDF5 reader gives the same chunk read out of its file.
    ///
    /// `expected` is the chunk's decoded length, as [`Self::decode`] takes
    /// it. A chain with a decompressor anywhere in it (`blosc`, `zlib`,
    /// `gzip`, `zstd`, `lz4`) is refused when `expected` is past the limit,
    /// as the HDF5 reader refuses a chunk past it when any filter runs. A
    /// `fixedscaleoffset` filter also cuts the chain into runs, each decoded
    /// to its own length ([`Self::undo_with_values`]): the filter's codes for
    /// the run after each, as many as the chunk holds at its `astype` width,
    /// which may be wider than the chunk's. A run with a decompressor in it
    /// is refused past the limit too, with the length it would decode to. A
    /// chain with no decompressor is not held to the limit: its output is at
    /// most eight times the bytes it is handed, which the store already
    /// holds, as the HDF5 reader reads an unfiltered chunk at its stored
    /// size.
    pub(crate) fn check_ceiling(
        &self,
        expected: usize,
        element_size: usize,
    ) -> Result<(), FieldglassError> {
        if !self.steps.iter().any(Codec::decompresses) {
            return Ok(());
        }
        check_chunk_bytes(expected as u64)?;
        let count = expected.checked_div(element_size).unwrap_or(0) as u64;
        let mut run = expected as u64;
        let mut compressed = false;
        for step in &self.steps {
            if let Codec::FixedScaleOffset(filter) = step {
                if compressed {
                    check_chunk_bytes(run)?;
                }
                run = count.saturating_mul(filter.astype.size as u64);
                compressed = false;
            } else {
                compressed |= step.decompresses();
            }
        }
        if compressed {
            check_chunk_bytes(run)?;
        }
        Ok(())
    }

    /// [`Self::decode`] for a chain with `fixedscaleoffset` filters (#1823).
    ///
    /// The filters cut the steps into runs. Undone last to first, each run
    /// decodes to the elements the filter after it in encode order was
    /// handed: as many as the chunk holds, at that filter's `astype` width,
    /// and exactly that many bytes. The filter then turns them into its
    /// `dtype` elements, which the run before it was handed. Each run's
    /// decompressors are held to its own length, as a chain with no filter is
    /// held to the chunk's.
    fn undo_with_values(
        &self,
        stored: &[u8],
        expected: usize,
        shape: &[usize],
        element_size: usize,
    ) -> Result<Vec<u8>, FieldglassError> {
        let count = expected.checked_div(element_size).ok_or_else(|| {
            FieldglassError::Parse("a chunk of zero-byte elements holds nothing".to_string())
        })?;
        let mut data = stored.to_vec();
        let mut end = self.steps.len();
        // The last filter before `end`, in encode order.
        while let Some((at, filter)) =
            self.steps[..end]
                .iter()
                .enumerate()
                .rev()
                .find_map(|(at, step)| match step {
                    Codec::FixedScaleOffset(filter) => Some((at, filter)),
                    _ => None,
                })
        {
            let width = filter.astype.size;
            let len = count.checked_mul(width).ok_or_else(|| {
                FieldglassError::Parse(format!(
                    "a chunk of {count} `fixedscaleoffset` codes of {width} bytes overflows \
                     an address"
                ))
            })?;
            data = undo(&self.steps[at + 1..end], &data, len, shape, width)?;
            if data.len() != len {
                return Err(FieldglassError::Parse(format!(
                    "chunk decoded to {counted_a} of `fixedscaleoffset` codes, not the {len} its \
                     {elements} of {counted_b} {require}",
                    elements = counted(count, "element"),
                    require = if count == 1 { "requires" } else { "require" },
                    counted_a = counted(data.len(), "byte"),
                    counted_b = counted(width, "byte")
                )));
            }
            data = filter.decode(&data)?;
            end = at;
        }
        undo(&self.steps[..end], &data, expected, shape, element_size)
    }

    /// The most a shard's inner chunk handed to this chain as `len` bytes is
    /// stored as (#1303): each step's [`Codec::growth`] in turn, held to the
    /// same cap of twice `len` and [`CHAIN_SLACK`] as [`ceilings`].
    pub(crate) fn encoded_bound(&self, len: usize) -> u64 {
        let most = (len as u64)
            .saturating_mul(2)
            .saturating_add(CHAIN_SLACK as u64);
        self.steps
            .iter()
            .fold(len as u64, |len, step| step.growth(len))
            .min(most)
    }
}

/// Fill `out`, one entry per step, with the most each step may decode to,
/// in encode order: what the encoder could have handed it (#1012).
///
/// v3 lets bytes→bytes codecs come in any order, so a step's input is not
/// always the chunk. Behind `[bytes, crc32c, zstd]`, zstd decodes to the
/// chunk and its 4-byte checksum; behind `[bytes, zstd, gzip]`, gzip
/// decodes to a zstd frame, which on data that does not compress is longer
/// than the chunk. So the chain is walked forward from `expected`, each
/// step growing the length by its worst case as an encoder
/// ([`Codec::growth`]).
///
/// The growth compounds, and the chain is the metadata's to choose: a few
/// hundred `gzip` entries would lift the ceiling past any allocation. So no
/// ceiling is more than twice `expected` and [`CHAIN_SLACK`] bytes, which
/// holds any real chain: on data that does not compress a compressor adds
/// well under 1% and a few dozen bytes of framing.
fn ceilings(steps: &[Codec], expected: usize, out: &mut [usize]) {
    let most = expected.saturating_mul(2).saturating_add(CHAIN_SLACK);
    let mut len = expected as u64;
    for (step, ceiling) in steps.iter().zip(out) {
        *ceiling = len.min(most as u64) as usize;
        len = step.growth(len);
    }
}

/// Run `steps` backwards over `stored`, each held to the most it may decode to
/// when the first step was handed `expected` bytes ([`ceilings`]). The length
/// that comes out is the caller's to check.
fn undo(
    steps: &[Codec],
    stored: &[u8],
    expected: usize,
    shape: &[usize],
    element_size: usize,
) -> Result<Vec<u8>, FieldglassError> {
    // On the stack for any real chain: an allocation per chunk shows in
    // every Zarr row of the perf gate.
    let mut inline = [0; INLINE_STEPS];
    let mut spilled = Vec::new();
    let limits = if steps.len() <= INLINE_STEPS {
        &mut inline[..steps.len()]
    } else {
        spilled.resize(steps.len(), 0);
        &mut spilled[..]
    };
    ceilings(steps, expected, limits);
    let mut data = stored.to_vec();
    for (step, &limit) in steps.iter().zip(limits.iter()).rev() {
        data = match step {
            Codec::Blosc => blosc::decompress(&data, limit)?,
            Codec::Zlib => deflate::inflate_zlib(&data, limit)?,
            Codec::Gzip => deflate::inflate_gzip(&data, limit)?,
            Codec::Zstd => zstd::decompress(&data, limit)?,
            Codec::Lz4 => lz4::decompress_numcodecs(&data, limit)?,
            Codec::Crc32c => crc32c::verify_and_strip(&data)?,
            Codec::Shuffle { element_size } => shuffle::unshuffle(&data, *element_size),
            // The byte order it states is carried on the element type, not
            // applied to the buffer: the values are read in that order
            // rather than swapped in place.
            Codec::Bytes { .. } => data,
            Codec::Transpose { order } => untranspose(&data, shape, order, element_size)?,
            // Both callers keep the sharding codec out of `steps`.
            Codec::Sharding(_) => {
                return Err(FieldglassError::WrongLayout(
                    "a shard nested inside a shard's codecs is not decoded".to_string(),
                ));
            }
            // `CodecChain::decode` cuts the chain at each filter, so that each
            // run is held to the length of the codes it decodes to, and
            // undoes the filters between the runs. Nothing else hands one
            // here: a sharding codec has none on either side.
            Codec::FixedScaleOffset(filter) => filter.decode(&data)?,
            // A GRIB message decodes through `ChunkDecoder::decode_grib`,
            // which is handed the decoder this crate does not have.
            Codec::Grib(_) => return Err(crate::grib::decode_without_grib()),
        };
    }
    Ok(data)
}

/// Undo the codecs `after` a sharding codec over one stored shard (#1303):
/// the bytes the sharding codec wrote, its inner chunks and its index.
///
/// `bound` is the most the sharding codec can have written
/// ([`Sharding::encoded_bound`]), which the last codec undone is held to,
/// as a plain chunk's codecs are held to the chunk. [`check_unwrap`] holds
/// both to the ceiling first.
pub(crate) fn unwrap_shard(
    after: &[Codec],
    stored: &[u8],
    shard_bytes: usize,
    bound: usize,
) -> Result<Vec<u8>, FieldglassError> {
    check_after_sharding(after)?;
    check_unwrap(after, shard_bytes, bound)?;
    undo(after, stored, bound, &[], 1)
}

/// Refuse a shard whose codecs `after` the sharding codec decompress it
/// whole (#2804), as [`unwrap_shard`] would be asked to, before it is read.
///
/// When one of them decompresses, the shard is held to the ceiling a chunk
/// is: `shard_bytes`, the elements it holds, past [`MAX_CHUNK_BYTES`] is
/// refused as
/// [`ArrayError::ChunkTooLarge`](fieldglass_core::array::ArrayError::ChunkTooLarge).
/// `bound`, the most those codecs may then be asked to produce (the inner
/// chunks at their own codecs' worst, and the index), is held to twice the
/// ceiling, the most the HDF5 reader
/// lets a codec behind another grow a chunk to. A real shard under the
/// ceiling is bounded by far less: each inner chunk's codecs add well under
/// 1% and a few dozen bytes, and the index 16 bytes a chunk. Past it the
/// shard is refused as unsupported, with that bound, which is not what it
/// decodes to: the shard's inner chunks are small and many, or wrapped in
/// many codecs.
pub(crate) fn check_unwrap(
    after: &[Codec],
    shard_bytes: usize,
    bound: usize,
) -> Result<(), FieldglassError> {
    if !after.iter().any(Codec::decompresses) {
        return Ok(());
    }
    check_chunk_bytes(shard_bytes as u64)?;
    let most = MAX_CHUNK_BYTES.saturating_mul(2);
    if bound as u64 > most {
        return Err(FieldglassError::UnsupportedSection(format!(
            "this array's shards are compressed whole, and the codecs inside one \
             could write up to {bound} bytes of it, more than the {most} this \
             reader lets the codecs over a shard decompress to. The file may be \
             fine, or it may be damaged."
        )));
    }
    Ok(())
}

/// Refuse a codec after a sharding codec that is not bytes→bytes. The
/// specification orders a chain as array→array codecs, exactly one
/// array→bytes codec, then bytes→bytes codecs, so `bytes`, `transpose` or a
/// second `sharding_indexed` there is not a chain it allows.
pub(crate) fn check_after_sharding(after: &[Codec]) -> Result<(), FieldglassError> {
    match after.iter().find(|step| {
        matches!(
            step,
            Codec::Bytes { .. }
                | Codec::Transpose { .. }
                | Codec::Sharding(_)
                | Codec::FixedScaleOffset(_)
                | Codec::Grib(_)
        )
    }) {
        Some(step) => Err(FieldglassError::Parse(format!(
            "a codec chain states codec {} after `sharding_indexed`, where the \
             specification allows only bytes-to-bytes codecs",
            step.name()
        ))),
        None => Ok(()),
    }
}

/// The longest chain whose ceilings [`CodecChain::decode`] holds on the
/// stack. numcodecs and zarr-python chains are a handful of steps; a longer
/// one still decodes, with its ceilings on the heap.
const INLINE_STEPS: usize = 8;

/// The room a chain's ceilings have past twice the chunk ([`ceilings`]):
/// the fixed framing of many codecs on a chunk too small for twice its length
/// to hold them. zstd's margin is the largest, at most 64 bytes.
const CHAIN_SLACK: usize = 4096;

impl Codec {
    /// Whether undoing this codec decompresses, so that what it decodes to
    /// is not bounded by the bytes it is handed.
    fn decompresses(&self) -> bool {
        matches!(
            self,
            Self::Blosc | Self::Zlib | Self::Gzip | Self::Zstd | Self::Lz4
        )
    }

    /// The codec's name as the metadata spells it, for a refusal.
    pub(crate) fn name(&self) -> &'static str {
        match self {
            Self::Blosc => "`blosc`",
            Self::Zlib => "`zlib`",
            Self::Gzip => "`gzip`",
            Self::Zstd => "`zstd`",
            Self::Lz4 => "`lz4`",
            Self::Crc32c => "`crc32c`",
            Self::Shuffle { .. } => "`shuffle`",
            Self::Bytes { .. } => "`bytes`",
            Self::Transpose { .. } => "`transpose`",
            Self::Sharding(_) => "`sharding_indexed`",
            Self::FixedScaleOffset(_) => "`fixedscaleoffset`",
            Self::Grib(_) => "`grib`",
        }
    }

    /// The most this codec writes when handed `len` bytes on encode.
    ///
    /// - `crc32c` appends its 4-byte checksum.
    /// - `shuffle`, `bytes` and `transpose` reorder and keep the length.
    /// - `blosc` falls back to copying a buffer it cannot shrink, behind its
    ///   16-byte header: `BLOSC_MAX_OVERHEAD` in `blosc.h`.
    /// - `zlib` and `gzip` are zlib's `deflateBound`
    ///   ([`output_limits::deflate_compress_bound`]) and their wrapper: 6 bytes for
    ///   zlib (RFC 1950 §2.2), 18 for a gzip member with no optional header
    ///   fields (RFC 1952 §2.3), which is what numcodecs writes.
    /// - `zstd` is `ZSTD_COMPRESSBOUND` ([`output_limits::zstd_compress_bound`]).
    /// - numcodecs `lz4` is `LZ4_COMPRESSBOUND`, `len + len/255 + 16`, behind
    ///   its 4-byte length.
    /// - A shard is never decoded as a plain chunk: [`CodecChain::decode`]
    ///   refuses a chain that holds one before any step runs, so no ceiling
    ///   is taken from this. The codecs after it, such as a `gzip` over the
    ///   whole shard (#1303), are held instead by
    ///   [`ChunkDecoder::decode_shard`](crate::ChunkDecoder::decode_shard) to
    ///   what the sharding codec can have written: each inner chunk grown by
    ///   its own codecs, and the index, 16 bytes per inner chunk and 4 more
    ///   for a `crc32c` ([`Sharding::encoded_bound`]).
    /// - `fixedscaleoffset` keeps the element count and changes the width,
    ///   from its `dtype` to its `astype`.
    fn growth(&self, len: u64) -> u64 {
        match self {
            Self::Crc32c => len.saturating_add(4),
            Self::Shuffle { .. } | Self::Bytes { .. } | Self::Transpose { .. } => len,
            Self::Blosc => len.saturating_add(16),
            Self::Zlib => output_limits::deflate_compress_bound(len).saturating_add(6),
            Self::Gzip => output_limits::deflate_compress_bound(len).saturating_add(18),
            Self::Zstd => output_limits::zstd_compress_bound(len),
            Self::Lz4 => len.saturating_add(len / 255).saturating_add(16 + 4),
            Self::Sharding(_) => len,
            Self::FixedScaleOffset(filter) => len
                .div_ceil(filter.dtype.size as u64)
                .saturating_mul(filter.astype.size as u64),
            // Never a step a byte chain undoes: `undo` refuses it, and
            // `ChunkDecoder` admits it only alone.
            Self::Grib(_) => len,
        }
    }
}

/// The steps before a `sharding_indexed` codec, `before`, composed into one
/// axis permutation of `rank` axes: see [`CodecChain::shard_order`].
pub(crate) fn compose_transposes(
    before: &[Codec],
    rank: usize,
) -> Result<Option<Vec<usize>>, FieldglassError> {
    let mut composed: Option<Vec<usize>> = None;
    for step in before {
        let order = match step {
            Codec::Transpose { order } => order,
            // An array→array codec, so valid here per the specification, but
            // read today only from a Zarr v2 array's filters, which has no
            // sharding codec to stand before (#1833).
            Codec::FixedScaleOffset(_) => {
                return Err(FieldglassError::UnsupportedSection(
                    "a `fixedscaleoffset` filter before `sharding_indexed` is not read; \
                     only `transpose` is read there"
                        .to_string(),
                ));
            }
            // Every other codec this crate parses is array→bytes or
            // bytes→bytes, and the specification puts only array→array codecs
            // before the one array→bytes codec, so a chain naming one here is
            // not valid (#1061). An array→array codec this crate does not
            // read is refused when its name is parsed.
            _ => {
                return Err(FieldglassError::Parse(format!(
                    "a Zarr v3 array states codec {} before `sharding_indexed`, where \
                     the specification allows only array-to-array codecs",
                    step.name()
                )));
            }
        };
        check_permutation(order, rank)?;
        // The earlier steps' stored axis `order[k]` became this step's stored
        // axis `k`, so the array axis behind it is the earlier composition's
        // entry there.
        composed = Some(match composed {
            None => order.clone(),
            Some(earlier) => order.iter().map(|&axis| earlier[axis]).collect(),
        });
    }
    // The identity, spelled out, is no permutation at all.
    Ok(composed.filter(|order| order.iter().enumerate().any(|(k, &axis)| k != axis)))
}

/// Refuse a transpose `order` that is not a permutation of `rank` axes.
fn check_permutation(order: &[usize], rank: usize) -> Result<(), FieldglassError> {
    if order.len() != rank {
        return Err(FieldglassError::Parse(format!(
            "a transpose order of {} {} cannot apply to a {rank}-dimensional chunk",
            order.len(),
            if order.len() == 1 { "axis" } else { "axes" }
        )));
    }
    let mut seen = vec![false; rank];
    for &axis in order {
        let slot = seen.get_mut(axis).ok_or_else(|| {
            FieldglassError::Parse(format!(
                "a transpose order names axis {axis} of a {rank}-dimensional chunk"
            ))
        })?;
        if std::mem::replace(slot, true) {
            return Err(FieldglassError::Parse(format!(
                "a transpose order names axis {axis} twice, so it is not a permutation"
            )));
        }
    }
    Ok(())
}

/// Undo an axis permutation: the stored array has shape `shape[order]`, and
/// this returns it in the array's own axis order.
///
/// C order throughout — last axis fastest — in both the stored and the returned
/// layout, because that is what both editions serialize and what every consumer
/// downstream indexes.
pub(crate) fn untranspose(
    data: &[u8],
    shape: &[usize],
    order: &[usize],
    element_size: usize,
) -> Result<Vec<u8>, FieldglassError> {
    check_permutation(order, shape.len())?;

    let stored_shape: Vec<usize> = order.iter().map(|&axis| shape[axis]).collect();
    // Strides over the *stored* layout, in elements, last axis fastest.
    let mut stored_strides = vec![1usize; stored_shape.len()];
    for axis in (0..stored_shape.len().saturating_sub(1)).rev() {
        stored_strides[axis] = stored_strides[axis + 1] * stored_shape[axis + 1];
    }

    // The chunk's shape is the metadata's number, not the data's: a few bytes
    // under a large chunk would otherwise have the whole chunk zeroed before
    // the first copy found them short (#986). A transposed chunk holds every
    // element exactly once, so its length must be the chunk's.
    let count: usize = shape.iter().product();
    let bytes = count.checked_mul(element_size);
    if bytes != Some(data.len()) {
        return Err(FieldglassError::Parse(format!(
            "a transposed chunk of {counted_a} cannot hold {elements} of \
             {counted_b}",
            elements = counted(count, "element"),
            counted_a = counted(data.len(), "byte"),
            counted_b = counted(element_size, "byte")
        )));
    }
    let mut out = vec![0u8; data.len()];
    let mut index = vec![0usize; shape.len()];
    for target in 0..count {
        // `index` walks the array's own axes in C order; the source element is
        // at the same coordinates read through the permutation.
        let source: usize = order
            .iter()
            .enumerate()
            .map(|(stored_axis, &array_axis)| index[array_axis] * stored_strides[stored_axis])
            .sum();
        let (from, to) = (source * element_size, target * element_size);
        out.get_mut(to..to + element_size)
            .zip(data.get(from..from + element_size))
            .map(|(dst, src)| dst.copy_from_slice(src))
            .ok_or_else(|| {
                FieldglassError::Parse(format!(
                    "a transposed chunk of {counted_a} cannot hold {elements} of \
                     {counted_b}",
                    elements = counted(count, "element"),
                    counted_a = counted(data.len(), "byte"),
                    counted_b = counted(element_size, "byte")
                ))
            })?;
        // Odometer increment over the array's own axes.
        for axis in (0..shape.len()).rev() {
            index[axis] += 1;
            if index[axis] < shape[axis] {
                break;
            }
            index[axis] = 0;
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn f32_dtype() -> DType {
        DType {
            kind: ScalarKind::Float,
            size: 4,
            endian: Some(Endian::Little),
        }
    }

    fn f64_dtype() -> DType {
        DType {
            kind: ScalarKind::Float,
            size: 8,
            endian: Some(Endian::Little),
        }
    }

    /// The v2 halves compose into one pipeline in encode order: filters first,
    /// compressor last. Reversing that would run the compressor's output
    /// through a decompressor.
    #[test]
    fn a_v2_chain_puts_the_filters_before_the_compressor() {
        let chain = CodecChain::from_v2(
            Some(&json!({"id": "zstd", "level": 3})),
            Some(&json!([{"id": "shuffle", "elementsize": 4}])),
            f32_dtype(),
        )
        .unwrap();
        assert_eq!(
            chain.steps(),
            &[Codec::Shuffle { element_size: 4 }, Codec::Zstd]
        );
    }

    /// A `shuffle` filter that states no element size takes numcodecs'
    /// default of 4, not the array's width (#1970).
    #[test]
    fn a_shuffle_filter_without_elementsize_is_numcodecs_default() {
        let chain =
            CodecChain::from_v2(None, Some(&json!([{"id": "shuffle"}])), f64_dtype()).unwrap();
        assert_eq!(chain.steps(), &[Codec::Shuffle { element_size: 4 }]);
    }

    /// The filter's payload is boxed, so a `Codec` is no larger than its
    /// widest inline variant, a `Vec`: every chain of every array holds a
    /// `Vec<Codec>`, filtered or not, and the perf gate counts its bytes.
    #[test]
    fn a_codec_is_no_larger_than_a_vec() {
        assert!(
            std::mem::size_of::<Codec>() <= std::mem::size_of::<Vec<usize>>(),
            "{} bytes",
            std::mem::size_of::<Codec>()
        );
    }

    /// Where each step of a chain that is a `fixedscaleoffset` filter sits.
    fn filters_at(chain: &CodecChain) -> Vec<usize> {
        chain
            .steps()
            .iter()
            .enumerate()
            .filter(|(_, step)| matches!(step, Codec::FixedScaleOffset(_)))
            .map(|(at, _)| at)
            .collect()
    }

    /// A chain lists a `fixedscaleoffset` filter as a step wherever the
    /// filter sits among the v2 filters, and only then (#1833).
    #[test]
    fn a_chain_lists_a_value_filter_where_it_sits() {
        let fso = json!({"id": "fixedscaleoffset", "scale": 4, "offset": 0,
                         "dtype": "<f8", "astype": "<i2"});
        let zlib = json!({"id": "zlib", "level": 1});
        for (filters, at) in [
            (json!([fso.clone()]), 0),
            (json!([fso.clone(), {"id": "shuffle", "elementsize": 2}]), 0),
            (json!([{"id": "shuffle", "elementsize": 8}, fso.clone()]), 1),
        ] {
            let chain = CodecChain::from_v2(Some(&zlib), Some(&filters), f64_dtype()).unwrap();
            assert_eq!(filters_at(&chain), [at], "{filters}");
            assert_eq!(chain.steps().last(), Some(&Codec::Zlib), "{filters}");
            // A transpose put in front of it moves it one place on.
            let chain = chain.prepended(Codec::Transpose { order: vec![1, 0] });
            assert_eq!(filters_at(&chain), [at + 1], "{filters}");
            assert_eq!(CodecChain::new(chain.steps().to_vec()), chain, "{filters}");
            #[allow(deprecated)]
            let has = chain.has_value_filters();
            assert!(has, "{filters}");
        }

        let plain = CodecChain::from_v2(
            Some(&zlib),
            Some(&json!([{"id": "shuffle", "elementsize": 8}])),
            f64_dtype(),
        )
        .unwrap();
        let none = CodecChain::from_v2(None, None, f64_dtype()).unwrap();
        let v3 = CodecChain::from_v3(
            &json!([{"name": "bytes", "configuration": {"endian": "little"}},
                    {"name": "gzip", "configuration": {"level": 1}}]),
            f64_dtype(),
        )
        .unwrap();
        for chain in [plain, none, v3, CodecChain::default()] {
            assert!(filters_at(&chain).is_empty(), "{chain:?}");
            #[allow(deprecated)]
            let has = chain.has_value_filters();
            assert!(!has, "{chain:?}");
        }
    }

    /// A filter changes the width the steps after it are handed, so their
    /// ceilings are the codes' length, not the chunk's: six float64 elements
    /// are 48 bytes, and their int16 codes 12.
    #[test]
    fn a_value_filter_narrows_the_ceilings_after_it() {
        let chain = CodecChain::from_v2(
            Some(&json!({"id": "zlib", "level": 1})),
            Some(&json!([{"id": "fixedscaleoffset", "scale": 4, "offset": 0,
                          "dtype": "<f8", "astype": "<i2"}])),
            f64_dtype(),
        )
        .unwrap();
        assert_eq!(ceilings(&chain, 48), [48, 12]);
        // A part element still has a code.
        assert_eq!(ceilings(&chain, 50), [50, 14]);
        // Codes wider than the elements widen it, rounding a part element up.
        let widen = CodecChain::from_v2(
            Some(&json!({"id": "zlib", "level": 1})),
            Some(&json!([{"id": "fixedscaleoffset", "scale": 4, "offset": 0,
                          "dtype": "|u1", "astype": "<f8"}])),
            DType {
                kind: ScalarKind::Uint,
                size: 1,
                endian: None,
            },
        )
        .unwrap();
        assert_eq!(ceilings(&widen, 6), [6, 48]);
    }

    /// `undo` decodes a filter it is handed in its place, to what the chain's
    /// own decode, which cuts the chain at the filter, gives.
    #[test]
    fn undo_decodes_a_value_filter_in_its_place() {
        let chain = CodecChain::from_v2(
            None,
            Some(&json!([{"id": "fixedscaleoffset", "scale": 4, "offset": 1,
                          "dtype": "<f8", "astype": "<i2"}])),
            f64_dtype(),
        )
        .unwrap();
        let codes: Vec<u8> = [0i16, 4, -8, 1, 2, 3]
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect();
        let want: Vec<u8> = [1.0f64, 2.0, -1.0, 1.25, 1.5, 1.75]
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect();
        assert_eq!(chain.decode(&codes, 48, &[2, 3], 8).unwrap(), want);
        assert_eq!(undo(chain.steps(), &codes, 48, &[2, 3], 8).unwrap(), want);
    }

    /// A `fixedscaleoffset` step is array→array, so a sharding codec may not
    /// have one after it, and only a `transpose` is read before it. Neither
    /// refusal calls the filter, which only a v2 array holds, a v3 codec.
    #[test]
    fn a_value_filter_is_refused_beside_a_sharding_codec() {
        let chain = CodecChain::from_v2(
            None,
            Some(&json!([{"id": "fixedscaleoffset", "scale": 4, "offset": 0,
                          "dtype": "<f8", "astype": "<i2"}])),
            f64_dtype(),
        )
        .unwrap();
        let err = check_after_sharding(chain.steps()).unwrap_err();
        assert!(
            matches!(&err, FieldglassError::Parse(m) if m.contains("`fixedscaleoffset`") && !m.contains("v3")),
            "{err:?}"
        );
        let err = compose_transposes(chain.steps(), 2).unwrap_err();
        assert!(
            matches!(&err, FieldglassError::UnsupportedSection(m) if m.contains("`fixedscaleoffset`") && !m.contains("v3")),
            "{err:?}"
        );
    }

    /// `fixedscaleoffset` is read only from v2 `filters`, so a v3 array that
    /// names it is refused without being told it is decoded, and a v2 refusal
    /// says where it is.
    #[test]
    fn only_a_v2_refusal_names_fixedscaleoffset_as_decoded() {
        let v3 = CodecChain::from_v3(
            &json!([{"name": "numcodecs.fixedscaleoffset",
                     "configuration": {"scale": 10, "offset": 0, "dtype": "<f8"}}]),
            f64_dtype(),
        )
        .unwrap_err();
        let FieldglassError::UnsupportedSection(message) = &v3 else {
            panic!("{v3:?}");
        };
        assert_eq!(
            message.matches("fixedscaleoffset").count(),
            1,
            "only its own name: {message}"
        );

        let v2 = Codec::from_v2(&json!({"id": "bitround"})).unwrap_err();
        let FieldglassError::UnsupportedSection(message) = &v2 else {
            panic!("{v2:?}");
        };
        assert!(
            message.contains("fixedscaleoffset as a filter"),
            "{message}"
        );
    }

    /// A `shuffle` with no element size takes numcodecs' default of 4
    /// wherever it sits: neither the array's width nor the codes' of a
    /// `fixedscaleoffset` filter before it.
    #[test]
    fn a_bare_shuffle_is_four_wide_before_and_after_a_fixedscaleoffset() {
        let chain = CodecChain::from_v2(
            None,
            Some(&json!([
                {"id": "shuffle"},
                {"id": "fixedscaleoffset", "scale": 4, "offset": 0,
                 "dtype": "<f8", "astype": "<i2"},
                {"id": "shuffle"},
            ])),
            f64_dtype(),
        )
        .unwrap();
        let steps = chain.steps();
        assert_eq!(steps.len(), 3, "{steps:?}");
        assert_eq!(steps[0], Codec::Shuffle { element_size: 4 });
        assert!(matches!(steps[1], Codec::FixedScaleOffset(_)), "{steps:?}");
        assert_eq!(steps[2], Codec::Shuffle { element_size: 4 });
    }

    /// A null compressor is "no compression", not a malformed document.
    #[test]
    fn a_null_compressor_is_an_empty_chain() {
        let chain =
            CodecChain::from_v2(Some(&Value::Null), Some(&Value::Null), f32_dtype()).unwrap();
        assert!(chain.steps().is_empty());
    }

    /// The v3 `bytes` codec is where a v3 array's byte order comes from, and
    /// it is absent for a one-byte element type.
    #[test]
    fn the_bytes_codec_carries_the_byte_order() {
        let chain = CodecChain::from_v3(
            &json!([{"name": "bytes", "configuration": {"endian": "big"}}]),
            f32_dtype(),
        )
        .unwrap();
        assert_eq!(chain.declared_endian(), Some(Endian::Big));

        // No configuration at all: the spec's default is little.
        let defaulted = CodecChain::from_v3(&json!([{"name": "bytes"}]), f32_dtype()).unwrap();
        assert_eq!(defaulted.declared_endian(), Some(Endian::Little));

        let one_byte = CodecChain::from_v3(
            &json!([{"name": "bytes", "configuration": {"endian": "big"}}]),
            DType {
                kind: ScalarKind::Uint,
                size: 1,
                endian: None,
            },
        )
        .unwrap();
        assert_eq!(one_byte.declared_endian(), None);
    }

    fn ceilings(chain: &CodecChain, expected: usize) -> Vec<usize> {
        let mut out = vec![0; chain.steps().len()];
        super::ceilings(chain.steps(), expected, &mut out);
        out
    }

    /// Each step is held to what the steps ahead of it in the chain could
    /// have handed it, not to the chunk (#1012).
    #[test]
    fn each_step_is_held_to_its_own_output() {
        let chain = |steps: Vec<Codec>| ceilings(&CodecChain::new(steps), 24);
        let bytes = || Codec::Bytes {
            endian: Some(Endian::Little),
        };
        // The defaults: everything behind the chunk itself.
        assert_eq!(chain(vec![bytes(), Codec::Zstd]), [24, 24]);
        // `crc32c` strips what it is handed, so its own ceiling goes unused.
        assert_eq!(
            chain(vec![bytes(), Codec::Zstd, Codec::Crc32c]),
            [24, 24, 87]
        );
        // zstd decodes to the chunk and its checksum.
        assert_eq!(
            chain(vec![bytes(), Codec::Crc32c, Codec::Zstd]),
            [24, 24, 28]
        );
        // gzip decodes to a zstd frame of up to `ZSTD_COMPRESSBOUND(24)`.
        assert_eq!(
            chain(vec![bytes(), Codec::Zstd, Codec::Gzip]),
            [24, 24, 24 + 63]
        );
        assert_eq!(
            chain(vec![
                Codec::Shuffle { element_size: 4 },
                Codec::Crc32c,
                Codec::Blosc
            ]),
            [24, 24, 28]
        );
        // `LZ4_COMPRESSBOUND(1020)` is 1020 + 4 + 16, behind a 4-byte length.
        assert_eq!(
            ceilings(&CodecChain::new(vec![Codec::Lz4, Codec::Zlib]), 1_020),
            [1_020, 1_044]
        );
    }

    /// The growth compounds, but a chain of any length cannot lift a ceiling
    /// past twice the chunk and the slack.
    #[test]
    fn a_long_chain_cannot_lift_the_ceiling_without_bound() {
        let ceilings = ceilings(&CodecChain::new(vec![Codec::Gzip; 1_000]), 1 << 20);
        assert_eq!(ceilings[0], 1 << 20);
        assert_eq!(ceilings.last(), Some(&((2 << 20) + CHAIN_SLACK)));
        assert!(ceilings.windows(2).all(|w| w[0] <= w[1]));
    }

    #[test]
    fn refuses_a_codec_it_cannot_reverse() {
        let err = CodecChain::from_v2(Some(&json!({"id": "bz2"})), None, f32_dtype()).unwrap_err();
        assert!(matches!(err, FieldglassError::UnsupportedSection(_)));
        let err = CodecChain::from_v3(&json!([{"name": "vlen-utf8"}]), f32_dtype()).unwrap_err();
        assert!(matches!(err, FieldglassError::UnsupportedSection(_)));
        // A codec object with no name at all.
        assert!(CodecChain::from_v3(&json!([{}]), f32_dtype()).is_err());
        assert!(CodecChain::from_v2(Some(&json!({})), None, f32_dtype()).is_err());
    }

    /// A transpose really moves elements, and the inverse is the one that
    /// restores them — not the permutation itself, which is only its own
    /// inverse for a swap of two axes.
    #[test]
    fn untranspose_restores_a_three_axis_permutation() {
        // Shape (2, 3, 4), elements numbered in C order.
        let shape = [2usize, 3, 4];
        let count: usize = shape.iter().product();
        let original: Vec<u8> = (0..count as u8).collect();
        // order = [2, 0, 1]: stored axis 0 is array axis 2, and so on.
        let order = [2usize, 0, 1];
        let stored_shape = [4usize, 2, 3];

        // Build what the encoder would have written.
        let mut stored = vec![0u8; count];
        for i in 0..shape[0] {
            for j in 0..shape[1] {
                for k in 0..shape[2] {
                    let from = (i * shape[1] + j) * shape[2] + k;
                    let to = (k * stored_shape[1] + i) * stored_shape[2] + j;
                    stored[to] = original[from];
                }
            }
        }
        assert_ne!(stored, original, "the permutation must actually move bytes");
        assert_eq!(untranspose(&stored, &shape, &order, 1).unwrap(), original);
    }

    /// Fortran order is the reversed-axes transpose, which is how a v2 array
    /// with `order: "F"` is undone.
    #[test]
    fn untranspose_handles_the_fortran_order_case() {
        // Shape (2, 3) in Fortran order: columns first.
        let stored = [0u8, 3, 1, 4, 2, 5];
        assert_eq!(
            untranspose(&stored, &[2, 3], &[1, 0], 1).unwrap(),
            vec![0, 1, 2, 3, 4, 5]
        );
    }

    #[test]
    fn untranspose_refuses_an_order_that_is_not_a_permutation() {
        assert!(untranspose(&[0u8; 6], &[2, 3], &[0, 0], 1).is_err());
        assert!(untranspose(&[0u8; 6], &[2, 3], &[0, 2], 1).is_err());
        assert!(untranspose(&[0u8; 6], &[2, 3], &[0], 1).is_err());
        // A buffer too short for the shape must not index out of bounds.
        assert!(untranspose(&[0u8; 3], &[2, 3], &[1, 0], 1).is_err());
    }

    /// Two transposes before the sharding codec compose in the order the
    /// encoder applied them (#1343). `[2, 0, 1]` then `[1, 0, 2]` do not
    /// commute: applied in that order, stored axis `k` holds array axis
    /// `[0, 2, 1][k]`; the other way round it would be `[2, 1, 0]`.
    ///
    /// Checked by hand: after `[2, 0, 1]` the stored axes hold array axes
    /// (2, 0, 1); `[1, 0, 2]` then takes that tuple's entries 1, 0 and 2,
    /// which are (0, 2, 1).
    #[test]
    fn transposes_before_sharding_compose_in_encode_order() {
        let transpose = |order: Vec<usize>| Codec::Transpose { order };
        let composed = compose_transposes(&[transpose(vec![2, 0, 1]), transpose(vec![1, 0, 2])], 3);
        assert_eq!(composed.unwrap(), Some(vec![0, 2, 1]));
        let reversed = compose_transposes(&[transpose(vec![1, 0, 2]), transpose(vec![2, 0, 1])], 3);
        assert_eq!(reversed.unwrap(), Some(vec![2, 1, 0]));
    }

    /// The chain refuses to decode a shard as a chunk rather than returning
    /// the index bytes as if they were data.
    #[test]
    fn a_sharded_chain_refuses_a_plain_chunk_decode() {
        let chain = CodecChain::from_v3(
            &json!([{
                "name": "sharding_indexed",
                "configuration": {
                    "chunk_shape": [2, 3],
                    "codecs": [{"name": "bytes", "configuration": {"endian": "little"}}],
                    "index_codecs": [
                        {"name": "bytes", "configuration": {"endian": "little"}},
                        {"name": "crc32c"}
                    ]
                }
            }]),
            f32_dtype(),
        )
        .unwrap();
        assert!(chain.sharding().is_some());
        let err = chain.decode(&[0u8; 16], 24, &[2, 3], 4).unwrap_err();
        assert!(
            matches!(err, FieldglassError::WrongLayout(_)),
            "got {err:?}"
        );
    }
}

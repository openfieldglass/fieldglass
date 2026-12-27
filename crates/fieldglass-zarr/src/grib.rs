//! kerchunk's `grib` codec (#2065): a chunk that is one whole GRIB message.
//!
//! kerchunk's `scan_grib` describes a GRIB file as a Zarr v2 group without
//! copying it. Each message's field becomes an array whose one chunk is the
//! message itself, a `[url, offset, length]` range of the original file, and
//! the array's `filters` hold this codec to turn the message back into
//! numbers. Its options are those of `kerchunk.codecs.GRIBCodec` (read at
//! kerchunk 0.2.10):
//!
//! * `var`, required. `"latitude"` and `"longitude"` ask for the grid's
//!   coordinates at every point, which `scan_grib` writes for a projected
//!   grid such as Lambert; any other name asks for the field's values.
//! * `dtype`, the element type the decode is cast to. Absent or `null`, it is
//!   `float32` for values and `float64` for a coordinate.
//!
//! The Zarr v3 spelling, `{"name": "grib", "configuration": {...}}`
//! (kerchunk's `GRIBZarrCodec`), carries the same two options.
//!
//! **This crate reads no GRIB.** A format crate does not depend on another
//! (ADR-0010 decision 6), so the codec is parsed here and the message is
//! decoded by a [`GribDecode`] the caller hands
//! [`ZarrStore::with_grib_decoder`](crate::ZarrStore::with_grib_decoder). The
//! `fieldglass` umbrella hands it one built on its own GRIB1 and GRIB2
//! readers. A store given none lists such an array as undecodable, naming the
//! codec.

use fieldglass_core::error::{counted, shape_words};
use std::fmt;

use fieldglass_core::FieldglassError;
use fieldglass_core::RangeOrigin;
use fieldglass_core::quoted;
use serde_json::Value;

use crate::dtype::{DType, ScalarKind};

/// What a `grib` chunk is decoded to: the codec's `var`, read.
///
/// A [`GribDecode`] refuses a variant it does not know, rather than decoding
/// something else: the enum is `#[non_exhaustive]` and may grow.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum GribOutput {
    /// The field's values, one per grid point. `None` where the message's
    /// bitmap (or its packing's missing-value management) says a point is
    /// missing.
    Values,
    /// The latitude of every grid point, in degrees north. `None` for a point
    /// the grid's projection cannot place.
    Latitudes,
    /// The longitude of every grid point, in degrees east, likewise.
    Longitudes,
}

/// kerchunk's `grib` codec, as an array's metadata states it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct GribCodec {
    var: String,
    output: GribOutput,
    dtype: DType,
}

impl GribCodec {
    /// The codec's `var`, as the metadata spells it.
    #[must_use]
    pub fn var(&self) -> &str {
        &self.var
    }

    /// What a chunk decodes to, read from [`var`](Self::var).
    #[must_use]
    pub fn output(&self) -> GribOutput {
        self.output
    }

    /// The element type the decoded numbers are cast to: the codec's `dtype`,
    /// or kerchunk's default for [`output`](Self::output) when it states none.
    #[must_use]
    pub fn dtype(&self) -> DType {
        self.dtype
    }

    /// Read the codec's options: a v2 codec object, or a v3 codec's
    /// `configuration`. `v2` says which, so the `id` key is allowed in one and
    /// not the other.
    pub(crate) fn from_options(options: Option<&Value>, v2: bool) -> Result<Self, FieldglassError> {
        let empty = serde_json::Map::new();
        let options = match options {
            None | Some(Value::Null) => &empty,
            Some(Value::Object(map)) => map,
            Some(_) => {
                return Err(FieldglassError::Parse(
                    "kerchunk's `grib` codec states a configuration that is not an object"
                        .to_string(),
                ));
            }
        };
        // `GRIBCodec(**config)` raises on a name it does not take, so an
        // option kerchunk would refuse is refused here too, by name, rather
        // than decoded as though it were not there.
        if let Some(unknown) = options
            .keys()
            .find(|key| !matches!(key.as_str(), "var" | "dtype") && !(v2 && key.as_str() == "id"))
        {
            return Err(FieldglassError::UnsupportedSection(format!(
                "kerchunk's `grib` codec option {} is not read (`var` and `dtype` are, \
                 which are the options kerchunk's codec takes)",
                quoted(unknown)
            )));
        }
        let var = match options.get("var") {
            Some(Value::String(var)) => var.clone(),
            None | Some(Value::Null) => {
                return Err(FieldglassError::Parse(
                    "kerchunk's `grib` codec states no `var`, so nothing says whether a \
                     chunk is the field's values or its coordinates"
                        .to_string(),
                ));
            }
            Some(other) => {
                return Err(FieldglassError::Parse(format!(
                    "kerchunk's `grib` codec states `var` {other}, which is not a name"
                )));
            }
        };
        let output = match var.as_str() {
            "latitude" => GribOutput::Latitudes,
            "longitude" => GribOutput::Longitudes,
            _ => GribOutput::Values,
        };
        let dtype = match options.get("dtype") {
            // kerchunk's defaults: `float64` for a coordinate, `float32` for
            // values.
            None | Some(Value::Null) => DType::parse_v3(match output {
                GribOutput::Values => "float32",
                _ => "float64",
            })?,
            Some(Value::String(spelled)) => DType::parse_v3(spelled)
                .or_else(|_| DType::parse_v2(spelled))
                .map_err(|_| {
                    FieldglassError::Parse(format!(
                        "kerchunk's `grib` codec states `dtype` {}, which is not a NumPy \
                         float type",
                        quoted(spelled)
                    ))
                })?,
            Some(other) => {
                return Err(FieldglassError::Parse(format!(
                    "kerchunk's `grib` codec states `dtype` {other}, which is not a type name"
                )));
            }
        };
        if dtype.kind != ScalarKind::Float {
            return Err(FieldglassError::UnsupportedSection(format!(
                "kerchunk's `grib` codec states `dtype` of {}-byte {} elements; a GRIB \
                 message decodes to floats, and only `float32` and `float64` are read",
                dtype.size,
                kind_words(dtype.kind)
            )));
        }
        Ok(Self { var, output, dtype })
    }

    /// Refuse the codec over an array of `array` elements it does not decode
    /// to.
    ///
    /// zarr-python views the codec's output as the array's type without
    /// converting it, so a codec that casts to `float32` over a `float64`
    /// array reads half the chunk's length of nonsense there. Refused here
    /// rather than converted: the reference is inconsistent, and kerchunk
    /// itself cannot read it.
    pub(crate) fn check_array(&self, array: DType) -> Result<(), FieldglassError> {
        if array.kind != ScalarKind::Float || array.size != self.dtype.size {
            return Err(FieldglassError::Parse(format!(
                "kerchunk's `grib` codec (`var` {}) decodes to {}-byte floats, but the \
                 array holds {}-byte {} elements, which kerchunk's own read cannot \
                 reinterpret it as",
                quoted(&self.var),
                self.dtype.size,
                array.size,
                kind_words(array.kind)
            )));
        }
        Ok(())
    }
}

/// One chunk of kerchunk's `grib` codec to decode: the message, the codec
/// the array states, and the grid the array declares for it.
///
/// The shape is `(rows, columns)`, kerchunk's `(Nj, Ni)`: the last two axes
/// of the chunk, after any leading axes of length one. A [`GribDecode`]
/// compares it with the grid the message states *before* it decodes, so a
/// small chunk that states a huge grid is refused without the cost of one.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct GribRequest<'a> {
    message: &'a [u8],
    codec: &'a GribCodec,
    rows: usize,
    columns: usize,
}

impl<'a> GribRequest<'a> {
    /// A request to decode `message` as `codec` asks, on a grid of `rows` by
    /// `columns` points.
    #[must_use]
    pub fn new(message: &'a [u8], codec: &'a GribCodec, rows: usize, columns: usize) -> Self {
        Self {
            message,
            codec,
            rows,
            columns,
        }
    }

    /// The codec as the array states it. Its [`var`](GribCodec::var) is the
    /// name kerchunk gave the field, which a decoder can check against the
    /// message's own name for its parameter, and its
    /// [`dtype`](GribCodec::dtype) is the type the numbers are cast to after
    /// the decode.
    #[must_use]
    pub fn codec(&self) -> &'a GribCodec {
        self.codec
    }

    /// The chunk's bytes, which should be exactly one GRIB message.
    #[must_use]
    pub fn message(&self) -> &'a [u8] {
        self.message
    }

    /// What the codec's `var` asks for: the codec's
    /// [`output`](GribCodec::output).
    #[must_use]
    pub fn output(&self) -> GribOutput {
        self.codec.output()
    }

    /// The grid the array declares for the message, as `(rows, columns)`:
    /// kerchunk's `(Nj, Ni)`.
    #[must_use]
    pub fn shape(&self) -> (usize, usize) {
        (self.rows, self.columns)
    }
}

/// What a [`GribDecode`] read from one message: a number for every point, and
/// the grid they lie on.
///
/// The shape is the decoder's own reading of the message, so a reader checks
/// it against the shape it asked for: two grids of the same count, such as a
/// message's columns read as rows, are refused rather than read into the
/// wrong places.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct GribDecoded {
    values: Vec<Option<f64>>,
    rows: usize,
    columns: usize,
}

impl GribDecoded {
    /// The `values`, row by row, of a grid of `rows` by `columns` points.
    /// `None` is a point the message says is missing, or a coordinate the
    /// grid cannot place.
    #[must_use]
    pub fn new(values: Vec<Option<f64>>, rows: usize, columns: usize) -> Self {
        Self {
            values,
            rows,
            columns,
        }
    }

    /// The `values` of a grid of `rows` by `columns` points in the order the
    /// message stores them, put in the order [`GribDecode::decode`] returns.
    ///
    /// This is for a decoder that reads a message's numbers as stored, as
    /// eccodes' `values` are, after the packing is undone. `scanning_mode`
    /// is the message's scanning mode: GRIB2's Flag Table 3.4, or GRIB1's
    /// grid section octet 28 with its reserved bits cleared (`& 0xE0`), whose
    /// first three bits mean the same as GRIB2's. Two of its bits change the
    /// order and are undone here:
    ///
    /// - bit 3 (`0x20`), points stored column by column (`j` consecutive):
    ///   the columns are read back into rows;
    /// - bit 4 (`0x10`), alternate rows scanned in opposite directions: every
    ///   second row is turned around, so each runs the way the first does.
    ///
    /// The direction bits, 1 and 2, are left as they are: row 0 is still the
    /// first row the message scans, and column 0 the first point of it.
    ///
    /// Coordinates are not in the values' stored order, so they take
    /// [`coordinates_from_scan_order`](Self::coordinates_from_scan_order)
    /// instead.
    ///
    /// # Errors
    ///
    /// [`FieldglassError::Parse`] when `values` is not `rows · columns` long,
    /// and [`FieldglassError::UnsupportedSection`] when the scanning mode sets
    /// both bit 3 and bit 4. `fieldglass-grib2` refuses such a message too,
    /// since none is known to check the combined order against.
    pub fn from_scan_order(
        values: Vec<Option<f64>>,
        rows: usize,
        columns: usize,
        scanning_mode: u8,
    ) -> Result<Self, FieldglassError> {
        Self::ordered(values, rows, columns, scanning_mode, true)
    }

    /// [`from_scan_order`](Self::from_scan_order) for a grid's latitudes or
    /// longitudes in the order eccodes gives them (its `latitudes` and
    /// `longitudes` keys), so each lands where its value does.
    ///
    /// eccodes walks every row of an alternate-row message the same way when
    /// it places points, so its coordinates need no row turned around, and
    /// bit 4 (`0x10`) is ignored here. It lists the points of a message that
    /// stores columns (bit 3, `0x20`) column by column, as the values are
    /// stored, so those are read back into rows. Checked against eccodes 2.48
    /// on regular lat/lon grids of scanning modes 16, 144 and 208 and on
    /// Lambert conformal.
    ///
    /// # Errors
    ///
    /// As [`from_scan_order`](Self::from_scan_order): a count that is not
    /// `rows · columns`, and a scanning mode with both bit 3 and bit 4 set,
    /// whose coordinate order is not known either.
    pub fn coordinates_from_scan_order(
        coordinates: Vec<Option<f64>>,
        rows: usize,
        columns: usize,
        scanning_mode: u8,
    ) -> Result<Self, FieldglassError> {
        Self::ordered(coordinates, rows, columns, scanning_mode, false)
    }

    /// The two constructors above: `turn_rows` says whether alternate-row
    /// scanning reversed every second row of `values`.
    fn ordered(
        values: Vec<Option<f64>>,
        rows: usize,
        columns: usize,
        scanning_mode: u8,
        turn_rows: bool,
    ) -> Result<Self, FieldglassError> {
        const J_CONSECUTIVE: u8 = 0x20;
        const ALTERNATE_ROWS: u8 = 0x10;
        if rows.checked_mul(columns) != Some(values.len()) {
            return Err(FieldglassError::Parse(format!(
                "{} {} not fill a grid of {} by {}",
                counted(values.len(), "number"),
                if values.len() == 1 { "does" } else { "do" },
                counted(rows, "row"),
                counted(columns, "column")
            )));
        }
        let values = match (
            scanning_mode & J_CONSECUTIVE != 0,
            scanning_mode & ALTERNATE_ROWS != 0,
        ) {
            (true, true) => {
                return Err(FieldglassError::UnsupportedSection(format!(
                    "scanning mode {scanning_mode} stores points column by column (bit 3) \
                     and scans alternate rows in opposite directions (bit 4), and the two \
                     together are not put in row order"
                )));
            }
            (true, false) => fieldglass_core::transpose_j_consecutive(&values, columns, rows),
            (false, true) if turn_rows => {
                let mut values = values;
                fieldglass_core::reverse_alternate_runs(
                    &mut values,
                    fieldglass_core::StoredRuns::Uniform(columns),
                );
                values
            }
            (false, _) => values,
        };
        Ok(Self::new(values, rows, columns))
    }

    /// The numbers, row by row.
    #[must_use]
    pub fn values(&self) -> &[Option<f64>] {
        &self.values
    }

    /// The numbers, row by row, without copying them.
    #[must_use]
    pub fn into_values(self) -> Vec<Option<f64>> {
        self.values
    }

    /// The grid the numbers lie on, as `(rows, columns)`.
    #[must_use]
    pub fn shape(&self) -> (usize, usize) {
        (self.rows, self.columns)
    }
}

/// Decodes the GRIB message a `grib` chunk holds.
///
/// This crate reads no GRIB, so the decode is handed in
/// ([`ZarrStore::with_grib_decoder`](crate::ZarrStore::with_grib_decoder),
/// [`ChunkDecoder::decode_grib`](crate::ChunkDecoder::decode_grib)). The
/// `fieldglass` umbrella implements it over its GRIB1 and GRIB2 readers;
/// another implementation, over eccodes say, plugs in the same way.
///
/// `RefUnwindSafe` because a store holds one, and a `ZarrStore` was
/// unwind-safe before it could.
pub trait GribDecode: fmt::Debug + Send + Sync + std::panic::RefUnwindSafe {
    /// Decode the request's message to what its output asks for: one entry
    /// per grid point, in an order that is not always the one the message
    /// stores them in.
    ///
    /// The entries are rows of [`shape`](GribRequest::shape)'s `columns`
    /// points, one row after another in the order the message scans its rows.
    /// Every row runs in the direction the message's first row scans, so a
    /// message that scans alternate rows in opposite directions (GRIB2 Flag
    /// Table 3.4 bit 4) has every second row turned around. A message that
    /// stores its points column by column (`j` consecutive, bit 3) is read
    /// back into rows. The direction bits are not undone: row 0 is the first
    /// row the message scans, and column 0 the first point of it. A
    /// coordinate is in the same order, at the point its value is.
    ///
    /// A decoder that reads the numbers as the message stores them, as
    /// eccodes' `values` are, puts them in this order with
    /// [`GribDecoded::from_scan_order`], and eccodes' coordinates with
    /// [`GribDecoded::coordinates_from_scan_order`]. The caller cannot check the order,
    /// only the shape, so a decoder that skips it places every second row, or
    /// every point, wrongly.
    ///
    /// An implementation should refuse a message whose grid is not the
    /// request's [`shape`](GribRequest::shape) before it decodes anything,
    /// since the message's own counts are what it would allocate for. The
    /// caller still checks the [`shape`](GribDecoded::shape) returned.
    ///
    /// # Errors
    ///
    /// Bytes that are not one whole GRIB message of one field, a grid other
    /// than the one requested, a message the implementation cannot decode,
    /// and coordinates asked of a grid it cannot place.
    fn decode(&self, request: GribRequest<'_>) -> Result<GribDecoded, FieldglassError>;
}

/// An element kind in words, for a refusal.
fn kind_words(kind: ScalarKind) -> &'static str {
    match kind {
        ScalarKind::Bool => "boolean",
        ScalarKind::Int => "signed integer",
        ScalarKind::Uint => "unsigned integer",
        ScalarKind::Float => "float",
    }
}

/// The `(rows, columns)` of the grid one `grib` chunk holds: the chunk's last
/// two axes, or one row of a one-axis chunk. Every other axis must be one
/// long, since a chunk is one message and so one grid.
pub(crate) fn grib_plane(chunk_shape: &[usize]) -> Result<(usize, usize), FieldglassError> {
    let plane = match chunk_shape {
        [columns] => Some((1, *columns)),
        [leading @ .., rows, columns] if leading.iter().all(|&n| n == 1) => Some((*rows, *columns)),
        _ => None,
    };
    plane.ok_or_else(|| {
        FieldglassError::Parse(format!(
            "a chunk of kerchunk's `grib` codec is one message's grid, and a chunk of shape \
             {} is not one grid",
            shape_words(chunk_shape)
        ))
    })
}

/// Whether an array's codec configuration names kerchunk's `grib` codec
/// anywhere: a v2 filter or compressor `id`, or a v3 codec `name`. Read from
/// the JSON alone, so a store asks it of every array without building a
/// chain or allocating.
pub(crate) fn names_grib(source: &crate::CodecSource) -> bool {
    let named = |value: &Value, key: &str| value.get(key).and_then(Value::as_str) == Some("grib");
    match source {
        crate::CodecSource::V2 {
            compressor,
            filters,
            ..
        } => {
            compressor.as_ref().is_some_and(|c| named(c, "id"))
                || filters
                    .as_ref()
                    .and_then(Value::as_array)
                    .is_some_and(|list| list.iter().any(|f| named(f, "id")))
        }
        crate::CodecSource::V3 { codecs } => codecs
            .as_array()
            .is_some_and(|list| list.iter().any(|c| named(c, "name"))),
    }
}

/// What [`ChunkDecoder::decode`](crate::ChunkDecoder::decode) refuses a
/// `grib` chain with: it has no decoder to ask.
pub(crate) fn decode_without_grib() -> FieldglassError {
    FieldglassError::UnsupportedSection(
        "kerchunk's `grib` codec stores each chunk as a GRIB message, which this crate \
         does not decode: decode it with `ChunkDecoder::decode_grib` and a `GribDecode`"
            .to_string(),
    )
}

/// What a `grib` chunk read with no [`GribDecode`] refuses with.
pub(crate) const NO_GRIB_DECODER: &str = "kerchunk's `grib` codec stores each chunk as a GRIB \
     message, and this store was given no GRIB decoder (`ZarrStore::with_grib_decoder`; \
     the `fieldglass` umbrella gives one when it is built with `grib1` or `grib2`)";

/// The refusal [`NO_GRIB_DECODER`] words.
pub(crate) fn no_grib_decoder() -> FieldglassError {
    FieldglassError::UnsupportedSection(NO_GRIB_DECODER.to_string())
}

/// `error`, which a [`GribDecode`] gave for the message in a chunk, or
/// `ChunkDecoder::decode_grib_in` gave of the grid it returned (#2398), as
/// an error of this store's (#2375).
///
/// A GRIB reader's location is a place in the message it was handed: its
/// message 0, and a byte counted from the chunk's first. Neither is a place
/// in anything the host gave, so a Zarr error carries no message, section,
/// template or byte. That place moves into the words instead, with the
/// chunk's key when the caller knows it and the object the source reads it
/// from when the source says (`ObjectSource::range_origin`): the byte of it
/// the chunk starts at, or that the chunk is the whole of it.
/// The rule the reader's check names is kept, so the refusal is still its
/// `fatal` finding, and the kind is kept where its words can be added to.
/// A cancel, and keys a source was never given, are not about the message
/// and pass through as they are, without the place.
pub(crate) fn in_chunk(
    error: FieldglassError,
    key: Option<&str>,
    origin: Option<RangeOrigin>,
) -> FieldglassError {
    let rule = error.rule();
    let (mut place, kind) = error.into_parts();
    if matches!(
        kind,
        FieldglassError::Canceled | FieldglassError::NotFetched { .. }
    ) {
        return kind;
    }
    // The chunk is one message, so which message or field of it is no news.
    place.message_index = None;
    place.field_in_message = None;
    place.variable = None;
    // The chunk, and where its source reads it from. Said as the chunk, not
    // as its GRIB message: some refusals are that the chunk is no message.
    let mut chunk = match key {
        Some(key) => format!("chunk {}", quoted(key)),
        None => "this chunk".to_string(),
    };
    // The whole of an object has no byte to start from worth saying: byte 0
    // would read as a range of it.
    match origin {
        Some(origin) if origin.offset() == 0 && origin.length().is_none() => {
            chunk.push_str(&format!(
                ", read as the whole of {}",
                quoted(origin.object())
            ));
        }
        Some(origin) => chunk.push_str(&format!(
            ", read from byte {} of {}",
            origin.offset(),
            quoted(origin.object())
        )),
        None => {}
    }
    let suffix = if place.is_empty() {
        format!(" (in {chunk})")
    } else {
        format!(" (at {place} of the GRIB message in {chunk})")
    };
    let kind = match kind {
        FieldglassError::Parse(said) => FieldglassError::Parse(said + &suffix),
        FieldglassError::UnsupportedSection(said) => {
            FieldglassError::UnsupportedSection(said + &suffix)
        }
        FieldglassError::WrongLayout(said) => FieldglassError::WrongLayout(said + &suffix),
        // A short read's `at` is an offset in the source, and this one counts
        // from the chunk's first byte, so it cannot stay a `ShortRead`: past
        // the end of bytes already in memory, it is the message overstating
        // itself. The rest have no words to add to. Each is kept whole as
        // the text of a parse error.
        other @ (FieldglassError::ShortRead { .. }
        | FieldglassError::InvalidMagic { .. }
        | FieldglassError::OutOfRange { .. }
        | FieldglassError::Io(_)) => FieldglassError::Parse(format!("{other}{suffix}")),
        // An array error keeps its kind, which says whether the file is
        // damaged or asked too much of; its words have no place to add to.
        other => other,
    };
    match rule {
        Some(rule) => kind.citing(rule),
        None => kind,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fieldglass_core::FieldglassErrorLocation as Place;

    /// GRIB section 7 at byte 191, decoded by template 5.0, in message 0.
    fn place() -> Place {
        Place::section(7, 191).in_message(0).with_template(5, 0)
    }

    /// Whatever the kind, the place leaves the location; where the words
    /// can take it, they do, and the kind is the one a host would branch on.
    #[test]
    fn the_place_moves_into_the_words() {
        static RULE: fieldglass_core::Rule = fieldglass_core::Rule::new("test.rule", "A rule", &[]);
        let rule = &RULE;
        let parse = in_chunk(
            FieldglassError::Parse("bad".into())
                .at(place())
                .citing(rule),
            Some("t/0.0"),
            Some(RangeOrigin::new("f.grib2", 1000, Some(24))),
        );
        assert_eq!(parse.location(), None);
        assert_eq!(parse.rule().map(|r| r.id()), Some("test.rule"));
        assert!(matches!(parse.kind(), FieldglassError::Parse(_)));
        assert_eq!(
            parse.to_string(),
            "parse error: bad (at section 7, template 5.0, byte 191 of the GRIB message in \
             chunk \"t/0.0\", read from byte 1000 of \"f.grib2\")"
        );

        let unsupported = in_chunk(
            FieldglassError::UnsupportedSection("no".into()).at(place()),
            None,
            None,
        );
        assert!(matches!(
            unsupported.kind(),
            FieldglassError::UnsupportedSection(_)
        ));
        assert_eq!(
            unsupported.to_string(),
            "unsupported: no (at section 7, template 5.0, byte 191 of the GRIB message in \
             this chunk)"
        );

        let magic = in_chunk(
            FieldglassError::invalid_magic("GRIB", b"GRIM").at(place()),
            Some("t/0.0"),
            None,
        );
        assert!(matches!(magic.kind(), FieldglassError::Parse(_)), "{magic}");
        assert!(magic.to_string().contains("expected GRIB"), "{magic}");

        let unplaced = in_chunk(FieldglassError::Parse("bad".into()), Some("t/0.0"), None);
        assert_eq!(
            unplaced.to_string(),
            "parse error: bad (in chunk \"t/0.0\")"
        );

        // The whole of an object is said as that, not as its byte 0; bytes
        // to its end from another byte are said from that byte.
        let whole = in_chunk(
            FieldglassError::Parse("bad".into()),
            Some("t/0.0"),
            Some(RangeOrigin::whole("f.grib2")),
        );
        assert_eq!(
            whole.to_string(),
            "parse error: bad (in chunk \"t/0.0\", read as the whole of \"f.grib2\")"
        );
        let to_end = in_chunk(
            FieldglassError::Parse("bad".into()),
            Some("t/0.0"),
            Some(RangeOrigin::new("f.grib2", 8, None)),
        );
        assert_eq!(
            to_end.to_string(),
            "parse error: bad (in chunk \"t/0.0\", read from byte 8 of \"f.grib2\")"
        );
        let from_zero = in_chunk(
            FieldglassError::Parse("bad".into()),
            Some("t/0.0"),
            Some(RangeOrigin::new("f.grib2", 0, Some(24))),
        );
        assert_eq!(
            from_zero.to_string(),
            "parse error: bad (in chunk \"t/0.0\", read from byte 0 of \"f.grib2\")"
        );

        for passed in [
            FieldglassError::Canceled.at(place()),
            FieldglassError::not_fetched(vec!["k".into()]).at(place()),
        ] {
            let passed = in_chunk(passed, Some("t/0.0"), None);
            assert_eq!(passed.location(), None, "{passed}");
            assert!(!passed.to_string().contains("chunk"), "{passed}");
        }
    }
}

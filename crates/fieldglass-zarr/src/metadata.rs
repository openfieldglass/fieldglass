//! One reader for an array's metadata document, in either edition.
//!
//! A `.zarray` (v2) and a `zarr.json` (v3) describe the same array in two
//! spellings, and two things want to read them: the codecs here, which need the
//! element type and the chain a chunk was written through, and a planner or a
//! store walker, which needs the shape, the chunk shape and how a chunk key is
//! spelled. Before #686 each read the document itself, with two `zarr_format`
//! checks, two `node_type` checks, two "is the chunk grid regular" checks and
//! two vocabularies for refusing the same thing.
//!
//! This is the one reader. It produces [`ArrayMetadata`]: the shared array
//! model from `fieldglass-core` plus what this crate adds on top of it.
//!
//! # It is not behind the `codecs` feature
//!
//! Reading a document is not decoding one. A consumer that wants to know what
//! an array *is* — its shape, its chunk grid, where a chunk lives, what type
//! its elements are — links no decompressor to find out, which is what makes
//! `fieldglass-fetchplan` able to take this crate at all (ADR-0010 decision 6).
//! `ChunkDecoder` is the part behind the feature.

use fieldglass_core::FieldglassError;
use fieldglass_core::array::{ChunkGrid, ChunkKeyEncoding};
use fieldglass_core::quoted;
use serde_json::Value;

use crate::dtype::{DType, ScalarKind};
use crate::rules::{ENTRY, ITS_ENTRY};

/// How the elements of a chunk were laid out before any filter saw them.
///
/// v2 states this as `order`; v3 has no equivalent and expresses the same thing
/// as a `transpose` codec, which is why this does not reach the v3 arm.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ElementOrder {
    /// Row-major, the default.
    C,
    /// Column-major. Decoded into C order so a caller indexes every array the
    /// same way whichever order it was written in.
    Fortran,
}

/// The codec configuration, kept as the document stated it.
///
/// Held rather than parsed so that reading a document costs nothing when the
/// `codecs` feature is off: the chain is built from this on demand, by the half
/// of the crate that can decode.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum CodecSource {
    /// v2: an element order, a compressor and a filter list, each of which the
    /// document may state as `null`.
    V2 {
        /// `order`, already validated.
        order: ElementOrder,
        /// `compressor`, verbatim.
        compressor: Option<Value>,
        /// `filters`, verbatim.
        filters: Option<Value>,
    },
    /// v3: an ordered `codecs` list, verbatim.
    V3 {
        /// `codecs`, verbatim.
        codecs: Value,
    },
}

/// One Zarr array, as its metadata document describes it.
///
/// The chunk grid and the key encoding are `fieldglass-core`'s (#677), because
/// a store walker, a fetch planner and this crate all ask the same questions of
/// them. What is added here is what only a Zarr document states: which edition
/// wrote it, the element type, the fill value, and the codec configuration.
#[derive(Debug, Clone, PartialEq)]
pub struct ArrayMetadata {
    zarr_format: u8,
    grid: ChunkGrid,
    key_encoding: ChunkKeyEncoding,
    separator: char,
    dtype: DType,
    fill_value: Option<f64>,
    codecs: CodecSource,
}

/// The version a document states under `key`: the integer `stated`, and the
/// value as the document spells it, for a refusal to quote.
///
/// Both editions' specifications call `zarr_format` an integer, and JSON
/// Schema, which v3 describes its documents by, counts a number with no
/// fractional part as one, so `3.0` is 3, as zarr-python reads it. Anything
/// else does not state a version: absent, or a string such as `"3"`, a
/// fraction or a negative number, the document is damaged (#2291). A whole
/// number past `u64` is kept as `u64::MAX`, above every edition.
pub(crate) fn stated_version<'a>(
    doc: &'a Value,
    key: &str,
) -> Result<(u64, &'a Value), FieldglassError> {
    let value = doc
        .get(key)
        .ok_or_else(|| FieldglassError::Parse(format!("Zarr metadata states no `{key}`")))?;
    let whole = match value {
        Value::Number(n) => n.as_u64().or_else(|| {
            n.as_f64()
                .filter(|f| f.is_finite() && f.fract() == 0.0 && *f >= 0.0)
                // Saturating: a whole number past `u64` is above every
                // version.
                .map(|f| f as u64)
        }),
        _ => None,
    };
    whole.map(|stated| (stated, value)).ok_or_else(|| {
        FieldglassError::Parse(format!(
            "Zarr metadata states {key} {value}, which is not a version number"
        ))
    })
}

/// The refusal of a document that states a `zarr_format` of `stated`,
/// spelled `shown`, which is neither 2 nor 3 (#2260). Zarr's editions are
/// numbered from 1, so 0 is no edition and the document is damaged. One
/// above 3 may be a newer edition: valid, and not read. Version 1 is an
/// edition, but one that kept its metadata under the `meta` key, with no
/// `.zarray`, `.zgroup` or `zarr.json`. Every document this crate reads is
/// one of those, whichever entry point reads it, so one stating 1 is at odds
/// with itself, as a `.zarray` stating 3 is, and damaged (#2291).
fn unread_edition(stated: u64, shown: &Value) -> FieldglassError {
    match stated {
        0 => FieldglassError::Parse(
            "Zarr metadata states zarr_format 0, which is no edition of the format".to_string(),
        ),
        1 => FieldglassError::Parse(format!(
            "Zarr metadata states zarr_format {shown}, an edition whose metadata is a `meta` \
             document, not this one"
        )),
        _ => FieldglassError::UnsupportedSection(format!(
            "Zarr metadata states zarr_format {shown}; only 2 and 3 are read"
        )),
    }
}

/// Hold a `.zarray`, `.zgroup` or `zarr.json` document to the edition it was
/// read as: the `zarr_format` it states must be `edition` (#2260, #2291).
/// The other edition this crate reads is a document at odds with itself,
/// and damaged; any other is refused by [`unread_edition`]'s rule.
///
/// `file` names the document in the refusal: `.zarray`, `.zgroup`,
/// `zarr.json`, or [`ENTRY`] for an entry of a v3 root's
/// `consolidated_metadata`.
pub(crate) fn check_edition(doc: &Value, edition: u8, file: &str) -> Result<(), FieldglassError> {
    let (stated, shown) = stated_version(doc, "zarr_format")?;
    if stated == u64::from(edition) {
        Ok(())
    } else if matches!(stated, 2 | 3) {
        Err(FieldglassError::Parse(format!(
            "this {file} states zarr_format {stated}, not {edition}"
        )))
    } else {
        Err(unread_edition(stated, shown))
    }
}

/// Why a v3 `zarr.json` that describes an array is not read as one: it
/// states no `node_type`, or `node_type` (not `"array"` or `"group"`), so a
/// store walk reads the node as a group (#2338). The words of the walk's
/// left-out entry, and of every refusal of such a document as an array
/// (#2370). `its` names the document: `its zarr.json`, or [`ITS_ENTRY`] for
/// an entry of a v3 root's `consolidated_metadata` (#2579).
pub(crate) fn untyped_array(node_type: Option<&Value>, its: &str) -> String {
    format!(
        "{its} describes an array but states {}, so it is read as a group",
        node_type.map_or_else(
            || "no node_type".to_string(),
            |t| format!("node_type {t}, not \"array\"")
        )
    )
}

/// Whether a v3 `zarr.json` describes an array by its keys, whatever its
/// `node_type` says: it holds `shape` or `data_type`.
pub(crate) fn describes_an_array(document: &Value) -> bool {
    document.get("shape").is_some() || document.get("data_type").is_some()
}

/// A document of `edition`, read as `zarr_format` `edition` when it states
/// none (#2291, #2338): the file name it sits under, `key`, is written by
/// that edition alone, so the edition is not in doubt. The repair is
/// returned as a finding naming `key`. A `zarr_format` that is present and
/// wrong is not repaired; [`check_edition`] refuses it as before.
///
/// `key` is called only for the finding, so a document that states its
/// edition builds no name for it (the perf gate counts allocations). The
/// finding is at `array` when the document is that array's
/// ([`finding_in`](crate::rules::finding_in)).
pub(crate) fn stated_edition(
    document: &mut Value,
    edition: u8,
    array: Option<&str>,
    key: impl FnOnce() -> crate::rules::DocKey,
) -> Option<fieldglass_core::Finding> {
    fill_edition(document, edition).then(|| crate::rules::no_zarr_format(&key(), edition, array))
}

/// The edition a document's key fixes, and its file name. `None` for a key
/// under any other name.
fn key_edition(key: &str) -> Option<(u8, &'static str)> {
    match key.rsplit('/').next().unwrap_or(key) {
        ".zarray" => Some((2, ".zarray")),
        ".zgroup" => Some((2, ".zgroup")),
        "zarr.json" => Some((3, "zarr.json")),
        _ => None,
    }
}

/// Give `document` a `zarr_format` of `edition` when it is an object that
/// states none, and say whether it did.
fn fill_edition(document: &mut Value, edition: u8) -> bool {
    let Value::Object(fields) = document else {
        return false;
    };
    if fields.contains_key("zarr_format") {
        return false;
    }
    fields.insert("zarr_format".to_string(), Value::from(edition));
    true
}

/// The refusal of a Zarr v3 chunk grid named `name`, any but `regular`.
fn chunk_grid_refusal(name: &str) -> FieldglassError {
    FieldglassError::UnsupportedSection(format!(
        "Zarr v3 chunk grid {name} is not read (only `regular` is)",
        name = quoted(name)
    ))
}

/// Whether `error` refuses a document for its `rectilinear` chunk grid, which
/// a listing codes as
/// [`LeftOutCause::RectilinearChunks`](fieldglass_core::LeftOutCause) (#2389).
pub(crate) fn refuses_rectilinear_chunks(error: &FieldglassError) -> bool {
    error.kind().to_string() == chunk_grid_refusal("rectilinear").to_string()
}

impl ArrayMetadata {
    /// Read the array document stored under `key`, a key ending in `.zarray`
    /// or `zarr.json`, held to the edition that file name fixes, as a store
    /// walk holds it (#2338, #2370): 2 for a `.zarray` and 3 for a
    /// `zarr.json`.
    ///
    /// A document that states no `zarr_format` is read as that edition, and
    /// the repair is returned as a [`Finding`](fieldglass_core::Finding) of
    /// the rule `zarr.metadata.zarr-format` (in [`RULES`](crate::RULES)),
    /// with `key` as its object, at the array a store walk names for the
    /// key's directory: `t` for `t/.zarray` or `/t/.zarray`, and no variable
    /// for a document at the root, whose name is the host's (#2476).
    /// One that states the other edition is at odds with its own file name,
    /// and refused, as [`from_v2`](Self::from_v2) and
    /// [`from_v3`](Self::from_v3) refuse it. A `.zgroup` key holds a
    /// group's document and is refused as one. A key under any other name
    /// fixes no edition: the document is read as [`parse`](Self::parse)
    /// reads it, deciding from its own `zarr_format`, and repairs nothing.
    ///
    /// The findings are every repair the document needed, in the order they
    /// were made, and empty when it needed none.
    ///
    /// # Errors
    ///
    /// As [`parse`](Self::parse), for a document that states an edition
    /// other than its key's, and for a `.zgroup` key.
    pub fn parse_stored(
        key: &str,
        json: &str,
    ) -> Result<(Self, Vec<fieldglass_core::Finding>), FieldglassError> {
        // A key of no array document's name is read as an array's here.
        let holds = match crate::json::Holds::of(key) {
            crate::json::Holds::Nothing => crate::json::Holds::Array,
            holds => holds,
        };
        Self::parse_stored_value(key, document(json, holds)?, false)
    }

    /// Not advertised API: shared with fieldglass-fetchplan.
    ///
    /// [`parse_stored`](Self::parse_stored) of a document already parsed,
    /// such as one out of consolidated metadata. `entry` says the document is
    /// an entry of a v3 root's `consolidated_metadata`, which a refusal then
    /// calls it, as `key` names no document of its own (#2579).
    #[doc(hidden)]
    pub fn parse_stored_value(
        key: &str,
        mut doc: Value,
        entry: bool,
    ) -> Result<(Self, Vec<fieldglass_core::Finding>), FieldglassError> {
        // Only a group's document is stored under this name.
        if key.rsplit('/').next() == Some(".zgroup") {
            return Err(FieldglassError::WrongLayout(
                "this .zgroup describes a group, not an array".to_string(),
            ));
        }
        let Some((edition, file)) = key_edition(key) else {
            return Ok((Self::from_stated(&doc)?, Vec::new()));
        };
        // The array is the node of the key's directory, named as a walk
        // names it; one at the root has no name in the store.
        let name = crate::store::node_name(&key[..key.len() - file.len()]);
        let array = crate::rules::array_named(&name, true);
        let repaired = stated_edition(&mut doc, edition, array, || {
            crate::rules::DocKey::Stored(key.to_string())
        });
        let file = if entry && edition == 3 { ENTRY } else { file };
        Ok((
            Self::from_document(&doc, edition, file)?,
            repaired.into_iter().collect(),
        ))
    }

    /// Read either edition, deciding from the document's own `zarr_format`.
    ///
    /// A caller that walked a store knows which document it opened and can use
    /// [`from_v2`](Self::from_v2) or [`from_v3`](Self::from_v3) directly. A
    /// caller that knows the key a document was stored under, such as an
    /// inline value out of a reference document, reads it with
    /// [`parse_stored`](Self::parse_stored), which holds it to that key's
    /// edition as a store walk does.
    ///
    /// A document that states no `zarr_format` is refused, as in 0.6.2:
    /// nothing here says which edition it is.
    pub fn parse(json: &str) -> Result<Self, FieldglassError> {
        Self::from_stated(&document(json, crate::json::Holds::Array)?)
    }

    /// Read a document of the edition its own `zarr_format` states.
    fn from_stated(doc: &Value) -> Result<Self, FieldglassError> {
        match stated_version(doc, "zarr_format")? {
            (2, _) => Self::from_value(doc, 2, false),
            (3, _) => Self::from_value(doc, 3, false),
            (other, shown) => Err(unread_edition(other, shown)),
        }
    }

    /// Read a v2 `.zarray`.
    ///
    /// A document that states no `zarr_format` is read as 2, which the file
    /// it is read as fixes, as in 0.6.2. This function has no way to report
    /// that repair; [`parse_stored`](Self::parse_stored) returns it as a
    /// finding. A `zarr_format` other than 2 is refused.
    pub fn from_v2(json: &str) -> Result<Self, FieldglassError> {
        let mut doc = document(json, crate::json::Holds::Array)?;
        fill_edition(&mut doc, 2);
        Self::from_value(&doc, 2, false)
    }

    /// Read a v3 `zarr.json` for an array.
    ///
    /// A document that states no `zarr_format` is read as 3, as
    /// [`from_v2`](Self::from_v2) reads one as 2, and the repair is not
    /// reported here either. A `zarr_format` other than 3 is refused. So is
    /// a document that describes an array (it holds `shape` or `data_type`)
    /// but states no `node_type`, or one v3 does not have, which v3 makes
    /// mandatory: a store walk reads that node as a group, and the refusal
    /// is in the walk's words and cites the rule `zarr.metadata.node-type`
    /// (#2370). [`parse`](Self::parse) and
    /// [`parse_stored`](Self::parse_stored) refuse it the same way.
    pub fn from_v3(json: &str) -> Result<Self, FieldglassError> {
        let mut doc = document(json, crate::json::Holds::Array)?;
        fill_edition(&mut doc, 3);
        Self::from_value(&doc, 3, false)
    }

    /// Read an already-parsed document of a known edition. What the store
    /// walker uses: a consolidated store hands it every document at once, as
    /// JSON values, and serializing each back to text to reparse it would be
    /// work for nothing.
    ///
    /// `entry` says the document is an entry of a v3 root's
    /// `consolidated_metadata`, and a refusal calls it that (#2579).
    pub(crate) fn from_value(
        doc: &Value,
        edition: u8,
        entry: bool,
    ) -> Result<Self, FieldglassError> {
        let file = match edition {
            2 => ".zarray",
            _ if entry => ENTRY,
            _ => "zarr.json",
        };
        Self::from_document(doc, edition, file)
    }

    /// [`from_value`](Self::from_value), naming the document `file` in a
    /// refusal.
    fn from_document(doc: &Value, edition: u8, file: &str) -> Result<Self, FieldglassError> {
        // Checked once, whichever entry point was used, so a document handed to
        // the wrong reader says so instead of failing on a field it does not
        // have. One that states no version, or a version that is not a
        // number, is damaged (#2291).
        check_edition(doc, edition, file)?;
        match edition {
            2 => Self::v2(doc),
            _ => Self::v3(doc, file == ENTRY),
        }
    }

    fn v2(doc: &Value) -> Result<Self, FieldglassError> {
        let shape = extents(doc.get("shape"), "Zarr v2 `shape`")?;
        let chunk_shape = extents(doc.get("chunks"), "Zarr v2 `chunks`")?;
        let dtype =
            DType::parse_v2(doc.get("dtype").and_then(Value::as_str).ok_or_else(|| {
                FieldglassError::Parse("Zarr v2 .zarray states no `dtype`".into())
            })?)?;

        // Absent in stores written before the key was standardized, and `.` is
        // what those meant.
        let separator = match doc.get("dimension_separator") {
            None | Some(Value::Null) => ChunkKeyEncoding::V2.default_separator(),
            Some(value) => separator(value)?,
        };

        // `order` must be the string "C" or "F". A value of another type is
        // refused, not read as C: a Fortran array read as C is the wrong
        // numbers (#1970).
        let order = match doc.get("order") {
            // Absent is read as C, as before. `null` is not: zarr-python
            // refuses it ("Expected one of ('C', 'F'), got None").
            None => ElementOrder::C,
            Some(Value::String(order)) if order == "C" => ElementOrder::C,
            Some(Value::String(order)) if order == "F" => ElementOrder::Fortran,
            Some(other) => {
                return Err(FieldglassError::Parse(format!(
                    "Zarr v2 .zarray states order {}, which is neither \"C\" nor \"F\"",
                    match other {
                        Value::String(s) => quoted(s),
                        v => v.to_string(),
                    }
                )));
            }
        };

        Ok(Self {
            zarr_format: 2,
            grid: ChunkGrid::new(shape, chunk_shape)?,
            key_encoding: ChunkKeyEncoding::V2,
            separator,
            dtype,
            fill_value: None,
            codecs: CodecSource::V2 {
                order,
                compressor: doc.get("compressor").cloned(),
                filters: doc.get("filters").cloned(),
            },
        }
        .with_fill(doc.get("fill_value")))
    }

    /// `entry` is as [`from_value`](Self::from_value) takes it.
    fn v3(doc: &Value, entry: bool) -> Result<Self, FieldglassError> {
        // What a refusal calls the document, and one for a key it lacks.
        let (its, this, lacking) = if entry {
            (ITS_ENTRY, "this entry", "this entry")
        } else {
            ("its zarr.json", "this zarr.json", "Zarr v3 zarr.json")
        };
        // A group's `zarr.json` has the same file name and none of these
        // fields, so saying which node this is beats failing on a missing
        // `shape`.
        let node_type = doc.get("node_type");
        let typed = node_type
            .and_then(Value::as_str)
            .is_some_and(|node| node == "array" || node == "group");
        // An array's keys with no node type v3 has: v3 makes `node_type`
        // mandatory, and a store walk reads the node as a group and leaves
        // the array out. Refused here in the walk's words, so no entry point
        // reads as an array what a walk does not (#2370).
        if !typed && describes_an_array(doc) {
            return Err(FieldglassError::Parse(untyped_array(node_type, its))
                .citing(&crate::rules::NODE_TYPE));
        }
        if let Some(node) = node_type.and_then(Value::as_str)
            && node != "array"
        {
            return Err(FieldglassError::WrongLayout(format!(
                "{this} describes a {node}, not an array"
            )));
        }

        let shape = extents(doc.get("shape"), "Zarr v3 `shape`")?;

        let grid = doc
            .get("chunk_grid")
            .ok_or_else(|| FieldglassError::Parse(format!("{lacking} states no `chunk_grid`")))?;
        match grid.get("name").and_then(Value::as_str) {
            Some("regular") => {}
            Some(other) => return Err(chunk_grid_refusal(other)),
            None => {
                return Err(FieldglassError::Parse(
                    "Zarr v3 `chunk_grid` states no name".to_string(),
                ));
            }
        }
        let chunk_shape = extents(
            grid.get("configuration").and_then(|c| c.get("chunk_shape")),
            "Zarr v3 `chunk_shape`",
        )?;

        // Absent means `default` with its own separator. Each encoding has its
        // own default, so an absent `configuration` is not one missing value
        // but two — see `ChunkKeyEncoding`.
        let (key_encoding, separator) = match doc.get("chunk_key_encoding") {
            None | Some(Value::Null) => (
                ChunkKeyEncoding::Default,
                ChunkKeyEncoding::Default.default_separator(),
            ),
            Some(value) => {
                let encoding = match value.get("name").and_then(Value::as_str) {
                    Some("default") => ChunkKeyEncoding::Default,
                    Some("v2") => ChunkKeyEncoding::V2,
                    Some(other) => {
                        return Err(FieldglassError::UnsupportedSection(format!(
                            "Zarr v3 chunk key encoding {other} is not read \
                             (only `default` and `v2` are)",
                            other = quoted(other)
                        )));
                    }
                    None => {
                        return Err(FieldglassError::Parse(
                            "Zarr v3 `chunk_key_encoding` states no name".to_string(),
                        ));
                    }
                };
                let separator = match value.get("configuration").and_then(|c| c.get("separator")) {
                    None | Some(Value::Null) => encoding.default_separator(),
                    Some(value) => separator(value)?,
                };
                (encoding, separator)
            }
        };

        let dtype = DType::parse_v3(
            doc.get("data_type")
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    FieldglassError::Parse(format!("{lacking} states no `data_type`"))
                })?,
        )?;

        let codecs = doc
            .get("codecs")
            .ok_or_else(|| FieldglassError::Parse(format!("{lacking} states no `codecs`")))?
            .clone();

        Ok(Self {
            zarr_format: 3,
            grid: ChunkGrid::new(shape, chunk_shape)?,
            key_encoding,
            separator,
            dtype,
            fill_value: None,
            codecs: CodecSource::V3 { codecs },
        }
        .with_fill(doc.get("fill_value")))
    }

    /// Which edition's metadata this was read from: 2 or 3.
    pub fn zarr_format(&self) -> u8 {
        self.zarr_format
    }

    /// The array's chunk grid — shape, chunk shape, and the arithmetic between
    /// an index and a chunk.
    pub fn grid(&self) -> &ChunkGrid {
        &self.grid
    }

    /// How this array's chunk keys are spelled.
    pub fn key_encoding(&self) -> ChunkKeyEncoding {
        self.key_encoding
    }

    /// The character joining a chunk key's parts.
    pub fn separator(&self) -> char {
        self.separator
    }

    /// The store key one chunk of the grid is written under, relative to the
    /// array. The array's own prefix is the caller's.
    pub fn chunk_key(&self, index: &[u64]) -> Result<String, FieldglassError> {
        Ok(self
            .grid
            .chunk_key(index, self.key_encoding, self.separator)?)
    }

    /// The element type.
    pub fn dtype(&self) -> DType {
        self.dtype
    }

    /// The fill value the document states, when it is one this crate can
    /// express as a value of the data type: what an absent chunk reads as,
    /// but on a v2 `bool` array (below).
    ///
    /// A `float32` fill is the nearest `float32` to the number stated, as
    /// v3 rounds it and zarr-python reads it in both editions, so 0.1 is
    /// 0.10000000149011612, the value a stored 0.1 holds (#2620), and 1e-46,
    /// which rounds to zero, is 0, which a store lists as a finding where
    /// it is a v2 array's `_FillValue` (#2663), as it lists 1e-400 on any
    /// float type (#2693). A `bool` fill of `false` or
    /// `true`, or 0 or 1, is 0 or 1. On a v2 `bool` array it masks no
    /// stored value, and a store reads a chunk it never wrote as missing in
    /// its place (#2699).
    /// `None` for a fill that is no value of the data type, such as 40000
    /// on an `int16`, 0.5 on any integer type or 2 on a `bool`: an absent
    /// chunk then reads as missing, and a store lists the fill as a finding
    /// (#2619).
    pub fn fill_value(&self) -> Option<f64> {
        self.fill_value
    }

    /// This, with the `fill_value` the document states read as a value of
    /// its data type.
    fn with_fill(mut self, stated: Option<&Value>) -> Self {
        if let Fill::Value(value)
        | Fill::Respelled(value)
        | Fill::Hex { value, .. }
        | Fill::Zeroed(value) = fill_of(stated, self.dtype)
        {
            self.fill_value = Some(value);
        }
        self
    }

    /// The codec configuration, as the document stated it.
    pub fn codecs(&self) -> &CodecSource {
        &self.codecs
    }
}

/// What an array's `fill_value` is, read as a value of its data type.
#[derive(Debug, Clone, PartialEq)]
enum Fill {
    /// `null`, or absent.
    Unstated,
    /// The value, as a decoded element of the data type holds it.
    Value(f64),
    /// The value, written as v3 does not write one of the type: an
    /// integer with a fraction or an exponent part (`100.0`, `1e2`), or a
    /// `bool` as a number (0, 1). v2 states no spelling for either
    /// (#2701).
    Respelled(f64),
    /// A number that is not zero, read as the zero of the data type it
    /// rounds to (`0` or `-0`), as 1e-46 is on a `float32`.
    Zeroed(f64),
    /// A float's bit pattern whose hex digits, `digits` of them, are not the
    /// data type's width, read as the type's own bits.
    Hex {
        /// The value those bits are.
        value: f64,
        /// How many hex digits the pattern has.
        digits: usize,
    },
    /// No value of the data type.
    OutOfType,
}

/// What is wrong with an array document's `fill_value`, for its
/// `zarr.metadata.fill-value` finding (#2619): `None` for one that is a
/// value of the data type, spelled as the type allows, and for a document
/// the store does not read as an array's, such as one whose data type this
/// crate does not read or whose `shape` is no list: the array is left out,
/// so no chunk of it is read as anything.
pub(crate) fn fill_problem(document: &Value, edition: u8) -> Option<FillProblem> {
    let dtype = match edition {
        3 => DType::parse_v3(document.get("data_type")?.as_str()?),
        _ => DType::parse_v2(document.get("dtype")?.as_str()?),
    }
    .ok()?;
    let type_name = dtype.v3_name();
    let problem = fill_of(document.get("fill_value"), dtype);
    // Read whole only for a fill that is wrong, which is rare, so an array
    // whose fill is right costs the walk no second parse.
    if matches!(problem, Fill::Unstated | Fill::Value(_))
        || (edition == 2 && matches!(problem, Fill::Respelled(_)))
        || ArrayMetadata::from_document(document, edition, "zarr.json").is_err()
    {
        return None;
    }
    let stated = Stated::of(document.get("fill_value")?);
    Some(match problem {
        Fill::OutOfType => FillProblem::OutOfType { stated, type_name },
        Fill::Hex { value, digits } => FillProblem::HexWidth {
            stated,
            type_name,
            digits,
            width: dtype.size * 2,
            value,
        },
        Fill::Zeroed(value) => FillProblem::Zeroed {
            stated,
            type_name,
            value,
        },
        Fill::Respelled(value) => FillProblem::Respelled {
            stated,
            type_name,
            value,
        },
        Fill::Unstated | Fill::Value(_) => return None,
    })
}

/// A `fill_value` as a finding gives it: `found`, the value bare (#2408),
/// and `written`, as a message names it after "the fill_value": ` 100`, a
/// string in its quotes so `"100"` is not taken for the number 100, or
/// `, a list,` for a list or an object, which holds no one value (#2663).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Stated {
    pub(crate) found: String,
    pub(crate) written: String,
}

impl Stated {
    fn of(value: &Value) -> Self {
        // A number kept as written is given as written (#2693).
        if let Some(text) = crate::json::written(value) {
            return Self {
                found: text.to_string(),
                written: format!(" {text}"),
            };
        }
        let written = crate::rules::as_written(value);
        Self {
            found: crate::rules::bare(value),
            written: if value.is_array() || value.is_object() {
                format!(", {written},")
            } else {
                format!(" {written}")
            },
        }
    }
}

/// [`fill_problem`]'s answer.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum FillProblem {
    /// No value of the type `type_name` (`int16`), stated as `stated`.
    OutOfType {
        stated: Stated,
        type_name: &'static str,
    },
    /// A hex bit pattern of `digits` digits on a float of `width`, read as
    /// the type's own bits, `value`.
    HexWidth {
        stated: Stated,
        type_name: &'static str,
        digits: usize,
        width: usize,
        value: f64,
    },
    /// A number that is not zero, read as `value`, the zero (`0` or `-0`)
    /// of the type `type_name` it rounds to.
    Zeroed {
        stated: Stated,
        type_name: &'static str,
        value: f64,
    },
    /// A v3 fill read as `value` of the type `type_name`, written as v3
    /// does not write one: an integer with a fraction or an exponent part,
    /// or a `bool` as a number (#2701).
    Respelled {
        stated: Stated,
        type_name: &'static str,
        value: f64,
    },
}

/// A `fill_value` read as a value of `dtype`, in any of the spellings the
/// two editions allow.
///
/// JSON has no NaN or infinity, so both editions spell them as the strings
/// `"NaN"`, `"Infinity"` and `"-Infinity"`, and v3 also allows a float's exact
/// bit pattern as a hex string (`"0x7fc00000"`). Reading only JSON numbers
/// turned every NaN-filled array's absent chunks into holes rather than NaN,
/// which is not what zarr-python reads there (#658). Python's bare `NaN`,
/// `Infinity` and `-Infinity`, which neither edition allows, are read on a
/// float type as the float each names, as zarr-python 3.3.0 reads them, and
/// are no value of an integer type or a `bool`, which zarr-python refuses
/// (#2800).
///
/// A float type takes a number, rounded to the nearest value of its width
/// ("round half to even", v3's Data types, Permitted fill values), so a
/// number past the `float32` range is an infinity, as zarr-python 3.3.0
/// reads it, and one so near zero that it rounds to zero, such as 1e-46, is
/// that zero ([`Fill::Zeroed`], which a store says where it is a v2
/// array's `_FillValue`, #2663). A bit pattern is read as
/// the bits of the data type, as v3 states it ("the hex representation of
/// the bit pattern"): one of another number of digits than the type's
/// width, such as `"0x3f800000"` on a `float64`, is read as those bits all
/// the same, and said ([`Fill::Hex`]).
/// zarr-python 3.3.0 reads its width from its digits instead, so it reads
/// that one as 1.0. One with more bits than the type has is no value of it.
///
/// A number the parser cannot hold as written, such as 1e-400, which it
/// reads as 0, is read from its text where [`crate::json::document`] kept
/// it (#2693): on a float type it is the nearest value, as any number is,
/// and a nonzero one read as zero is [`Fill::Zeroed`]; on an integer type or
/// a `bool` it is compared exactly.
///
/// An integer type takes a whole number "within the representable range of
/// the data type", compared exactly, 64 bits included (#2619); zarr-python
/// 3.3.0 takes `100.0` and `1e2` on an `int16` as 100, and so does this,
/// though v3 permits only "a JSON number with no fraction or exponent part"
/// ([`Fill::Respelled`], #2701). A `bool` takes `false` and `true`, and 0
/// and 1 (`1.0` and `0.0` too), as zarr-python 3.3.0 reads them, though v3
/// permits only "a JSON boolean" ([`Fill::Respelled`] again). Anything else on these types, such as
/// 40000 on an `int16`, `"NaN"`, `"100"`, `true` or a hex string on any
/// integer type, or 2 on a `bool`, is no value of it: v3 permits only a
/// number for an integer type. zarr-python 3.3.0 refuses to open an
/// integer array whose fill is a number out of range, a fraction, a list
/// or a string that is no integer, such as `"NaN"` or `"100.0"`, but reads
/// a string that is an integer, such as `"100"` or `"-5"`, as that integer
/// (refusing one out of range, such as `"-5"` on a `uint8`), and `true` and
/// `false` as 1 and 0, in both editions, and reads 2 on a `bool` as `True`
/// (#2663).
fn fill_of(value: Option<&Value>, dtype: DType) -> Fill {
    let Some(value) = value.filter(|v| !v.is_null()) else {
        return Fill::Unstated;
    };
    let out_of_type = || Fill::OutOfType;
    // A number whose double is not it, as written (#2693).
    let written = crate::json::written(value);
    match dtype.kind {
        ScalarKind::Bool => {
            // 1.0 is 1 here as `100.0` is 100 on an integer type.
            let number = match (value, written) {
                (Value::Bool(b), _) => return Fill::Value(f64::from(u8::from(*b))),
                (_, Some(text)) => crate::json::exact_integer(text).map(|w| w as f64),
                (Value::Number(n), None) => n.as_f64(),
                _ => None,
            };
            match number {
                // As a number, where v3 writes `false` or `true` (#2701).
                Some(b) if b == 0.0 || b == 1.0 => Fill::Respelled(b.abs()),
                _ => out_of_type(),
            }
        }
        ScalarKind::Float => {
            let narrow = |v: f64| match dtype.size {
                // `as` rounds to the nearest `f32`, ties to even, and past
                // its range to an infinity.
                4 => f64::from(v as f32),
                _ => v,
            };
            // The number, and whether it is not zero as written: `None`
            // for no number, `Some(None)` for one that is no double.
            let number = match (value, written) {
                (_, Some(text)) => Some(
                    serde_json::from_str::<f64>(text)
                        .ok()
                        .map(|v| (v, crate::json::nonzero(text))),
                ),
                (Value::Number(n), None) => Some(n.as_f64().map(|v| (v, v != 0.0))),
                _ => None,
            };
            if let Some(number) = number {
                return number.map_or_else(out_of_type, |(v, nonzero)| {
                    let read = narrow(v);
                    // Zero masks every stored zero once it is a v2 array's
                    // `_FillValue`, so a number read as one is said.
                    if read == 0.0 && nonzero {
                        Fill::Zeroed(read)
                    } else {
                        Fill::Value(read)
                    }
                });
            }
            // Python's bare `NaN`, `Infinity` or `-Infinity`, which both
            // editions spell as a string, read as the float it names, as
            // zarr-python 3.3.0 reads it; the walk names the token (#2800).
            if let Some((_, v)) = crate::json::non_finite(value) {
                return Fill::Value(v);
            }
            match value {
                Value::String(s) => match s.as_str() {
                    "NaN" => Fill::Value(f64::NAN),
                    "Infinity" => Fill::Value(f64::INFINITY),
                    "-Infinity" => Fill::Value(f64::NEG_INFINITY),
                    hex => match hex_float(hex, dtype.size) {
                        Some((value, digits)) if digits == dtype.size * 2 => Fill::Value(value),
                        Some((value, digits)) => Fill::Hex { value, digits },
                        None => out_of_type(),
                    },
                },
                _ => out_of_type(),
            }
        }
        ScalarKind::Int | ScalarKind::Uint => match integer_fill(value, written, dtype) {
            // As a decoded element is widened, the nearest `f64`.
            Some((w, false)) => Fill::Value(w as f64),
            Some((w, true)) => Fill::Respelled(w as f64),
            None => out_of_type(),
        },
    }
}

/// An integer `fill_value` of `dtype`, `written` being its text when the
/// document kept it as written: the whole number it states, exactly, and
/// whether it is written with a fraction or an exponent part, which v3 does
/// not allow here (#2701). `None` for one that is no whole number in the
/// type's range.
fn integer_fill(value: &Value, written: Option<&str>, dtype: DType) -> Option<(i128, bool)> {
    let whole: Option<(i128, bool)> = match (value, written) {
        (_, Some(text)) => {
            crate::json::exact_integer(text).map(|w| (w, !crate::json::integer_literal(text)))
        }
        (Value::Number(n), None) => n
            .as_i64()
            .map(i128::from)
            .or_else(|| n.as_u64().map(i128::from))
            .map(|w| (w, false))
            .or_else(|| {
                // A document [`crate::json::document`] read keeps every
                // double on an integer type as written, so a double here is
                // from a value parsed elsewhere, read as its double was.
                // `as` saturates, and a saturated value is outside every
                // range below.
                n.as_f64()
                    .filter(|v| v.is_finite() && v.fract() == 0.0)
                    .map(|v| (v as i128, true))
            }),
        _ => None,
    };
    let bits = u32::try_from(dtype.size * 8).unwrap_or(u32::MAX).min(64);
    let (low, high) = if dtype.kind == ScalarKind::Int {
        (-(1i128 << (bits - 1)), (1i128 << (bits - 1)) - 1)
    } else {
        (0, (1i128 << bits) - 1)
    };
    whole.filter(|(w, _)| (low..=high).contains(w))
}

/// The `fill_value` `document` states for an array of the integer `dtype`,
/// as the exact integer it is, when it is a value of the type: what
/// [`ArrayMetadata::fill_value`] gives as the nearest `f64`, which for a
/// 64-bit integer past 2^53 may be another integer's too (#2772). `None`
/// for any other type, and for a fill that is none of the type's values.
pub(crate) fn exact_integer_fill(document: &Value, dtype: DType) -> Option<i128> {
    if !matches!(dtype.kind, ScalarKind::Int | ScalarKind::Uint) {
        return None;
    }
    let value = document.get("fill_value").filter(|v| !v.is_null())?;
    integer_fill(value, crate::json::written(value), dtype).map(|(w, _)| w)
}

/// A v3 float `fill_value` stated as its bit pattern, `0x` and hex digits,
/// for a float of `size` bytes: the value of those bits in that float, and
/// how many digits there are. `None` when it is no bit pattern or has more
/// bits than the float.
fn hex_float(text: &str, size: usize) -> Option<(f64, usize)> {
    let digits = text.strip_prefix("0x")?;
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let bits = u64::from_str_radix(digits, 16).ok()?;
    let value = match size {
        4 => f64::from(f32::from_bits(u32::try_from(bits).ok()?)),
        8 => f64::from_bits(bits),
        _ => return None,
    };
    Some((value, digits.len()))
}

fn document(json: &str, holds: crate::json::Holds) -> Result<Value, FieldglassError> {
    crate::json::document(json.as_bytes(), holds)
        .map_err(|e| FieldglassError::Parse(format!("Zarr metadata is not JSON: {e}")))
}

/// One `shape`-shaped field: a list of non-negative lengths.
///
/// **An empty list is a zero-dimensional array, not an error.** Zarr allows
/// one, it holds exactly one chunk, and both editions have a spelling for that
/// chunk's key. The reader this replaced refused it (`names no axes`) while the
/// planner's accepted it, which is the kind of disagreement one parser exists
/// to end.
fn extents(value: Option<&Value>, what: &str) -> Result<Vec<u64>, FieldglassError> {
    let list = value
        .and_then(Value::as_array)
        .ok_or_else(|| FieldglassError::Parse(format!("{what} is missing or is not a list")))?;
    list.iter()
        .map(|v| {
            v.as_u64().ok_or_else(|| {
                FieldglassError::Parse(format!(
                    "{what} holds a value that is not a non-negative length"
                ))
            })
        })
        .collect()
}

fn separator(value: &Value) -> Result<char, FieldglassError> {
    Ok(ChunkKeyEncoding::separator_from_str(
        value.as_str().unwrap_or_default(),
    )?)
}

#[cfg(test)]
mod tests {
    use super::*;

    const V2: &str = r#"{
        "zarr_format": 2, "shape": [4, 6], "chunks": [2, 3],
        "dtype": "<f4", "compressor": null, "fill_value": 0.0,
        "order": "C", "filters": null, "dimension_separator": "."
    }"#;

    const V3: &str = r#"{
        "zarr_format": 3, "node_type": "array", "shape": [4, 6],
        "data_type": "float32",
        "chunk_grid": {"name": "regular", "configuration": {"chunk_shape": [2, 3]}},
        "chunk_key_encoding": {"name": "default", "configuration": {"separator": "/"}},
        "fill_value": 0.0, "codecs": [{"name": "bytes", "configuration": {"endian": "little"}}]
    }"#;

    /// The two editions describe one array, and the reader answers the same
    /// questions of both — which is the whole point of there being one of it.
    #[test]
    fn the_two_editions_read_to_one_model() {
        let v2 = ArrayMetadata::parse(V2).unwrap();
        let v3 = ArrayMetadata::parse(V3).unwrap();

        assert_eq!(v2.zarr_format(), 2);
        assert_eq!(v3.zarr_format(), 3);
        assert_eq!(v2.grid().shape(), v3.grid().shape());
        assert_eq!(v2.grid().chunk_shape(), v3.grid().chunk_shape());
        assert_eq!(v2.grid().grid_shape(), v3.grid().grid_shape());

        // They spell the same chunk differently, and both spellings are what
        // the committed stores use as file names.
        assert_eq!(v2.chunk_key(&[1, 1]).unwrap(), "1.1");
        assert_eq!(v3.chunk_key(&[1, 1]).unwrap(), "c/1/1");
    }

    /// A zero-dimensional array is legal and has one chunk. The codec-side
    /// reader used to refuse it and the planner's accepted it; one parser means
    /// one answer, and the specification's answer is that it is fine.
    #[test]
    fn a_zero_dimensional_array_is_read_rather_than_refused() {
        let v2 = ArrayMetadata::parse(
            r#"{"zarr_format": 2, "shape": [], "chunks": [], "dtype": "<f4"}"#,
        )
        .unwrap();
        assert_eq!(v2.grid().rank(), 0);
        assert_eq!(v2.chunk_key(&[]).unwrap(), "0");

        let v3 = ArrayMetadata::parse(
            r#"{"zarr_format": 3, "node_type": "array", "shape": [],
                "data_type": "uint8",
                "chunk_grid": {"name": "regular", "configuration": {"chunk_shape": []}},
                "codecs": []}"#,
        )
        .unwrap();
        assert_eq!(v3.chunk_key(&[]).unwrap(), "c");
    }

    /// v3's `v2` key encoding takes `.` even though the `default` encoding it
    /// sits beside would have meant `/`. The default is the encoding's.
    #[test]
    fn the_v2_key_encoding_under_v3_takes_its_own_default_separator() {
        let text = V3.replace(
            r#""chunk_key_encoding": {"name": "default", "configuration": {"separator": "/"}}"#,
            r#""chunk_key_encoding": {"name": "v2"}"#,
        );
        let meta = ArrayMetadata::parse(&text).unwrap();
        assert_eq!(meta.key_encoding(), ChunkKeyEncoding::V2);
        assert_eq!(meta.separator(), '.');
        assert_eq!(meta.chunk_key(&[1, 0]).unwrap(), "1.0");
    }

    /// A name the document gives is quoted as it was typed, with an invisible
    /// character shown (#1659).
    #[test]
    fn a_refused_name_is_quoted_with_its_invisible_characters_shown() {
        let doc = |grid: &str, encoding: &str| {
            format!(
                r#"{{"zarr_format": 3, "node_type": "array", "shape": [4],
                    "data_type": "uint8", "codecs": [],
                    "chunk_grid": {grid},
                    "chunk_key_encoding": {encoding}}}"#
            )
        };
        let regular = r#"{"name": "regular", "configuration": {"chunk_shape": [2]}}"#;
        let err = ArrayMetadata::parse(&doc(r#"{"name": "a\u200bb"}"#, r#"{"name": "default"}"#))
            .unwrap_err();
        assert!(err.to_string().contains("grid \"a\\u{200b}b\""), "{err}");
        let err = ArrayMetadata::parse(&doc(regular, r#"{"name": "n\u200bx"}"#)).unwrap_err();
        assert!(
            err.to_string().contains("encoding \"n\\u{200b}x\""),
            "{err}"
        );
    }

    /// Each unsupported feature is refused in one place, so the two readers
    /// that used to do this separately cannot drift about which is which.
    #[test]
    fn what_is_not_read_is_refused_once_and_by_name() {
        let cases = [
            (
                r#"{"zarr_format": 3, "node_type": "array", "shape": [4],
                    "data_type": "uint8", "codecs": [],
                    "chunk_grid": {"name": "rectilinear"}}"#,
                "rectilinear",
            ),
            (
                r#"{"zarr_format": 3, "node_type": "array", "shape": [4],
                    "data_type": "uint8", "codecs": [],
                    "chunk_grid": {"name": "regular", "configuration": {"chunk_shape": [2]}},
                    "chunk_key_encoding": {"name": "nested"}}"#,
                "nested",
            ),
            (
                r#"{"zarr_format": 4, "shape": [4], "chunks": [2], "dtype": "<f4"}"#,
                "zarr_format 4",
            ),
        ];
        for (json, expected) in cases {
            let err = ArrayMetadata::parse(json).unwrap_err();
            assert!(
                err.to_string().contains(expected),
                "{json} gave {err}, which does not name {expected:?}"
            );
        }

        // A group's document, handed over where an array's was expected.
        let group = r#"{"zarr_format": 3, "node_type": "group", "attributes": {}}"#;
        assert!(matches!(
            ArrayMetadata::parse(group),
            Err(FieldglassError::WrongLayout(_))
        ));
    }

    /// A `zarr_format` of 0 names no edition, so the document is damaged, and
    /// anything above 3 names an edition this crate does not read (#2260).
    /// Version 1 kept its metadata in a `meta` document, never a `.zarray` or
    /// a `zarr.json`, so 1 is damage through every entry point, `parse`
    /// included (#2291). So is a `zarr_format` that is not a whole number,
    /// `null` among them. One that is absent is the edition the entry point
    /// reads, as in 0.6.2, except through `parse`, which has nothing to
    /// decide from (#2338).
    #[test]
    fn zarr_format_follows_the_edition_rule() {
        let doc =
            |format: &str| format!(r#"{{"zarr_format": {format}, "shape": [4], "chunks": [2]}}"#);
        for (format, damaged) in [
            ("0", true),
            ("1", true),
            ("4", false),
            ("255", false),
            ("4.0", false),
            ("1e30", false),
            (r#""3""#, true),
            (r#""2""#, true),
            ("2.5", true),
            ("-3", true),
            ("null", true),
            ("[3]", true),
        ] {
            let json = doc(format);
            for (entry, got) in [
                ("parse", ArrayMetadata::parse(&json)),
                ("from_v2", ArrayMetadata::from_v2(&json)),
                ("from_v3", ArrayMetadata::from_v3(&json)),
            ] {
                let err = got.expect_err("refused");
                if damaged {
                    assert!(
                        matches!(err, FieldglassError::Parse(_)),
                        "{entry} {format}: {err:?}"
                    );
                } else {
                    assert!(
                        matches!(err, FieldglassError::UnsupportedSection(_)),
                        "{entry} {format}: {err:?}"
                    );
                }
                assert!(
                    err.to_string().contains("zarr_format"),
                    "{entry} {format}: {err}"
                );
            }
        }
        let absent = r#"{"shape": [4], "chunks": [2], "dtype": "<f4"}"#;
        assert!(matches!(
            ArrayMetadata::parse(absent),
            Err(FieldglassError::Parse(_))
        ));
        assert_eq!(ArrayMetadata::from_v2(absent).unwrap().zarr_format(), 2);
        let absent_v3 = r#"{"node_type": "array", "shape": [4], "data_type": "float32",
            "chunk_grid": {"name": "regular", "configuration": {"chunk_shape": [2]}},
            "codecs": []}"#;
        assert_eq!(ArrayMetadata::from_v3(absent_v3).unwrap().zarr_format(), 3);
        // The other edition's number, through its reader, is a document at
        // odds with itself.
        assert!(matches!(
            ArrayMetadata::from_v2(&doc("3")),
            Err(FieldglassError::Parse(_))
        ));
        assert!(matches!(
            ArrayMetadata::from_v3(&doc("2")),
            Err(FieldglassError::Parse(_))
        ));
        // A whole number written with a fraction of 0 is that number, as JSON
        // Schema reads an integer.
        let v2 = r#"{"zarr_format": 2.0, "shape": [4], "chunks": [2], "dtype": "<f4"}"#;
        assert_eq!(ArrayMetadata::parse(v2).expect("2.0 is 2").zarr_format(), 2);
        assert_eq!(
            ArrayMetadata::from_v2(v2).expect("2.0 is 2").zarr_format(),
            2
        );
    }

    /// A document read by the key it is stored under: one that states no
    /// `zarr_format` is the edition its file name fixes, and the repair is a
    /// finding naming the key (#2338). One that states it, or a key of
    /// another name, repairs nothing, and the document's own number decides.
    #[test]
    fn a_stored_document_with_no_version_is_its_file_names_edition() {
        let v2 = r#"{"shape": [4], "chunks": [2], "dtype": "<f4"}"#;
        let (meta, found) = ArrayMetadata::parse_stored("t/.zarray", v2).unwrap();
        assert_eq!(meta.zarr_format(), 2);
        let [found] = found.as_slice() else {
            panic!("one repair: {found:?}");
        };
        assert_eq!(found.rule().id(), "zarr.metadata.zarr-format");
        assert_eq!(found.object(), Some("t/.zarray"));
        assert_eq!(found.location().variable.as_deref(), Some("t"));
        assert_eq!(found.used(), Some("2"));
        // At the array a walk names, without the key's empty segments
        // (#2476).
        let (_, found) = ArrayMetadata::parse_stored("/a//b/.zarray", v2).unwrap();
        assert_eq!(found[0].location().variable.as_deref(), Some("a/b"));
        let v3 = r#"{"node_type": "array", "shape": [4], "data_type": "float32",
            "chunk_grid": {"name": "regular", "configuration": {"chunk_shape": [2]}},
            "codecs": []}"#;
        let (meta, found) = ArrayMetadata::parse_stored("zarr.json", v3).unwrap();
        assert_eq!(meta.zarr_format(), 3);
        // An array at the root has no name in the store.
        assert_eq!(found[0].location().variable, None);
        assert_eq!(
            found
                .iter()
                .map(fieldglass_core::Finding::used)
                .collect::<Vec<_>>(),
            [Some("3")]
        );
        // Stated as its key's edition: no repair.
        let (meta, found) = ArrayMetadata::parse_stored("t/.zarray", V2).unwrap();
        assert_eq!((meta.zarr_format(), found.len()), (2, 0));
        let (meta, found) = ArrayMetadata::parse_stored("t/zarr.json", V3).unwrap();
        assert_eq!((meta.zarr_format(), found.len()), (3, 0));
        // Another name fixes nothing: the document's own number decides, as
        // `parse` lets it.
        assert!(ArrayMetadata::parse_stored("t/meta.json", v2).is_err());
        let (meta, found) = ArrayMetadata::parse_stored("t/meta.json", V3).unwrap();
        assert_eq!((meta.zarr_format(), found.len()), (3, 0));
    }

    /// A document stored under one edition's file name that states the other
    /// edition is held to its key, as the store walk holds it: refused with
    /// the walk's words, not read as the edition it states (#2370).
    #[test]
    fn a_stored_document_is_held_to_its_keys_edition() {
        for (key, json, refusal) in [
            ("t/.zarray", V3, "this .zarray states zarr_format 3, not 2"),
            (".zarray", V3, "this .zarray states zarr_format 3, not 2"),
            (
                "t/zarr.json",
                V2,
                "this zarr.json states zarr_format 2, not 3",
            ),
        ] {
            let err = ArrayMetadata::parse_stored(key, json).expect_err(key);
            assert!(
                matches!(err, FieldglassError::Parse(_)) && err.to_string().contains(refusal),
                "{key}: {err}"
            );
        }
        // An edition neither reads is refused as `parse` refuses it.
        let v4 = V3.replace(r#""zarr_format": 3"#, r#""zarr_format": 4"#);
        assert!(matches!(
            ArrayMetadata::parse_stored("t/zarr.json", &v4),
            Err(FieldglassError::UnsupportedSection(_))
        ));
    }

    /// A `.zgroup` key holds a group's document, never an array's, so
    /// asking it for array metadata is refused as describing a group,
    /// whatever its body says, and named by its own file name (#2370).
    #[test]
    fn a_zgroup_key_is_refused_as_a_group() {
        for json in [V2, V3, r#"{"zarr_format": 2}"#] {
            let err = ArrayMetadata::parse_stored("t/.zgroup", json).expect_err(json);
            assert!(
                matches!(err, FieldglassError::WrongLayout(_))
                    && err
                        .to_string()
                        .contains("this .zgroup describes a group, not an array"),
                "{err}"
            );
        }
    }

    /// A v3 `zarr.json` that describes an array but states no `node_type`,
    /// or one v3 does not have, breaks a rule v3 makes mandatory. A store
    /// walk reads that node as a group and leaves the array out; every
    /// entry point that reads one as an array refuses it, in the walk's
    /// words, citing the rule (#2370).
    #[test]
    fn an_array_with_no_node_type_is_refused_in_the_walks_words() {
        let missing = V3.replace(r#""node_type": "array","#, "");
        let unknown = V3.replace(r#""node_type": "array""#, r#""node_type": 5"#);
        let other = V3.replace(r#""node_type": "array""#, r#""node_type": "table""#);
        for (json, states) in [
            (missing.as_str(), "no node_type"),
            (unknown.as_str(), "node_type 5, not \"array\""),
            (other.as_str(), "node_type \"table\", not \"array\""),
        ] {
            let words = format!(
                "its zarr.json describes an array but states {states}, so it is read as a group"
            );
            for err in [
                ArrayMetadata::from_v3(json).unwrap_err(),
                ArrayMetadata::parse(json).unwrap_err(),
                ArrayMetadata::parse_stored("t/zarr.json", json).unwrap_err(),
            ] {
                assert!(matches!(err.kind(), FieldglassError::Parse(_)), "{err:?}");
                assert!(err.to_string().contains(&words), "{err}");
                assert_eq!(
                    err.rule().map(fieldglass_core::Rule::id),
                    Some("zarr.metadata.node-type")
                );
            }
        }
        // A group's document is still refused as a group, as before.
        let group = V3.replace(r#""node_type": "array""#, r#""node_type": "group""#);
        assert!(matches!(
            ArrayMetadata::from_v3(&group),
            Err(FieldglassError::WrongLayout(_))
        ));
    }

    /// The refusals the shared array model owns arrive through it, so a rank
    /// mismatch reads the same here as anywhere else.
    #[test]
    fn the_models_own_refusals_come_through_it() {
        let ranks = r#"{"zarr_format": 2, "shape": [4, 6], "chunks": [2], "dtype": "<f4"}"#;
        assert!(matches!(
            ArrayMetadata::parse(ranks),
            Err(FieldglassError::Array(
                fieldglass_core::array::ArrayError::RankMismatch { .. }
            ))
        ));

        let zero = r#"{"zarr_format": 2, "shape": [4], "chunks": [0], "dtype": "<f4"}"#;
        assert!(matches!(
            ArrayMetadata::parse(zero),
            Err(FieldglassError::Array(
                fieldglass_core::array::ArrayError::ZeroChunkExtent { axis: 0 }
            ))
        ));

        let separator = r#"{"zarr_format": 2, "shape": [4], "chunks": [2],
            "dtype": "<f4", "dimension_separator": "-"}"#;
        assert!(matches!(
            ArrayMetadata::parse(separator),
            Err(FieldglassError::Array(
                fieldglass_core::array::ArrayError::BadSeparator { .. }
            ))
        ));
    }

    /// An extent that is not a count is not a length. `as u64` would turn -1
    /// into a very large array.
    #[test]
    fn an_extent_that_is_not_a_count_is_refused() {
        for shape in ["[-1, 6]", "[4.5, 6]", r#"["4", 6]"#, "4"] {
            let json = format!(
                r#"{{"zarr_format": 2, "shape": {shape}, "chunks": [2, 3], "dtype": "<f4"}}"#
            );
            assert!(
                ArrayMetadata::parse(&json).is_err(),
                "{shape} should not parse as a shape"
            );
        }
    }

    /// The codec configuration is carried verbatim, because building the chain
    /// is the other half of the crate's job and may not be compiled at all.
    #[test]
    fn the_codec_configuration_is_carried_as_stated() {
        let meta = ArrayMetadata::parse(V2).unwrap();
        assert!(matches!(
            meta.codecs(),
            CodecSource::V2 {
                order: ElementOrder::C,
                ..
            }
        ));

        let fortran =
            ArrayMetadata::parse(&V2.replace(r#""order": "C""#, r#""order": "F""#)).unwrap();
        assert!(matches!(
            fortran.codecs(),
            CodecSource::V2 {
                order: ElementOrder::Fortran,
                ..
            }
        ));

        assert!(matches!(
            ArrayMetadata::parse(V3).unwrap().codecs(),
            CodecSource::V3 { .. }
        ));

        // An order that is neither is refused where it is read, not where it
        // would have been applied.
        let bad = V2.replace(r#""order": "C""#, r#""order": "Z""#);
        assert!(ArrayMetadata::parse(&bad).is_err());
    }
}

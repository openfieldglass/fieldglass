//! What a manifest, a source description, or a fetched range can fail with.
//!
//! Every variant carries the values that failed rather than a sentence built
//! around them, so a host can report the mismatch in its own words and a test
//! can assert on the pair instead of on prose.

use fieldglass_core::error::counted;
use fieldglass_core::quoted;

/// Which manifest dialect a parse failure, or a plan item's claims, came from.
///
/// Carried on the error rather than baked into each message so the two dialects
/// share one variant per shape of failure. Carried on an
/// [`Expectation`](crate::Expectation) because what a sidecar's words mean depends on
/// which sidecar wrote them (#1093): `sfc` on an ECMWF `.index` is any
/// single-level field, 2-metre temperature included, while `surface` on a
/// wgrib2 `.idx` is the ground.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Dialect {
    /// The wgrib2 `.idx` sidecar: colon-separated text, one line per record.
    Wgrib2Idx,
    /// The ECMWF `.index` sidecar: JSON lines, one object per record.
    EcmwfIndex,
    /// A kerchunk reference document: one JSON object mapping a store key to
    /// data or to a byte range of some object.
    Kerchunk,
    /// A Zarr array metadata document — a v2 `.zarray` or a v3 `zarr.json` —
    /// read for the chunk grid and the key spelling, and for nothing else.
    ZarrMetadata,
}

impl std::fmt::Display for Dialect {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Wgrib2Idx => "wgrib2 .idx",
            Self::EcmwfIndex => "ECMWF .index",
            Self::Kerchunk => "kerchunk references",
            Self::ZarrMetadata => "Zarr metadata",
        })
    }
}

/// Everything this crate can refuse.
///
/// Line numbers are 1-based and count **every** line of the source text,
/// blank ones included, so a number here is the number an editor shows.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum FetchPlanError {
    /// A record had fewer fields than the dialect's grammar requires.
    #[error("{dialect} line {line}: expected at least {expected} fields, found {found}")]
    ShortRecord {
        /// Which dialect was being read.
        dialect: Dialect,
        /// 1-based line number.
        line: usize,
        /// How many fields the grammar needs.
        expected: usize,
        /// How many the line had.
        found: usize,
    },

    /// A field that must be an integer was not one.
    #[error("{dialect} line {line}: {field} is not an integer: {}", quoted(.value))]
    NotAnInteger {
        /// Which dialect was being read.
        dialect: Dialect,
        /// 1-based line number.
        line: usize,
        /// The field's name in the dialect's own vocabulary (`offset`,
        /// `_length`, …).
        field: &'static str,
        /// What was there instead.
        value: String,
    },

    /// A byte offset or length was negative, which no range can be built from.
    #[error("{dialect} line {line}: {field} must not be negative, got {value}")]
    NegativeOffset {
        /// Which dialect was being read.
        dialect: Dialect,
        /// 1-based line number.
        line: usize,
        /// The field's name in the dialect's own vocabulary.
        field: &'static str,
        /// The negative value.
        value: i64,
    },

    /// A record's offset and length cannot make a fetchable range: the length
    /// is zero, or `offset + length` does not fit in a `u64`.
    ///
    /// Refused at parse time because a zero length has no `Range` header, and a
    /// host that read the missing header as "no range" would download the
    /// whole object.
    #[error("{dialect} line {line}: _offset {offset} and _length {length}: {detail}")]
    BadRange {
        /// Which dialect was being read.
        dialect: Dialect,
        /// 1-based line number.
        line: usize,
        /// The record's offset.
        offset: u64,
        /// The record's length.
        length: u64,
        /// Which rule it broke.
        detail: &'static str,
    },

    /// An [`Exact`](crate::PlanRange::Exact) range with a zero length, or whose
    /// end does not fit in a `u64`, was asked for an HTTP `Range` header.
    #[error(
        "a range of {} at offset {offset} has no HTTP Range header: \
         the length must be above zero and offset + length must fit in 64 bits",
        counted(*.length, "byte")
    )]
    UnfetchableRange {
        /// Where the range starts.
        offset: u64,
        /// How many bytes it claims.
        length: u64,
    },

    /// A wgrib2 record number was neither `n` nor `n.m`.
    #[error("wgrib2 .idx line {line}: record number {} is neither `n` nor `n.m`", quoted(.value))]
    BadRecordNumber {
        /// 1-based line number.
        line: usize,
        /// What was there instead.
        value: String,
    },

    /// A wgrib2 reference-time field did not carry the `d=` prefix.
    #[error("wgrib2 .idx line {line}: expected a `d=` reference time, found {}", quoted(.value))]
    MissingDatePrefix {
        /// 1-based line number.
        line: usize,
        /// What was there instead.
        value: String,
    },

    /// Offsets ran backwards.
    ///
    /// A sidecar's records describe one object read front to back, so a smaller
    /// offset after a larger one means the file is not the index it claims to
    /// be — and the range arithmetic (each message ends where the next begins)
    /// would silently produce a negative length.
    #[error(
        "wgrib2 .idx line {line}: offset {offset} is below the previous record's offset \
         {previous_offset}; a sidecar's records must not run backwards"
    )]
    DescendingOffset {
        /// 1-based line number of the offending record.
        line: usize,
        /// Its offset.
        offset: u64,
        /// The offset it should not have fallen below.
        previous_offset: u64,
    },

    /// A JSON-lines record did not parse.
    #[error("ECMWF .index line {line}: {detail}")]
    Json {
        /// 1-based line number.
        line: usize,
        /// `serde_json`'s own message, which already names the column.
        detail: String,
    },

    /// A key the dialect requires was absent.
    #[error("{dialect} line {line}: required key {} is missing", quoted(.key))]
    MissingKey {
        /// Which dialect was being read.
        dialect: Dialect,
        /// 1-based line number.
        line: usize,
        /// The absent key.
        key: &'static str,
    },

    /// A key pattern contained a placeholder this crate does not expand.
    ///
    /// Refused rather than passed through: a key with an unexpanded `{ }` in it
    /// fetches nothing, and the 404 that follows is a much worse error message
    /// than this one.
    #[error(
        "key pattern placeholder {{{placeholder}}} is not one of \
         yyyy, yy, mm, dd, doy, HH, H, fff, ff, f"
    )]
    UnknownPlaceholder {
        /// The unrecognized name, without its braces.
        placeholder: String,
    },

    /// A key pattern had a `{` with no matching `}`.
    #[error("key pattern has an unterminated placeholder starting at byte {at}")]
    UnterminatedPlaceholder {
        /// Byte index of the opening brace.
        at: usize,
    },

    /// A source description listed no cycle hours, so it describes no runs.
    #[error("a source must list at least one cycle hour")]
    NoCycleHours,

    /// A cycle hour outside `0..=23`.
    #[error("cycle hour {hour} is not in 0..=23")]
    CycleHourOutOfRange {
        /// The offending hour.
        hour: u8,
    },

    /// Cycle hours were not strictly ascending.
    ///
    /// Strict, so this catches a duplicate as well as an unsorted list; both
    /// would make `candidates` emit the same run twice.
    #[error(
        "cycle hours must be strictly ascending, got {}",
        .hours.iter().map(ToString::to_string).collect::<Vec<_>>().join(", ")
    )]
    UnsortedCycleHours {
        /// The list as given.
        hours: Vec<u8>,
    },

    /// `max_candidates` above the cap [`MAX_CANDIDATES`](crate::MAX_CANDIDATES).
    ///
    /// The count is host catalog data; unbounded, it sizes both the day walk
    /// and the list of keys built.
    #[error("max_candidates {max_candidates} is above the limit of {limit}")]
    TooManyCandidates {
        /// The value the source asked for.
        max_candidates: u32,
        /// The most that is allowed.
        limit: u32,
    },

    /// A timestamp that the proleptic Gregorian arithmetic here cannot express.
    ///
    /// The bound is generous — roughly ±2.9 million years — and exists so the
    /// day-count arithmetic can be plain `i64` without a silent wrap.
    #[error("{unix_secs} is outside the Unix-time range this crate converts")]
    TimeOutOfRange {
        /// The offending value.
        unix_secs: i64,
    },

    /// An open-ended or whole-object range was closed against an object size
    /// that ends before the range starts.
    #[error(
        "cannot close a range starting at {offset} against an object of {}",
        counted(*.object_size, "byte")
    )]
    OffsetPastEnd {
        /// Where the range starts.
        offset: u64,
        /// The object size the host supplied.
        object_size: u64,
    },

    // ── The chunk-addressing dialects ───────────────────────────────────────
    //
    // These carry no line number, and that is the difference rather than an
    // omission: a `.idx` and a `.index` are line grammars, while a kerchunk
    // reference document and a Zarr metadata document are each one JSON value.
    // What locates a failure in them is the key it was under, so that is what
    // these carry.
    /// A whole document did not parse as JSON.
    #[error("{dialect}: {detail}")]
    Document {
        /// Which document was being read.
        dialect: Dialect,
        /// `serde_json`'s own message, which names the line and column.
        detail: String,
    },

    /// A key the document's grammar requires was absent.
    #[error("{dialect}: required field {} is missing", quoted(.key))]
    MissingField {
        /// Which document was being read.
        dialect: Dialect,
        /// The absent field, dotted where it is nested.
        key: &'static str,
    },

    /// A field was present and was not the kind of value it has to be.
    #[error("{dialect}: {} must be {expected}", quoted(.key))]
    BadFieldType {
        /// Which document was being read.
        dialect: Dialect,
        /// The field's name in the document's own vocabulary.
        key: &'static str,
        /// What the grammar requires, in words.
        expected: &'static str,
    },

    /// The document uses something this crate deliberately does not read.
    ///
    /// Refused rather than skipped: a document read past the part that was not
    /// understood returns a plan that is short by however much that part
    /// addressed, with nothing to say so.
    #[error("{dialect}: unsupported — {feature}")]
    UnsupportedFeature {
        /// Which document was being read.
        dialect: Dialect,
        /// What was there, named so a host can report it.
        feature: &'static str,
    },

    /// A kerchunk document declared a version this crate does not read.
    #[error("kerchunk references: version {found} is not read; only version 1 is")]
    UnsupportedKerchunkVersion {
        /// The value of the document's `version`, as written.
        found: String,
    },

    /// A Zarr metadata document declared an edition this crate does not read.
    #[error("Zarr metadata: zarr_format {found} is not read; only 2 and 3 are")]
    UnsupportedZarrFormat {
        /// The value of the document's `zarr_format`, as written.
        found: String,
    },

    /// The array's chunks are not laid out on a regular grid.
    ///
    /// Only `regular` divides an array into equal chunks, which is the whole of
    /// the arithmetic here; a rectilinear grid states each chunk's extent
    /// separately and needs a different one.
    #[error("Zarr metadata: chunk grid {} is not read; only \"regular\" is", quoted(.name))]
    UnsupportedChunkGrid {
        /// The grid's name, as the document spells it.
        name: String,
    },

    /// The array spells its chunk keys with a convention this crate does not
    /// know, so no key it built would find an object.
    #[error(
        "Zarr metadata: chunk key encoding {} is not read; only \"default\" and \"v2\" are", quoted(.name)
    )]
    UnsupportedChunkKeyEncoding {
        /// The encoding's name, as the document spells it.
        name: String,
    },

    /// A v3 `zarr.json` describes something other than an array.
    ///
    /// A group's metadata has the same file name and none of the fields, so
    /// this says which node it is rather than reporting a missing `shape`.
    #[error("Zarr metadata: this document describes a {node_type}, not an array")]
    NotAnArray {
        /// The document's own `node_type`.
        node_type: String,
    },

    /// One entry of a reference document was not a reference.
    ///
    /// Carries the key because a document holds thousands of them and the
    /// detail alone does not say which one is wrong.
    #[error("kerchunk references: {} is not a valid reference: {detail}", quoted(.key))]
    BadReference {
        /// The store key the entry was under.
        key: String,
        /// What was wrong with it.
        detail: String,
    },

    /// A `{{…}}` holding something other than a template's name.
    ///
    /// The spec's templates are jinja2, so a value may be an expression or a
    /// call. Approximating one builds a URL that fetches the wrong object and
    /// reports success, so it is refused instead.
    #[error("kerchunk references: {} is a jinja2 expression, not a template name", quoted(.expression))]
    UnsupportedTemplate {
        /// What was between the braces.
        expression: String,
    },

    /// A `{{name}}` naming a template the document does not declare.
    #[error("kerchunk references: no template named {}", quoted(.name))]
    UnknownTemplate {
        /// The name that was asked for.
        name: String,
    },

    /// The shared chunk-grid arithmetic refused something.
    ///
    /// One variant rather than the seven this enum used to spell out itself:
    /// the model moved to `fieldglass-core` (#677) and took its refusals with
    /// it, so a rank mismatch reads the same here, in the store walker, and in
    /// any other reader of an array's metadata.
    #[error("{0}")]
    Array(#[from] fieldglass_core::array::ArrayError),

    /// An array's metadata document would not read.
    ///
    /// Carries the reader's message rather than its error: that type holds a
    /// `std::io::Error` and so derives neither `Clone` nor `PartialEq`, which
    /// this enum does. The key is here because a reference document holds
    /// thousands and the message alone does not say which one.
    #[error("kerchunk references: the metadata at {} would not read: {detail}", quoted(.key))]
    Metadata {
        /// The store key the document was under.
        key: String,
        /// What the reader said.
        detail: String,
    },

    /// A reference document carries no metadata for the array asked about.
    #[error("kerchunk references: no array named {} in this document", quoted(.name))]
    NoSuchArray {
        /// The name that was asked for.
        name: String,
    },
}

/// How fetched bytes failed to be what the manifest promised.
///
/// Separate from [`FetchPlanError`] because it is a different claim failing: the
/// manifest parsed fine, the host fetched what it asked for, and the bytes that
/// came back are not the message the sidecar described. Every variant carries
/// both sides — a `.idx` regenerated against a newer object is the common cause,
/// and "expected X, found Y" is what tells a user that is what happened.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Mismatch {
    /// The fetched bytes are shorter than a GRIB §0 indicator section.
    #[error("need at least {need} bytes to read the GRIB indicator section, fetched {fetched}")]
    TooShort {
        /// How many bytes §0 needs.
        need: usize,
        /// How many arrived.
        fetched: usize,
    },

    /// The first four bytes are not `GRIB`.
    ///
    /// The overwhelmingly likely cause is a stale sidecar: the object was
    /// regenerated and every offset after the first change now points into the
    /// middle of some message.
    #[error("expected the bytes \"{expected}\" at offset 0, found \"{found}\"")]
    Magic {
        /// Always `"GRIB"`; spelled out so the pair reads as a pair.
        expected: String,
        /// The four bytes that were there, rendered printably.
        found: String,
    },

    /// The edition octet is not one this envelope check understands.
    #[error("expected GRIB edition 1 or 2, found {found}")]
    Edition {
        /// The octet's value.
        found: u8,
    },

    /// The message's own §0 total length disagrees with what was fetched.
    #[error(
        "the message declares a total length of {} but {fetched} {} fetched",
        counted(*.declared, "byte"),
        if *.fetched == 1 { "was" } else { "were" }
    )]
    Length {
        /// What §0 says.
        declared: u64,
        /// What the host actually has.
        fetched: u64,
    },

    /// An open-ended fetch came back with fewer bytes than the message needs.
    #[error(
        "the message declares {} but only {fetched} {} fetched",
        counted(*.declared, "byte"),
        if *.fetched == 1 { "was" } else { "were" }
    )]
    Truncated {
        /// What §0 says.
        declared: u64,
        /// What the host actually has.
        fetched: u64,
    },

    /// A field the manifest promised is not what the message decodes to.
    ///
    /// Raised by the semantic half of verification, which lives where a decoder
    /// does — this crate names the field and carries the pair so both halves
    /// report a mismatch the same way.
    #[error("the manifest promised {field} {} but the message has {}", quoted(.expected), quoted(.actual))]
    Field {
        /// Which field disagreed, in the manifest's vocabulary.
        field: &'static str,
        /// What the manifest promised.
        expected: String,
        /// What the message says.
        actual: String,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each count-built message gives the noun and verb the count's number
    /// (#2366).
    #[test]
    fn messages_agree_in_number() {
        assert_eq!(
            FetchPlanError::UnfetchableRange {
                offset: u64::MAX,
                length: 1
            }
            .to_string(),
            "a range of 1 byte at offset 18446744073709551615 has no HTTP Range header: the \
             length must be above zero and offset + length must fit in 64 bits"
        );
        assert_eq!(
            FetchPlanError::OffsetPastEnd {
                offset: 2,
                object_size: 1
            }
            .to_string(),
            "cannot close a range starting at 2 against an object of 1 byte"
        );
        assert_eq!(
            Mismatch::Length {
                declared: 2,
                fetched: 1
            }
            .to_string(),
            "the message declares a total length of 2 bytes but 1 was fetched"
        );
        assert_eq!(
            Mismatch::Truncated {
                declared: 1,
                fetched: 0
            }
            .to_string(),
            "the message declares 1 byte but only 0 were fetched"
        );
    }

    /// Both sides of every mismatch have to reach the message, because "the
    /// sidecar is stale" is only legible when the reader can see what was there
    /// instead. A `Display` that dropped one half would still compile and still
    /// look like an error.
    #[test]
    fn a_mismatch_prints_both_sides() {
        let m = Mismatch::Magic {
            expected: "GRIB".into(),
            found: "\\x1a\\x0b..".into(),
        };
        let text = m.to_string();
        assert!(text.contains("GRIB"), "{text}");
        assert!(text.contains("\\x1a\\x0b.."), "{text}");

        let m = Mismatch::Length {
            declared: 100,
            fetched: 97,
        };
        let text = m.to_string();
        assert!(text.contains("100") && text.contains("97"), "{text}");
    }

    /// A parse failure names the dialect, so a host reading both sidecars for
    /// one object can tell which of the two was malformed.
    #[test]
    fn a_parse_failure_names_its_dialect() {
        let e = FetchPlanError::ShortRecord {
            dialect: Dialect::Wgrib2Idx,
            line: 4,
            expected: 6,
            found: 3,
        };
        assert_eq!(
            e.to_string(),
            "wgrib2 .idx line 4: expected at least 6 fields, found 3"
        );

        let e = FetchPlanError::MissingKey {
            dialect: Dialect::EcmwfIndex,
            line: 1,
            key: "_offset",
        };
        assert_eq!(
            e.to_string(),
            "ECMWF .index line 1: required key \"_offset\" is missing"
        );
    }
}

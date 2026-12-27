//! What a reader found wrong in a file, the rule it broke, and what it did
//! about it (ADR-0022, #2003).
//!
//! A [`Finding`] is one such thing, as plain data a host shows or a program
//! reads. It names its rule by [`id`](Rule::id); [`rules`] is the table of
//! every rule this build's readers can cite, with the documents each comes
//! from, which a host looks the id up in. A rule is declared once beside the
//! check that enforces it, as a [`fieldglass_core::Rule`].
//! [`Session::findings`](crate::Session::findings) returns a file's findings.
//!
//! What the reader did is `core`'s [`ReaderAction`], and
//! how bad that is its [`Severity`], so every reader
//! classifies its own actions with an exhaustive match and none is guessed
//! here.
//!
//! A refusal is the same thing seen as an error: a reader that refuses a
//! message or a file has found a `fatal` finding and stopped there. ADR-0022
//! says how the two meet.

use crate::Error;
use crate::error::ErrorLocation;
use crate::{ReaderAction, Severity};
#[cfg(feature = "grib2")]
use fieldglass_core::error::counted;

/// One document a [`Rule`] cites: which part, which edition, and a link to it.
///
/// The wire form of [`fieldglass_core::Reference`].
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "schema", schemars(rename_all = "camelCase"))]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct Reference {
    /// The document and its section or table, such as "TIFF 6.0 Section 2,
    /// Image File Directory".
    label: String,
    /// The edition or version cited.
    edition: String,
    /// A link to that edition's section or table, as deep as the source
    /// allows.
    url: String,
}

impl Reference {
    /// The document and its section or table.
    #[must_use]
    pub fn label(&self) -> &str {
        &self.label
    }

    /// The edition or version cited.
    #[must_use]
    pub fn edition(&self) -> &str {
        &self.edition
    }

    /// A link to that edition's section or table.
    #[must_use]
    pub fn url(&self) -> &str {
        &self.url
    }
}

impl From<&fieldglass_core::Reference> for Reference {
    fn from(r: &fieldglass_core::Reference) -> Self {
        Self {
            label: r.label().to_string(),
            edition: r.edition().to_string(),
            url: r.url().to_string(),
        }
    }
}

/// A rule of a file format, with the documents it comes from.
///
/// The wire form of [`fieldglass_core::Rule`]. A [`Finding`] names its rule
/// by [`id`](Self::id), and [`rules`] lists each rule once, so the title and
/// references cross once however many findings cite them.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "schema", schemars(rename_all = "camelCase"))]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct Rule {
    /// The rule's stable name, lowercase and dot-separated, starting with the
    /// format: `tiff.ifd.chain`. A limit of a reader's own, not a rule of the
    /// format, starts with `fieldglass.`. An id keeps its meaning once
    /// published.
    id: String,
    /// The rule in one sentence.
    title: String,
    /// Where the rule is written down. Every rule in [`rules`] cites at
    /// least one document.
    references: Vec<Reference>,
}

impl Rule {
    /// The rule's stable name.
    #[must_use]
    pub fn id(&self) -> &str {
        &self.id
    }

    /// The rule in one sentence.
    #[must_use]
    pub fn title(&self) -> &str {
        &self.title
    }

    /// Where the rule is written down.
    #[must_use]
    pub fn references(&self) -> &[Reference] {
        &self.references
    }
}

impl From<&fieldglass_core::Rule> for Rule {
    fn from(r: &fieldglass_core::Rule) -> Self {
        Self {
            id: r.id().to_string(),
            title: r.title().to_string(),
            references: r.references().iter().map(Reference::from).collect(),
        }
    }
}

/// Something a reader found wrong in a file: the rule, where, how bad, and
/// what the reader did about it.
///
/// The wire form of [`fieldglass_core::Finding`].
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "schema", schemars(rename_all = "camelCase"))]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct Finding {
    /// The [`id`](Rule::id) of the rule the file broke. Look it up in
    /// [`rules`] for its title and references.
    rule: String,
    /// How bad it is. A finding [`Session::findings`](crate::Session::findings)
    /// returns has the severity its [`action`](Self::action) implies
    /// ([`ReaderAction::severity`]).
    #[cfg_attr(
        feature = "schema",
        schemars(schema_with = "crate::vocabulary::severity")
    )]
    severity: Severity,
    /// What the reader did.
    #[cfg_attr(
        feature = "schema",
        schemars(schema_with = "crate::vocabulary::reader_action")
    )]
    action: ReaderAction,
    /// Where it is, in the terms an error gives a place.
    location: ErrorLocation,
    /// How many bytes, from the location's `byteOffset`, the finding covers.
    /// `null` when the reader does not know.
    byte_length: Option<u64>,
    /// What within the location the finding is about, in the format's own
    /// terms: a TIFF tag (`tag 317`), a store key, an HDF5 datatype or
    /// attribute (`datatype`, `attribute "units"`, or `/g attribute "units"`
    /// for a group's). `null` when the location says it all.
    object: Option<String>,
    /// The value the file has, as text, bare (#2408): a string without its
    /// quotes, with a control or invisible character escaped (an empty one
    /// reads `an empty string`), a number in digits, and its unit when it
    /// has one. Where no
    /// one value is there to show, such as a list where an object belongs,
    /// or a value left out, it is a short phrase for what is there
    /// (`a list`, `missing`). `null` when the reader shows nothing.
    found: Option<String>,
    /// What the rule allows there, as text, bare as
    /// [`found`](Self::found) is: the one value (`7777`), or a short phrase
    /// when the rule allows more than one (`an object`, `array or group`,
    /// `at most 1024`). `null` when the reader shows nothing.
    expected: Option<String>,
    /// What the reader read in place of [`found`](Self::found) when it
    /// repaired, bare as `found` is (`6378137 m`), or a short phrase when it
    /// read more than one value. `null` otherwise, and when it does not
    /// know.
    used: Option<String>,
    /// How many more findings of this rule and kind the reader found in the
    /// file and did not list, past the most it lists. A rule's refusals and
    /// its other findings are capped apart, so a refusal is never lost behind
    /// repairs. It is on the last finding listed of a rule and kind that had
    /// more, and 0 on the rest. A GeoTIFF's counts go by what the reader
    /// did (an ignored tag and a chain's end are counted apart): each is on the
    /// last listed finding of that rule for which it did the same, or of the
    /// rule when none is listed.
    unlisted: u64,
    /// What was wrong, in the reader's words, with no lead such as
    /// `parse error: ` or the format's name (#2408).
    message: String,
}

impl From<&fieldglass_core::Finding> for Finding {
    fn from(f: &fieldglass_core::Finding) -> Self {
        Self {
            rule: f.rule().id().to_string(),
            severity: f.severity(),
            action: f.action(),
            location: ErrorLocation::from(f.location().clone()),
            byte_length: f.byte_length(),
            object: f.object().map(str::to_string),
            found: f.found().map(str::to_string),
            expected: f.expected().map(str::to_string),
            used: f.used().map(str::to_string),
            unlisted: f.unlisted(),
            message: f.message().to_string(),
        }
    }
}

impl Finding {
    /// The [`id`](Rule::id) of the rule the file broke.
    #[must_use]
    pub fn rule(&self) -> &str {
        &self.rule
    }

    /// How bad it is.
    #[must_use]
    pub fn severity(&self) -> Severity {
        self.severity
    }

    /// What the reader did.
    #[must_use]
    pub fn action(&self) -> ReaderAction {
        self.action
    }

    /// Where it is.
    #[must_use]
    pub fn location(&self) -> &ErrorLocation {
        &self.location
    }

    /// How many bytes from the location's offset it covers, when known.
    #[must_use]
    pub fn byte_length(&self) -> Option<u64> {
        self.byte_length
    }

    /// What within the location it is about, when the location does not say.
    #[must_use]
    pub fn object(&self) -> Option<&str> {
        self.object.as_deref()
    }

    /// The value the file has, when there is one to show.
    #[must_use]
    pub fn found(&self) -> Option<&str> {
        self.found.as_deref()
    }

    /// What the rule allows, when there is one value to show.
    #[must_use]
    pub fn expected(&self) -> Option<&str> {
        self.expected.as_deref()
    }

    /// What the reader read in place of the file's value, when it repaired
    /// and knows.
    #[must_use]
    pub fn used(&self) -> Option<&str> {
        self.used.as_deref()
    }

    /// How many more findings of this rule were found and not listed.
    #[must_use]
    pub fn unlisted(&self) -> u64 {
        self.unlisted
    }

    /// What was wrong, in words.
    #[must_use]
    pub fn message(&self) -> &str {
        &self.message
    }

    /// The `fatal` finding a refusal is (ADR-0022 decision 5): for a
    /// `decode` error whose check names its [`rule`](Error::rule), that rule,
    /// the error's location and the reader's own words, with action
    /// `refused`. The words are the error's [`message`](Error::message)
    /// without the place it adds in parentheses, which the finding carries
    /// as its [`location`](Self::location), so a host showing both says the
    /// place once (#2376), and without the `parse error: ` it opens with or
    /// the format a reader names before its words (`TIFF: `), which the
    /// rule says (#2408).
    ///
    /// One place stays in the words: that of a GRIB message held in a Zarr
    /// chunk, as a kerchunk reference holds it. Its refusal is a Zarr error,
    /// whose location names no GRIB message, section or byte, since those
    /// count within the chunk. So the message ends by saying them, in
    /// parentheses: where in the GRIB message the fault is, when the reader
    /// knows, then the chunk, by its key when there is one, and where it is
    /// read from, when the source can say. The key is only in those words:
    /// [`object`](Self::object) is `None`.
    ///
    /// `None` for any other error: an `unsupported`, `short_read`
    /// or `not_fetched` one, or the caller's own, says the build, the
    /// transport or the call fell short, not that the file broke a rule; and
    /// a `decode` error naming no rule has none to cite. That holds for an
    /// `unsupported` error that names a rule too, a reader limit the
    /// validator also reports (#2573): its [`Error::rule`] can match it to
    /// that finding, which only the validator makes. There may be no such
    /// finding to match: a validation whose budget stopped before the field
    /// has none, and a read no validator covers, such as a Kerchunk Zarr
    /// chunk, has none either.
    ///
    /// For a GRIB2 file's refusal its location, byte offset included, is the
    /// one `validate_grib2` gives the same refusal's finding (#2286), and its
    /// message is the words that finding's starts with. When the validator
    /// could not find the refused message's end, the finding goes on to say
    /// where its search for the next message led, which a session, stopping
    /// at the refusal, does not know. It says
    /// nothing of how many bytes the finding covers, which the error does
    /// not carry; `validate_grib2`'s findings do (not linked: it is behind
    /// the `grib2` feature).
    #[must_use]
    pub fn refused(error: &Error) -> Option<Self> {
        let rule = error.rule()?;
        let Error::Decode { detail, cause, .. } = error else {
            return None;
        };
        // The reader's words, without the `parse error: ` its error's text
        // opens with (#2408). An error that crossed the wire has no cause,
        // but its detail is that error's text, so the same words are taken
        // from it.
        let words = match cause.get() {
            Some(e) => e.finding_message(),
            None => detail
                .strip_prefix("parse error: ")
                .unwrap_or(detail)
                .to_string(),
        };
        // And without the format a GeoTIFF error names first, which the rule
        // names.
        #[cfg(feature = "geotiff")]
        let message = fieldglass_geotiff::finding_words(&words).to_string();
        #[cfg(not(feature = "geotiff"))]
        let message = words;
        let action = ReaderAction::Refused;
        Some(Self {
            rule: rule.to_string(),
            severity: action.severity(),
            action,
            location: error.location().cloned().unwrap_or_default(),
            byte_length: None,
            object: None,
            found: None,
            expected: None,
            used: None,
            unlisted: 0,
            message,
        })
    }
}

/// What is wrong in `bytes`, read as a GRIB2 file, with every message read
/// and each field decoded, up to a budget (ADR-0022, #2004, #2267): the
/// findings a
/// [`Session`](crate::Session) gives for the file, and the refusal of each
/// message or field it could not read, as a `fatal` finding, where a session
/// refuses the file at the first.
///
/// For a file a session will not open. The read starts where
/// [`Session::open`](crate::Session::open)'s reader starts (#2326):
///
/// - When format detection finds the GRIB2 message after bytes that are not
///   bulletin framing (#2245), the read starts at that message (#2265). A
///   `GRIB` among the skipped bytes is not refused, and detection's
///   `gts.message.start` repair is the first finding, as in
///   [`Session::findings`](crate::Session::findings).
/// - When detection finds no container, a session refuses the file. If the
///   bytes hold an edition-2 `GRIB` after byte 0, the first finding is then
///   a `fatal` `gts.message.start` refusal of the bytes before it, with the
///   session's reason, which quotes
///   [`Detection::unknown_reason`](fieldglass_core::Detection::unknown_reason)
///   (#2336). Bytes with no edition-2 `GRIB` in them give only the finding
///   for bytes outside any message: they hold no GRIB2 message to cite a
///   rule for.
/// - Otherwise the read starts at byte 0 and lists no detection finding.
///   That includes a file detection opens as another format after such
///   bytes, since a GRIB2 read does not make that repair.
///
/// A message refused at its
/// structure is stepped over to the next, at the end its length gives when
/// its `7777` is there, and otherwise at the next `GRIB` found after its
/// start, which the finding says. A field the build does not decode, such
/// as a packing it has no decoder for, gives no finding: the file broke no
/// rule, and nor does a HEALPix grid stated some way the build does not
/// place, such as an ordering left to local use: its message is read and
/// checked, and only placing it is refused (#2279). Bytes before,
/// between or after the messages are a finding each.
///
/// The same checks as the session's, and the same caps: no message or field
/// is read here that a session would not read.
///
/// The values decoded have a budget, so a small file cannot make this
/// decode without end. The budget is the reader's, and a release may change
/// it: today 64 points for each byte of `bytes`, and at least 67,108,864,
/// one field of the most a session decodes. The fields are
/// decoded in turn while they fit it, and at the first that does not, a
/// `fieldglass.grib2.validation-budget` finding at its section 7 says that
/// decoding stopped there; no later field's values are decoded. A constant
/// field, one value at every point, is checked without its values and counts
/// only at the work its checks do on bytes that are not its own: a bit map
/// reused from an earlier field, and the rows of a reduced grid's list. A
/// field in complex packing (templates 5.2 and 5.3) is checked by its groups
/// without its values, and counts at its number of groups in place of its
/// points, or at its points when its bit map is reused or its groups do not
/// hold, and never at fewer than the rows of its grid's list (#2314).
/// A file of many fields that do decode can still reach the budget.
/// `Grib2Reader::validate` in `fieldglass-grib2` says how a field is
/// counted.
///
/// That finding is not `fatal`, and it means the validation is incomplete:
/// the result is clean only when it holds no `fatal` finding and no
/// `fieldglass.grib2.validation-budget` finding.
///
/// # Errors
///
/// [`Error::Canceled`] when the call runs under a
/// [`cancel`](crate::cancel) flag that is set, as the Node addon's
/// `validateGrib2Async` runs it: the validation stops between one field and
/// the next, or inside a decode. Nothing else, today: `bytes` is in memory
/// and the reader's refusals are findings. A later source that can fail to
/// read is another reason this is a `Result`.
#[cfg(feature = "grib2")]
pub fn validate_grib2(bytes: Vec<u8>) -> Result<Vec<Finding>, Error> {
    let detection = fieldglass_core::detection_from_bytes(&bytes);
    let grib2 = fieldglass_core::Format::Grib2;
    let start = crate::session::scan_start(&detection, grib2);
    // Detection's repair, only when it was to open GRIB2: a repair that
    // opened another format names bytes this read does not skip.
    let detected: &[fieldglass_core::Finding] = if detection.format() == grib2 {
        detection.findings()
    } else {
        &[]
    };
    let size = bytes.len() as u64;
    let found = fieldglass_grib2::Grib2Reader::validate_starting_at(bytes, start)?;
    let refused = if detection.format() == fieldglass_core::Format::Unknown {
        no_container(&detection, &found, size)
    } else {
        None
    };
    Ok(refused
        .iter()
        .chain(detected)
        .chain(fieldglass_core::capped(found).iter())
        .map(Finding::from)
        .collect())
}

/// The refusal a session makes of a file `detection` found no container
/// in, as `gts.message.start`'s `fatal` finding (#2326), when the validation
/// in `found`, of a file of `size` bytes, met an edition-2 `GRIB` after byte
/// 0. `None` when it met none. Its message quotes the session's refusal,
/// and so detection's reason (#2336).
///
/// Detection finding no container means byte 0 holds no signature, so the
/// read from byte 0 gives a finding for bytes outside any message from
/// there, which ends at the first edition-2 `GRIB`, or at the end of the
/// file when there is none.
#[cfg(feature = "grib2")]
fn no_container(
    detection: &fieldglass_core::Detection,
    found: &[fieldglass_core::Finding],
    size: u64,
) -> Option<fieldglass_core::Finding> {
    let gap = found.iter().find(|f| {
        f.rule().id() == "fieldglass.grib2.outside-message" && f.location().byte_offset == Some(0)
    })?;
    let at = gap.byte_length()?;
    if at == 0 || at >= size {
        return None;
    }
    let refused = crate::session::no_container(detection);
    Some(
        fieldglass_core::Finding::new(
            &fieldglass_core::MESSAGE_START,
            fieldglass_core::ReaderAction::Refused,
            fieldglass_core::FieldglassErrorLocation::default().at_offset(0),
            format!(
                "the {} before the GRIB edition 2 section 0 at byte {at} {} no \
                 message, so a session refuses the file: {refused}",
                counted(at, "byte"),
                if at == 1 { "opens" } else { "open" }
            ),
        )
        .with_byte_length(at),
    )
}

/// Every rule this build's readers, and format detection, can cite in a
/// [`Finding`], by [`id`](Rule::id), each once.
///
/// The rule table ADR-0022 calls for: where a host looks up a finding's
/// rule, and what `crates/fieldglass/schema/rules.json` records so the
/// references' links can be checked without building this crate. A format
/// whose reader reports no findings yet has no rules here.
#[must_use]
pub fn rules() -> Vec<Rule> {
    listed_once(statics())
}

/// `statics` as [`rules`] lists them, by id. A rule core declares, such as
/// a CF attribute's, is on the list of every reader that cites it (#2570),
/// and is listed once: one static is one rule, so only the same static is
/// folded, and two statics that share an id are both kept, for the check
/// that ids are unique to catch.
fn listed_once(statics: impl Iterator<Item = &'static fieldglass_core::Rule>) -> Vec<Rule> {
    let mut each: Vec<&'static fieldglass_core::Rule> = statics.collect();
    // By id, and the same static next to itself.
    each.sort_by_key(|r| (r.id(), std::ptr::from_ref(*r) as usize));
    each.dedup_by(|a, b| std::ptr::eq(*a, *b));
    each.into_iter().map(Rule::from).collect()
}

/// Every rule this build's readers and detection can cite, as their statics.
fn statics() -> impl Iterator<Item = &'static fieldglass_core::Rule> {
    // Each reader's list, or none when its feature is off.
    #[cfg(feature = "geotiff")]
    let geotiff = fieldglass_geotiff::RULES;
    #[cfg(not(feature = "geotiff"))]
    let geotiff: &[&fieldglass_core::Rule] = &[];
    #[cfg(feature = "grib2")]
    let grib2 = fieldglass_grib2::RULES;
    #[cfg(not(feature = "grib2"))]
    let grib2: &[&fieldglass_core::Rule] = &[];
    #[cfg(feature = "netcdf")]
    let netcdf = fieldglass_netcdf::RULES;
    #[cfg(not(feature = "netcdf"))]
    let netcdf: &[&fieldglass_core::Rule] = &[];
    #[cfg(feature = "zarr")]
    let zarr = fieldglass_zarr::RULES;
    #[cfg(not(feature = "zarr"))]
    let zarr: &[&fieldglass_core::Rule] = &[];
    // Detection's, in every build: it is core's, and opens every format.
    fieldglass_core::DETECT_RULES
        .iter()
        .chain(geotiff)
        .chain(grib2)
        .chain(netcdf)
        .chain(zarr)
        .copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    static A: fieldglass_core::Rule = fieldglass_core::Rule::new("test.a", "a rule", &[]);
    static B: fieldglass_core::Rule = fieldglass_core::Rule::new("test.b", "b rule", &[]);
    /// Another rule under `A`'s id: a collision, not the same rule.
    static A_AGAIN: fieldglass_core::Rule =
        fieldglass_core::Rule::new("test.a", "another rule under a's id", &[]);

    /// The same static listed by two readers is one rule; two statics under
    /// one id stay two, so a collision is not hidden (#2570).
    #[test]
    fn only_the_same_static_is_listed_once() {
        let ids = |rules: Vec<Rule>| rules.into_iter().map(|r| r.id).collect::<Vec<_>>();
        assert_eq!(
            ids(listed_once([&A, &B, &A].into_iter())),
            ["test.a", "test.b"]
        );
        assert_eq!(
            ids(listed_once([&A, &B, &A_AGAIN, &A].into_iter())),
            ["test.a", "test.a", "test.b"]
        );
    }
}

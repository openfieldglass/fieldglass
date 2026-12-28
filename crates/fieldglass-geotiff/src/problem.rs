//! What was wrong in a file that was read anyway.

use std::fmt;

use fieldglass_core::{FieldglassErrorLocation, Finding, ReaderAction, Reference, Rule};

/// Something wrong in a file that did not stop it being read, and what the
/// reader did about it.
///
/// A TIFF is refused only when what it needs to be read at all is wrong: the
/// header, the first IFD, an image's size or block addresses. Everything else
/// that GDAL reads past, this crate reads past too, and says so here rather
/// than dropping it silently. The cases follow GDAL's and libtiff's warnings
/// for the same files; the wording is this crate's own.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Problem {
    pub(crate) ifd: usize,
    /// Where that IFD starts.
    pub(crate) offset: u64,
    pub(crate) tag: Option<u16>,
    pub(crate) action: Action,
    /// The rule the check that found it enforces.
    pub(crate) rule: &'static Rule,
    /// Where the entry or next-IFD offset it is about starts, and its length,
    /// when it is about one of them.
    pub(crate) field: Option<(u64, u8)>,
    /// The value the file has and the one read in its place, when the check
    /// knows them. Boxed: most problems have neither, and a crafted file can
    /// hold tens of thousands of problems.
    pub(crate) values: Option<Box<FoundUsed>>,
    /// Whether `ifd` is an IFD that could not be read and so is not in
    /// [`Tiff::ifds`](crate::Tiff::ifds): the one that ended the chain by
    /// being unreadable.
    pub(crate) unreadable: bool,
    /// Whether `message` opens by naming an IFD, so
    /// [`Display`](fmt::Display) does not name one before it. True of both
    /// kinds of chain end: the finding and the left-out reason use the words
    /// alone, so they say which IFD themselves (#2460).
    pub(crate) names_ifd: bool,
    pub(crate) message: String,
}

/// The value a file has and the one a reader used in its place.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FoundUsed {
    pub(crate) found: Option<String>,
    pub(crate) used: Option<String>,
}

impl Problem {
    /// The IFD it was found in, by its index in
    /// [`Tiff::ifds`](crate::Tiff::ifds), so always an index that list has.
    ///
    /// `None` when it is about an IFD that could not be read, and so ended
    /// the chain before it: that IFD is not listed, and
    /// [`unreadable_ifd`](Self::unreadable_ifd) gives the index it would have
    /// had. Exactly one of the two is `Some`.
    #[must_use]
    pub fn ifd(&self) -> Option<usize> {
        (!self.unreadable).then_some(self.ifd)
    }

    /// The IFD it is about when that IFD could not be read, by the index it
    /// would have had in [`Tiff::ifds`](crate::Tiff::ifds): one past the last
    /// listed, so not an index of that list. Its action is
    /// [`Action::ChainEnded`], and the IFD is the one
    /// [`GeoTiffArrays`](crate::GeoTiffArrays) leaves out as `IFD <n>`.
    ///
    /// `None` for every other problem, whose IFD [`ifd`](Self::ifd) gives.
    /// That includes a chain that ends at a fault of the offset, or at the cap
    /// on IFDs: it too leaves out the IFD at index `ifds().len()`, which
    /// [`GeoTiffArrays`](crate::GeoTiffArrays) names, but the problem is in
    /// the IFD holding the offset, so this is `None` for it.
    #[must_use]
    pub fn unreadable_ifd(&self) -> Option<usize> {
        self.unreadable.then_some(self.ifd)
    }

    /// Where it is, in the terms an error gives a place: the IFD's index as
    /// the message ([`ifd`](Self::ifd), or
    /// [`unreadable_ifd`](Self::unreadable_ifd) for an IFD that could not be
    /// read), and the byte the IFD starts at, or the byte its
    /// entry or next-IFD offset starts at when it is about one of them. See
    /// [`FieldglassError::location`](fieldglass_core::FieldglassError::location)
    /// and the [crate docs](crate#where-an-error-is).
    #[must_use]
    pub fn location(&self) -> FieldglassErrorLocation {
        let at = self.field.map_or(self.offset, |(at, _)| at);
        crate::parse::ifd_location(self.ifd, at)
    }

    /// How many bytes from [`location`](Self::location)'s offset it covers:
    /// the entry's 12 bytes (20 in BigTIFF) when it is about one entry, or the
    /// next-IFD offset's 4 (8) when it is about that.
    #[must_use]
    pub fn byte_length(&self) -> Option<u64> {
        self.field.map(|(_, len)| u64::from(len))
    }

    /// The tag it concerns, if it concerns one.
    #[must_use]
    pub fn tag(&self) -> Option<u16> {
        self.tag
    }

    /// What the reader did instead of refusing the file.
    #[must_use]
    pub fn action(&self) -> Action {
        self.action
    }

    /// What was wrong, in words.
    #[must_use]
    pub fn message(&self) -> &str {
        &self.message
    }

    /// The rule the file broke: the one the check that found this enforces
    /// (ADR-0022). Every rule is in [`RULES`].
    #[must_use]
    pub fn rule(&self) -> &'static Rule {
        self.rule
    }

    /// The value the file has, when the check knows it.
    #[must_use]
    pub fn found(&self) -> Option<&str> {
        self.values.as_ref().and_then(|v| v.found.as_deref())
    }

    /// The value read in its place, when the check knows it.
    #[must_use]
    pub fn used(&self) -> Option<&str> {
        self.values.as_ref().and_then(|v| v.used.as_deref())
    }

    /// The problem as a reader-neutral [`Finding`] (ADR-0022): its rule,
    /// [`Action::reader_action`], location and byte length, the tag as its
    /// object, and the values found and used.
    #[must_use]
    pub fn finding(&self) -> Finding {
        let mut finding = Finding::new(
            self.rule,
            self.action.reader_action(),
            self.location(),
            self.message.clone(),
        );
        if let Some(len) = self.byte_length() {
            finding = finding.with_byte_length(len);
        }
        if let Some(tag) = self.tag {
            finding = finding.with_object(format!("tag {tag}"));
        }
        if let Some(found) = self.found() {
            finding = finding.with_found(found);
        }
        if let Some(used) = self.used() {
            finding = finding.with_used(used);
        }
        finding
    }
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.names_ifd {
            f.write_str(&self.message)
        } else {
            write!(f, "IFD {}: {}", self.ifd, self.message)
        }
    }
}

/// The problems a reader keeps: at most
/// [`FINDINGS_PER_RULE`](fieldglass_core::FINDINGS_PER_RULE) of each rule's
/// refusals and as many of its other problems, in the order found, and a
/// count of the rest. The problem that ended the chain is always kept. A
/// problem past the cap is counted and never built, so a crafted file of a
/// million faults costs what the cap allows, not a record per fault.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct Kept {
    pub(crate) problems: Vec<Problem>,
    /// How many of each rule's problems are in `problems`, by the rule's
    /// address and whether a refusal, which is capped apart.
    held: Vec<(&'static Rule, bool, usize)>,
    /// Problems found and not kept, by the rule's address and the action.
    dropped: Vec<(&'static Rule, Action, u64)>,
}

impl Kept {
    /// Keep the problem `build` makes, if `rule` has room for one the reader
    /// meets with `action`; count it if not. The problem that ended the chain
    /// is kept whether or not there is room, and the one it replaces is
    /// counted instead, under its own action.
    pub(crate) fn offer(
        &mut self,
        rule: &'static Rule,
        action: Action,
        build: impl FnOnce() -> Problem,
    ) {
        let refusal = is_refusal(action);
        let i = match self
            .held
            .iter()
            .position(|(r, f, _)| std::ptr::eq(*r, rule) && *f == refusal)
        {
            Some(i) => i,
            None => {
                self.held.push((rule, refusal, 0));
                self.held.len() - 1
            }
        };
        if self.held[i].2 < fieldglass_core::FINDINGS_PER_RULE {
            self.held[i].2 += 1;
        } else if action != Action::ChainEnded {
            self.count_dropped(rule, action);
            return;
        } else if let Some(at) = self
            .problems
            .iter()
            .rposition(|p| std::ptr::eq(p.rule, rule) && is_refusal(p.action) == refusal)
        {
            // Once a file at most, and a host must hear of it: it takes the
            // place of the last one kept of its rule and kind.
            let replaced = self.problems.remove(at);
            self.count_dropped(rule, replaced.action);
        }
        self.problems.push(build());
    }

    fn count_dropped(&mut self, rule: &'static Rule, action: Action) {
        match self
            .dropped
            .iter_mut()
            .find(|(r, a, _)| std::ptr::eq(*r, rule) && *a == action)
        {
            Some((.., n)) => *n += 1,
            None => self.dropped.push((rule, action, 1)),
        }
    }

    /// How many problems of `rule` were found and not kept.
    pub(crate) fn dropped(&self, rule: &Rule) -> u64 {
        self.dropped_by_action(rule).map(|(_, n)| n).sum()
    }

    /// How many problems of `rule` were found and not kept, for each action
    /// that has any.
    pub(crate) fn dropped_by_action<'a>(
        &'a self,
        rule: &'a Rule,
    ) -> impl Iterator<Item = (Action, u64)> + 'a {
        self.dropped
            .iter()
            .filter(move |(r, ..)| std::ptr::eq(*r, rule))
            .map(|&(_, action, n)| (action, n))
    }
}

/// Whether the reader meeting a problem with `action` refused the file,
/// which the cap counts apart.
fn is_refusal(action: Action) -> bool {
    action.reader_action() == ReaderAction::Refused
}

/// What the reader did about a [`Problem`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Action {
    /// The tag's value could not be read: it runs past the end of the file,
    /// or has a type that can't hold what the tag means. Or it does not
    /// apply: a `Predictor` under a compression libtiff runs no predictor
    /// with, such as an uncompressed or PackBits image. Or the entry is a
    /// second one for a tag the IFD already has. The entry is still in
    /// [`Ifd::entries`](crate::Ifd::entries); the field that reads the tag
    /// says what it would without the tag (`None`, or 1 for the predictor),
    /// or what the tag's first entry says. GDAL ignores the tag too.
    ///
    /// Or `GDAL_NODATA` names a value its integer band can't hold.
    /// [`Ifd::nodata`](crate::Ifd::nodata) is then `None` and no cell is
    /// masked by it, as in GDAL, though
    /// [`Ifd::gdal_nodata`](crate::Ifd::gdal_nodata) still gives the text
    /// and an unwritten block still reads as that value cast to the type.
    ///
    /// Or a `GDAL_METADATA` scale, offset, units or description item names
    /// no band of the image in its `sample` (`99`, `-2`, or text GDAL reads
    /// as one, such as `-1.5`, the dataset's), or a `sample` past a C `int`.
    /// The item sets nothing, as in GDAL, except that GDAL wraps a `sample`
    /// past a C `int` to the low 32 bits.
    TagIgnored,
    /// A next-IFD offset leads to nothing this reader can read: no IFD, an
    /// IFD that can't be read, one already read (a loop), or one past this
    /// release's limit of 65,536 a chain may hold. The chain ends at the IFD
    /// holding the offset and every IFD up to it is kept. GDAL stops at the
    /// same place, except at the cap: libtiff's limit on IFDs is higher, so
    /// GDAL reads on past 65,536.
    ///
    /// Where the problem is placed follows the rule it cites:
    ///
    /// - at the offset, in the last IFD listed ([`Problem::ifd`]), when the
    ///   offset is at fault: the place it names starts inside the header or
    ///   past the end of the file, has no room for an entry count, holds a
    ///   count of 0 entries, or a count whose entries and next-IFD offset run
    ///   past the end of the file (`tiff.ifd.chain`, since what is there is
    ///   no IFD); it leads back to an IFD already read (`tiff.ifd.chain`); or
    ///   it is past the cap (`fieldglass.tiff.ifd-limit`);
    /// - at the IFD it leads to, which is not listed
    ///   ([`Problem::unreadable_ifd`]), when that IFD is one the file holds but
    ///   can't be read: a field it needs is wrong (`tiff.ifd.required-fields`,
    ///   `tiff.ifd.entry-value`, `tiff.ifd.byte-counts`), or its entry count
    ///   is over the 65,535 this reader reads and the file holds them
    ///   (`fieldglass.tiff.entry-limit`).
    ChainEnded,
    /// The IFD has one strip or tile per plane and no byte counts for them,
    /// or one strip whose stored count libtiff judges wrong (0; or,
    /// uncompressed, past the end of the file or short of the image's rows).
    /// The counts were computed as libtiff computes them. For an
    /// uncompressed image that is exact. For a compressed one it is an upper
    /// bound: the space the file has after its header and this IFD, split
    /// between the planes and cut at the end of the file.
    ByteCountsComputed,
    /// The tag's value has a fault GDAL reads past, and it was read as GDAL
    /// reads it. In `GDAL_METADATA`: an end tag whose name differs from its
    /// start tag's only in case, an attribute value with no quotes, or text
    /// outside the root element (skipped); also a scale or an offset GDAL
    /// reads as other than it states, such as `abc` (read as 0) or `1,000`
    /// (read as 1); and an item whose `sample` is not wholly the band it
    /// states, such as `x` (band 0) or `1.9` (band 1), which is given to the
    /// band GDAL reads. In `GDAL_NODATA` on an integer
    /// band: a value with a fraction, which masks both the value rounded and
    /// the value truncated. In `GDAL_NODATA` on any band: a text GDAL reads
    /// as other than it states, such as `abc` (read as 0), `-1` on an
    /// unsigned 64-bit band (the largest value) or `1e40` on a 32-bit float
    /// band (infinity); the value GDAL reads is masked. In `BitsPerSample` or `SampleFormat`: a count
    /// other than 1 or `SamplesPerPixel`, repaired: the values past the last
    /// sample are ignored, and a short list whose values agree gives the rest
    /// its value.
    TagRepaired,
    /// The IFD's entries are not in ascending order by tag, or its GeoKeys
    /// are not in ascending order by key. They are read as written, as
    /// libtiff and libgeotiff read them.
    ReadAsWritten,
}

impl Action {
    /// What the reader did, in the terms every reader's [`Finding`] uses.
    #[must_use]
    pub fn reader_action(self) -> ReaderAction {
        match self {
            Self::TagIgnored | Self::ChainEnded => ReaderAction::Ignored,
            Self::ByteCountsComputed | Self::TagRepaired => ReaderAction::Repaired,
            Self::ReadAsWritten => ReaderAction::ReadAsWritten,
        }
    }
}

/// Every rule a [`Problem`] can cite, each once.
pub static RULES: &[&Rule] = &[
    &ENTRY_VALUE,
    &TAG_ORDER,
    &DUPLICATE_TAG,
    &IFD_CHAIN,
    &REQUIRED_FIELDS,
    &IFD_LIMIT,
    &ENTRY_LIMIT,
    &BYTE_COUNTS,
    &PREDICTOR,
    &COLOR_MAP,
    &FILL_ORDER,
    &GDAL_METADATA,
    &GDAL_NODATA,
    &GEOKEY_ORDER,
];

/// The edition of TIFF every TIFF rule cites.
const TIFF_6: &str = "TIFF Revision 6.0, Final, June 3, 1992";

/// The edition of GDAL whose GeoTIFF driver this crate reads GDAL's own tags
/// as, and is checked against.
const GDAL: &str = "GDAL 3.12";

/// The edition of GeoTIFF the GeoTIFF rules cite.
const GEOTIFF: &str = "OGC GeoTIFF Standard 1.1 (19-008r4)";

/// TIFF 6.0, Section 2, where an IFD entry is defined and its sort order
/// set (page 15).
const TIFF_ENTRY: Reference = Reference::new(
    "TIFF 6.0 Section 2, IFD Entry and its Types",
    TIFF_6,
    "https://download.osgeo.org/libtiff/doc/TIFF6.pdf#page=15",
);

/// TIFF 6.0, Section 2, Image File Directory (page 14).
const TIFF_IFD: Reference = Reference::new(
    "TIFF 6.0 Section 2, Image File Directory",
    TIFF_6,
    "https://download.osgeo.org/libtiff/doc/TIFF6.pdf#page=14",
);

/// OGC GeoTIFF 1.1, requirements class TIFF, which holds requirements 1.5
/// (tags sorted) and 1.6 (GeoKeys sorted).
const GEOTIFF_TIFF_CLASS: &str =
    "https://docs.ogc.org/is/19-008r4/19-008r4.html#_requirements_class_tiff";

/// An entry whose value can't be read: past the end of the file, or of a
/// type that can't hold what its tag means. [`Action::TagIgnored`] where the
/// image can be read without it, else the refusal of the first IFD or
/// [`Action::ChainEnded`] at a later one.
pub(crate) static ENTRY_VALUE: Rule = Rule::new(
    "tiff.ifd.entry-value",
    "An IFD entry's value lies inside the file and has a type that can hold \
     what its tag means",
    &[TIFF_ENTRY],
);

/// Entries out of ascending order by tag.
pub(crate) static TAG_ORDER: Rule = Rule::new(
    "tiff.ifd.tag-order",
    "An IFD's entries are sorted in ascending order by tag",
    &[
        TIFF_ENTRY,
        Reference::new(
            "GeoTIFF 1.1 Requirement 1.5, TagSort",
            GEOTIFF,
            GEOTIFF_TIFF_CLASS,
        ),
    ],
);

/// A tag with more than one entry in an IFD.
pub(crate) static DUPLICATE_TAG: Rule = Rule::new(
    "tiff.ifd.duplicate-tag",
    "An IFD holds one entry for a tag (inferred: TIFF defines each tag's \
     value once and sorts entries by tag)",
    &[TIFF_ENTRY],
);

/// [`Action::ChainEnded`] at an offset that leads to no IFD or to one already
/// read, and the refusal of a file whose first-IFD offset leads to none
/// (#2376): the same fault, which at the first IFD leaves no image to read.
pub(crate) static IFD_CHAIN: Rule = Rule::new(
    "tiff.ifd.chain",
    "The header's first-IFD offset is the offset of an IFD, each IFD's \
     next-IFD offset is 0 or the offset of another IFD, and the chain never \
     returns to an IFD it has passed",
    &[
        Reference::new(
            "TIFF 6.0 Section 2, Image File Header",
            TIFF_6,
            "https://download.osgeo.org/libtiff/doc/TIFF6.pdf#page=13",
        ),
        TIFF_IFD,
    ],
);

/// A tag an image needs that is missing, a tag read that holds the wrong number
/// of values or a value out of range, or a block outside the file.
/// [`Action::TagIgnored`] where the image can be read without the tag,
/// [`Action::TagRepaired`] for a `BitsPerSample` or `SampleFormat` count
/// that is neither 1 nor one per sample (#2470), else the refusal of the
/// first IFD or [`Action::ChainEnded`] at a later one (#2391).
pub(crate) static REQUIRED_FIELDS: Rule = Rule::new(
    "tiff.ifd.required-fields",
    "An IFD holds every tag its image needs, each tag it reads has the number \
     of values TIFF sets and a value in range, and its strips or tiles lie \
     inside the file",
    &[
        Reference::new(
            "TIFF 6.0 Section 7, Notes on Required Fields",
            TIFF_6,
            "https://download.osgeo.org/libtiff/doc/TIFF6.pdf#page=27",
        ),
        Reference::new(
            "TIFF 6.0 Section 8, Baseline Field Reference Guide",
            TIFF_6,
            "https://download.osgeo.org/libtiff/doc/TIFF6.pdf#page=28",
        ),
        Reference::new(
            "TIFF 6.0 Section 15, Tiled Images",
            TIFF_6,
            "https://download.osgeo.org/libtiff/doc/TIFF6.pdf#page=67",
        ),
    ],
);

/// [`Action::ChainEnded`] at this reader's cap on IFDs. TIFF sets no limit,
/// so the file broke no rule of TIFF's; the reference is where TIFF says a
/// chain goes on until an offset of 0.
pub(crate) static IFD_LIMIT: Rule = Rule::new(
    "fieldglass.tiff.ifd-limit",
    "Reader limit, not a TIFF rule: this reader reads at most 65,536 IFDs of \
     one chain, where TIFF sets no limit",
    &[TIFF_IFD],
);

/// This reader's cap on the entries of one IFD, on a file that does hold them:
/// refused at the first IFD, and [`Action::ChainEnded`] at a later one. Only a
/// BigTIFF count can pass it.
pub(crate) static ENTRY_LIMIT: Rule = Rule::new(
    "fieldglass.tiff.entry-limit",
    "Reader limit, not a TIFF rule: this reader reads at most 65,535 entries of \
     one IFD, where BigTIFF sets no limit",
    &[Reference::new(
        "BigTIFF Design, the 8-byte entry count",
        "BigTIFF Design, LibTIFF 4.7.2 documentation",
        "https://libtiff.gitlab.io/libtiff/specification/bigtiff.html",
    )],
);

/// [`Action::ByteCountsComputed`], and where no count can be computed, the
/// refusal of the first IFD or [`Action::ChainEnded`] at a later one.
pub(crate) static BYTE_COUNTS: Rule = Rule::new(
    "tiff.ifd.byte-counts",
    "Every strip or tile has a stored byte count that covers its data",
    &[
        Reference::new(
            "TIFF 6.0 Section 8, StripByteCounts",
            TIFF_6,
            "https://download.osgeo.org/libtiff/doc/TIFF6.pdf#page=40",
        ),
        Reference::new(
            "TIFF 6.0 Section 15, TileByteCounts",
            TIFF_6,
            "https://download.osgeo.org/libtiff/doc/TIFF6.pdf#page=68",
        ),
    ],
);

/// A predictor on blocks no predictor applies to.
pub(crate) static PREDICTOR: Rule = Rule::new(
    "tiff.predictor",
    "Predictor is 1 unless the blocks are compressed with a scheme it applies to",
    &[Reference::new(
        "TIFF 6.0 Section 14, Predictor",
        TIFF_6,
        "https://download.osgeo.org/libtiff/doc/TIFF6.pdf#page=64",
    )],
);

/// A `ColorMap` libtiff does not read.
pub(crate) static COLOR_MAP: Rule = Rule::new(
    "tiff.colormap",
    "ColorMap holds 3 * 2**BitsPerSample unsigned 16-bit values",
    &[Reference::new(
        "TIFF 6.0 Section 5, ColorMap",
        TIFF_6,
        "https://download.osgeo.org/libtiff/doc/TIFF6.pdf#page=23",
    )],
);

/// A `FillOrder` TIFF does not define.
pub(crate) static FILL_ORDER: Rule = Rule::new(
    "tiff.fill-order",
    "FillOrder is 1 or 2",
    &[Reference::new(
        "TIFF 6.0 Section 8, FillOrder",
        TIFF_6,
        "https://download.osgeo.org/libtiff/doc/TIFF6.pdf#page=32",
    )],
);

/// GDAL's metadata tag, read as GDAL reads it.
pub(crate) static GDAL_METADATA: Rule = Rule::new(
    "gdal.tiff.metadata",
    "GDAL_METADATA (tag 42112) holds the well-formed XML GDAL's GeoTIFF \
     driver writes",
    &[Reference::new(
        "GDAL GeoTIFF driver, Metadata",
        GDAL,
        "https://gdal.org/en/release-3.12/drivers/raster/gtiff.html#metadata",
    )],
);

/// GDAL's no-data tag, read as GDAL reads it.
pub(crate) static GDAL_NODATA: Rule = Rule::new(
    "gdal.tiff.nodata",
    "GDAL_NODATA (tag 42113): the band's no-data value, as GDAL's GeoTIFF \
     driver documents it",
    &[Reference::new(
        "GDAL GeoTIFF driver, Nodata value",
        GDAL,
        "https://gdal.org/en/release-3.12/drivers/raster/gtiff.html#nodata-value",
    )],
);

/// GeoKeys out of ascending order by key.
pub(crate) static GEOKEY_ORDER: Rule = Rule::new(
    "geotiff.geokey.order",
    "The GeoKey directory's keys are sorted in ascending order by key",
    &[Reference::new(
        "GeoTIFF 1.1 Requirement 1.6, GeoKeySort",
        GEOTIFF,
        GEOTIFF_TIFF_CLASS,
    )],
);

#[cfg(test)]
mod tests {
    use super::*;

    /// Every action maps to a reader action; inside this crate the match is
    /// exhaustive, so a new action fails to compile until it is mapped.
    #[test]
    fn every_action_has_a_reader_action() {
        let all = [
            Action::TagIgnored,
            Action::ChainEnded,
            Action::ByteCountsComputed,
            Action::TagRepaired,
            Action::ReadAsWritten,
        ];
        let mapped: Vec<ReaderAction> = all.iter().map(|a| a.reader_action()).collect();
        assert_eq!(
            mapped,
            [
                ReaderAction::Ignored,
                ReaderAction::Ignored,
                ReaderAction::Repaired,
                ReaderAction::Repaired,
                ReaderAction::ReadAsWritten,
            ]
        );
    }

    /// Each rule is listed once, and cites at least one reference.
    #[test]
    fn every_listed_rule_is_listed_once_and_cites_a_reference() {
        let mut ids: Vec<&str> = RULES.iter().map(|r| r.id()).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), RULES.len(), "an id is listed twice");
        for rule in RULES {
            assert!(!rule.references().is_empty(), "{}", rule.id());
        }
    }
}

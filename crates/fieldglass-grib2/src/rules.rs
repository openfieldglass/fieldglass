//! The rules of GRIB2 this reader checks, each declared once beside the
//! checks that enforce it, and the findings it reports (ADR-0022, #2004).
//!
//! A refusal names its rule with [`FieldglassError::citing`], so the error a
//! normal open returns and the `fatal` finding [`Grib2Reader::validate`]
//! reports are one check seen two ways. A repair or an oddity the reader reads
//! past is pushed here, on the normal path, as a [`Finding`] naming its rule.
//!
//! Every rule cites the WMO Manual on Codes (WMO-No. 306, Volume I.2, FM 92
//! GRIB edition 2), by regulation, note or section octets, and where it
//! enforces a code table, that table in the WMO GRIB2 tables release this
//! build knows (version 37, [`Tables::KNOWN_VERSION`]).
//!
//! [`Grib2Reader::validate`]: crate::Grib2Reader::validate
//! [`Tables::KNOWN_VERSION`]: crate::code_table::Tables::KNOWN_VERSION

use std::collections::HashSet;

use fieldglass_core::{
    FINDINGS_PER_RULE, FieldglassError, FieldglassErrorLocation, Finding, Reference, Rule,
};

/// The edition of the Manual on Codes the regulations are cited from.
const MANUAL: &str = "WMO-No. 306, Manual on Codes, Volume I.2, 2025 edition";
/// The WMO e-Library's record of that edition, which serves it as a PDF. The
/// library has no anchor into the document, so each label names the
/// regulation or section.
const MANUAL_URL: &str = "https://library.wmo.int/idurl/4/35625";
/// The edition of the code tables cited.
const TABLES: &str = "WMO GRIB2 code and flag tables, version 37";

/// A regulation or part of FM 92 in [`MANUAL`].
const fn manual(label: &'static str) -> Reference {
    Reference::new(label, MANUAL, MANUAL_URL)
}

const REG_92_1_2: Reference = manual(
    "FM 92 GRIB edition 2, regulation 92.1.2: a message begins with GRIB and ends with 7777",
);
const REG_92_2: Reference = manual(
    "FM 92 GRIB edition 2, regulations 92.2.1 and 92.2.3: Section 0 is 16 octets and states \
     the edition and the length of the whole message",
);
const REG_92_3_1: Reference = manual(
    "FM 92 GRIB edition 2, regulations 92.3.1 and 92.3.2, applied to every section by 92.4.1 \
     to 92.9.1: a section begins with its length in octets and its number",
);
const REG_92_10_1: Reference =
    manual("FM 92 GRIB edition 2, regulation 92.10.1: Section 8 is the four octets 7777");
const NOTE_3: Reference =
    manual("FM 92 GRIB edition 2, code form, Note 3: the sections of a message and their order");
const NOTE_4: Reference = manual(
    "FM 92 GRIB edition 2, code form, Note 4: sequences of sections 2 to 7, 3 to 7 or 4 to 7 \
     may repeat, each section present and in order",
);
const REG_92_9_3: Reference = manual(
    "FM 92 GRIB edition 2, regulation 92.9.3: the data are packed by the method Section 5 \
     identifies",
);
const REG_92_1_4: Reference =
    manual("FM 92 GRIB edition 2, regulation 92.1.4: all bits set to 1 code a value as missing");
const SECTION_3_COUNT: Reference =
    manual("FM 92 GRIB edition 2, Section 3, octets 7-10: number of data points");
const SECTION_3_LIST: Reference =
    manual("FM 92 GRIB edition 2, Section 3, octets 11-12: the optional list of numbers of points");
const SECTION_5_COUNT: Reference = manual(
    "FM 92 GRIB edition 2, Section 5, octets 6-9: number of data points where one or more \
     values are specified in Section 7",
);
const TEMPLATE_5_1_MATRIX: Reference = manual(
    "FM 92 GRIB edition 2, Data Representation Template 5.1, octets 27-30: NR and NC, the \
     dimensions of the matrix of values at each grid point",
);
const TEMPLATE_3_50_TRUNCATION: Reference = manual(
    "FM 92 GRIB edition 2, Grid Definition Template 3.50, octets 15-26: J, K and M, the \
     pentagonal resolution parameters of a spherical-harmonic field",
);
const TEMPLATE_3_61_TRUNCATION: Reference = manual(
    "FM 92 GRIB edition 2, Grid Definition Templates 3.61 to 3.63, octets 16-23: N and M, the \
     bi-Fourier resolution parameters",
);
const SECTION_6: Reference =
    manual("FM 92 GRIB edition 2, Section 6, octets 7 onward: the bit map, one bit per data point");

/// A WMO GRIB2 code or flag table in version 37.
macro_rules! code_table {
    ($label:literal, $file:literal) => {
        Reference::new(
            $label,
            TABLES,
            concat!("https://github.com/wmo-im/GRIB2/blob/v37/", $file),
        )
    };
}

const TABLE_3_1: Reference = code_table!(
    "Code Table 3.1, grid definition template number",
    "GRIB2_CodeFlag_3_1_CodeTable_en.csv"
);
const TABLE_3_11: Reference = code_table!(
    "Code Table 3.11, interpretation of list of numbers at end of section 3",
    "GRIB2_CodeFlag_3_11_CodeTable_en.csv"
);
const TABLE_4_0: Reference = code_table!(
    "Code Table 4.0, product definition template number",
    "GRIB2_CodeFlag_4_0_CodeTable_en.csv"
);
const TABLE_5_0: Reference = code_table!(
    "Code Table 5.0, data representation template number",
    "GRIB2_CodeFlag_5_0_CodeTable_en.csv"
);
const TABLE_6_0: Reference = code_table!(
    "Code Table 6.0, bit map indicator",
    "GRIB2_CodeFlag_6_0_CodeTable_en.csv"
);
const TABLES_V37: Reference = Reference::new(
    "WMO GRIB2 code and flag tables (Code Tables 3.8, 3.11, 3.12, 3.25, 5.4, 5.5, 5.6, 5.7 \
     and 5.25, Flag Table 3.13)",
    TABLES,
    "https://github.com/wmo-im/GRIB2/tree/v37",
);

/// Bytes the scan steps over that are not part of an edition-2 message.
pub(crate) static OUTSIDE_MESSAGE: Rule = Rule::new(
    "fieldglass.grib2.outside-message",
    "Reader limit, not a GRIB2 rule: bytes outside an edition-2 message, such as a bulletin \
     header, padding or a message of another edition, are not read",
    &[REG_92_1_2],
);

/// §0's total length: at least §0, §1's header and §8, and within the file.
pub(crate) static MESSAGE_LENGTH: Rule = Rule::new(
    "grib2.message.length",
    "Section 0 states the length of the whole message, at least 25 octets (its own 16, \
     Section 1's 5-octet header and Section 8's 4), and the message ends within the file",
    &[REG_92_2],
);

/// §0's edition octet.
pub(crate) static MESSAGE_EDITION: Rule = Rule::new(
    "grib2.message.edition",
    "Section 0 octet 8 states GRIB edition 2",
    &[REG_92_2],
);

/// The `7777` that ends a message where its length says.
pub(crate) static END_MARKER: Rule = Rule::new(
    "grib2.message.end-marker",
    "A message ends with the four octets 7777, where Section 0's length says it ends",
    &[REG_92_10_1, REG_92_1_2],
);

/// A section's declared length: its header and what its template needs, and
/// no further than the message.
pub(crate) static SECTION_LENGTH: Rule = Rule::new(
    "grib2.section.length",
    "Each section states its length in its first four octets: at least its 5-octet header \
     and the octets its template defines, and no further than the message, Section 7 ending \
     where Section 8 begins",
    &[REG_92_3_1],
);

/// The sections of a message's first field, in order.
pub(crate) static SECTION_ORDER: Rule = Rule::new(
    "grib2.section.order",
    "The sections follow Section 0 in the order 1, 2 (optional), 3, 4, 5, 6, 7, then 8",
    &[NOTE_3],
);

/// A repeated field (#1840).
pub(crate) static SECTION_REPEAT: Rule = Rule::new(
    "grib2.section.repeat",
    "A repeat within a message is sections 2 to 7, 3 to 7 or 4 to 7, every section of it \
     present and in order",
    &[NOTE_4],
);

/// A template number that its code table reserves or codes missing.
pub(crate) static TEMPLATE_NUMBER: Rule = Rule::new(
    "grib2.template.number",
    "The template number of Section 3, 4 or 5 is one Code Table 3.1, 4.0 or 5.0 defines, or \
     one in its range for local use, in the tables version Section 1 states",
    &[TABLE_3_1, TABLE_4_0, TABLE_5_0],
);

/// A coded value its code table reserves, or codes missing where the decode
/// needs it.
pub(crate) static CODE_TABLE: Rule = Rule::new(
    "grib2.code-table.value",
    "A coded value other than a template number, where the decode needs it, is one its code \
     table defines: neither reserved in the tables version Section 1 states nor coded missing",
    &[TABLES_V37, REG_92_1_4],
);

/// §1 to §6, for a refusal no more specific rule names: a template value,
/// a count or size that describes no grid, say. A refusal that a rule of its
/// own comes to cover moves to that rule, and this one keeps meaning "no
/// specific rule". Every §6 check names its own today.
pub(crate) static SECTION_OTHER: Rule = Rule::new(
    "grib2.section.other",
    "Any other check of Sections 1 to 6, one no more specific rule names: each value a \
     section states is one its template allows",
    &[TABLE_3_1, TABLE_4_0, TABLE_5_0, TABLE_6_0],
);

/// §3's point count against the grid its template defines.
pub(crate) static POINT_COUNT: Rule = Rule::new(
    "grib2.grid.point-count",
    "Section 3's number of data points equals the points its template defines: Ni x Nj, or \
     12 x Nside^2 for HEALPix",
    &[SECTION_3_COUNT, TABLE_3_1],
);

/// A reduced grid's `PL` list against §3's point count.
pub(crate) static PL_SUM: Rule = Rule::new(
    "grib2.grid.pl-sum",
    "On a reduced grid, the numbers of points in the list at the end of Section 3 add up to \
     its number of data points",
    &[SECTION_3_COUNT, SECTION_3_LIST, TABLE_3_11],
);

/// A grid larger than the reader decodes.
pub(crate) static POINT_LIMIT: Rule = Rule::new(
    "fieldglass.grib2.point-limit",
    "Reader limit, not a GRIB2 rule: this reader decodes a grid of at most 67,108,864 \
     points, where GRIB2 states a count in four octets",
    &[SECTION_3_COUNT],
);

/// A matrix of values of more cells than the reader decodes (#2572).
pub(crate) static MATRIX_CELL_LIMIT: Rule = Rule::new(
    "fieldglass.grib2.matrix-cell-limit",
    "Reader limit, not a GRIB2 rule: this reader decodes a matrix-of-values field of at most \
     67,108,864 cells, a cell for each of the NR x NC values at every data point, where GRIB2 \
     states the point count in four octets and NR and NC in two each",
    &[SECTION_3_COUNT, TEMPLATE_5_1_MATRIX],
);

/// A spherical-harmonic truncation finer than the reader decodes (#2607).
pub(crate) static TRUNCATION_LIMIT: Rule = Rule::new(
    "fieldglass.grib2.truncation-limit",
    "Reader limit, not a GRIB2 rule: this reader decodes a spherical-harmonic field of \
     truncation at most T8192, whose (T+1)(T+2) are 67,133,442 coefficient values, where \
     GRIB2 states J, K and M in four octets each",
    &[TEMPLATE_3_50_TRUNCATION],
);

/// A bi-Fourier truncation of more coefficients than the reader decodes
/// (#2607).
pub(crate) static BIFOURIER_LIMIT: Rule = Rule::new(
    "fieldglass.grib2.bifourier-limit",
    "Reader limit, not a GRIB2 rule: this reader decodes a bi-Fourier field whose truncation \
     rectangle, four coefficients for each (i, j) with i up to N and j up to M, holds at most \
     67,133,442 coefficients, where GRIB2 states N and M in four octets each",
    &[TEMPLATE_3_61_TRUNCATION],
);

/// More values than one validation decodes (#2267).
pub(crate) static VALIDATION_BUDGET: Rule = Rule::new(
    "fieldglass.grib2.validation-budget",
    "Reader limit, not a GRIB2 rule: one validation decodes the values of a file's fields up \
     to a total of 64 points for each byte of the file, and at least 67,108,864 points, where \
     GRIB2 limits neither the number of fields nor their points. A validation that gives this \
     finding did not check every field's values, so it is incomplete",
    &[REG_92_2, SECTION_3_COUNT],
);

/// A bit map that is not one bit per point.
pub(crate) static BITMAP_LENGTH: Rule = Rule::new(
    "grib2.bitmap.length",
    "Section 6's bit map holds one bit for each data point of Section 3",
    &[SECTION_6, TABLE_6_0],
);

/// Indicator 254 with no earlier bit map to apply.
pub(crate) static BITMAP_PREVIOUS: Rule = Rule::new(
    "grib2.bitmap.previous",
    "Bit-map indicator 254 applies a bit map defined earlier in the same message, for a grid \
     of as many points",
    &[TABLE_6_0, NOTE_4],
);

/// §7 holds as many packed values as the points it must carry.
pub(crate) static DATA_VALUES: Rule = Rule::new(
    "grib2.data.values",
    "Section 7's packed data decode to a value for every point the bit map sets, or for \
     every point when no bit map applies",
    &[REG_92_9_3, SECTION_5_COUNT],
);

/// §7, for a refusal no more specific rule names: bytes that are not the
/// packing §5 names, say.
pub(crate) static DATA_OTHER: Rule = Rule::new(
    "grib2.data.other",
    "Any other check of Section 7, one no more specific rule names: the data are packed as \
     Section 5's template says",
    &[REG_92_9_3, TABLE_5_0],
);

/// §5's count of values against the points §7 carries.
pub(crate) static DATA_COUNT: Rule = Rule::new(
    "grib2.data.count",
    "Section 5 octets 6-9, its number of values, count the points Section 7 carries: those \
     the bit map sets, or every point of Section 3 when no bit map applies",
    &[SECTION_5_COUNT],
);

/// Every rule this crate's reader can cite, in id order.
pub static RULES: &[&Rule] = &[
    &BIFOURIER_LIMIT,
    &MATRIX_CELL_LIMIT,
    &OUTSIDE_MESSAGE,
    &POINT_LIMIT,
    &TRUNCATION_LIMIT,
    &VALIDATION_BUDGET,
    &BITMAP_LENGTH,
    &BITMAP_PREVIOUS,
    &CODE_TABLE,
    &DATA_COUNT,
    &DATA_OTHER,
    &DATA_VALUES,
    &PL_SUM,
    &POINT_COUNT,
    &MESSAGE_EDITION,
    &END_MARKER,
    &MESSAGE_LENGTH,
    &SECTION_LENGTH,
    &SECTION_ORDER,
    &SECTION_OTHER,
    &SECTION_REPEAT,
    &TEMPLATE_NUMBER,
];

/// Which bytes a refusal of a rule is about, counted from the start of the
/// section its location names.
#[derive(Clone, Copy)]
enum Span {
    /// Octets `first..first + count` of the section, counted from 1 as WMO
    /// and `grib_dump -O` count them.
    Octets(u64, u64),
    /// The whole section, as long as its header says, cut at the file's end.
    Section,
}

/// The bytes a refusal of `rule` in section `section` covers.
///
/// Section 8 is the four octets `7777` and nothing else (regulation
/// 92.10.1), so a refusal placed there, a missing end marker or a repeat
/// that reaches it early, covers those four whatever its rule (#2268).
fn span_of(rule: &'static Rule, section: Option<u8>) -> Span {
    let is = |r: &'static Rule| std::ptr::eq(rule, r);
    if section == Some(8) {
        Span::Octets(1, 4)
    } else if is(&MESSAGE_LENGTH) {
        Span::Octets(9, 8)
    } else if is(&MESSAGE_EDITION) {
        Span::Octets(8, 1)
    } else if is(&SECTION_LENGTH) {
        Span::Octets(1, 4)
    } else if is(&SECTION_ORDER) || is(&SECTION_REPEAT) {
        Span::Octets(5, 1)
    } else if is(&POINT_COUNT) || is(&PL_SUM) {
        Span::Octets(7, 4)
    } else {
        Span::Section
    }
}

/// The rule a refusal raised in section `section` cites when its check
/// named none: the section's general rule, which says no more specific one
/// applies. Every check outside a section's parser names its own.
pub(crate) fn section_default(section: u8) -> &'static Rule {
    if section == 7 {
        &DATA_OTHER
    } else {
        &SECTION_OTHER
    }
}

/// `e`, located in section `number`, which starts at `offset`, citing the
/// section's default rule when its check named none and it is a refusal of
/// the file, and [`located`] at the first octet its rule's check is about.
pub(crate) fn in_section(e: FieldglassError, number: u8, offset: u64) -> FieldglassError {
    let e = if is_finding(&e) {
        e.citing(section_default(number))
    } else {
        e
    };
    located(e, FieldglassErrorLocation::section(number, offset))
}

/// `place`, a section's location at its first byte, moved to the first
/// octet a check of `rule` there is about: the bytes the `fatal` finding of
/// such a refusal covers start there (#2286). A check of the section as a
/// whole is about its first byte, so `place` stays as it is for such a rule.
pub(crate) fn at_octets(
    rule: &'static Rule,
    mut place: FieldglassErrorLocation,
) -> FieldglassErrorLocation {
    if let Some(at) = place.byte_offset {
        place.byte_offset = Some(at.saturating_add(first_octet(rule, place.section)));
    }
    place
}

/// `e` at `place`, [`at_octets`] for the rule `e` names. An error that names
/// no rule is placed at `place` as it is, and one that already knows its byte
/// offset keeps it, as [`FieldglassError::at`] keeps every field it knows.
pub(crate) fn located(e: FieldglassError, place: FieldglassErrorLocation) -> FieldglassError {
    let place = match e.rule() {
        Some(rule) => at_octets(rule, place),
        None => place,
    };
    e.at(place)
}

/// How many octets into section `section` the bytes a refusal of `rule`
/// covers start.
fn first_octet(rule: &'static Rule, section: Option<u8>) -> u64 {
    match span_of(rule, section) {
        Span::Octets(first, _) => first - 1,
        Span::Section => 0,
    }
}

/// The limits of this reader a field's size can meet, refused as unsupported,
/// that a validation still reports as their rule's finding, so that the field
/// it did not check is named: a grid past [`POINT_LIMIT`] (#2556), a matrix
/// of values past [`MATRIX_CELL_LIMIT`] (#2572), and a spectral field past
/// [`TRUNCATION_LIMIT`] or [`BIFOURIER_LIMIT`] (#2607).
static SIZE_LIMITS: [&Rule; 4] = [
    &POINT_LIMIT,
    &MATRIX_CELL_LIMIT,
    &TRUNCATION_LIMIT,
    &BIFOURIER_LIMIT,
];

/// Whether `e` says the file broke a rule, as opposed to a section this build
/// does not decode, a short transfer or a canceled call (ADR-0022 decision
/// 5), or is past one of the [`SIZE_LIMITS`].
pub(crate) fn is_finding(e: &FieldglassError) -> bool {
    matches!(
        e.kind(),
        FieldglassError::Parse(_) | FieldglassError::InvalidMagic { .. }
    ) || e
        .rule()
        .is_some_and(|r| SIZE_LIMITS.iter().any(|&limit| std::ptr::eq(r, limit)))
}

/// The `fatal` finding of a refusal `e`, its bytes found from `source`.
///
/// `e` names its rule, or a section whose default it takes; one that names
/// neither is a message-level check, which every one in this crate names, so
/// the fallback is the general section rule and never reached by a check
/// here.
///
/// A read of the source that fails while the bytes are found is the
/// source's error, returned as it is (#2482), not a finding without them.
pub(crate) fn refused<S: fieldglass_core::bytes::ByteSource + ?Sized>(
    e: &FieldglassError,
    source: &S,
) -> Result<Finding, FieldglassError> {
    let location = e.location().cloned().unwrap_or_default();
    let rule = e
        .rule()
        .unwrap_or_else(|| section_default(location.section.unwrap_or(0)));
    let message = e.finding_message();
    let length = match location.byte_offset {
        Some(at) => span(rule, location.section, at, source)?,
        None => None,
    };
    let mut place = location;
    let mut finding = match length {
        Some((start, len)) => {
            place.byte_offset = Some(start);
            Finding::new(rule, fieldglass_core::ReaderAction::Refused, place, message)
                .with_byte_length(len)
        }
        None => Finding::new(rule, fieldglass_core::ReaderAction::Refused, place, message),
    };
    if let Some(expected) = expected_of(rule) {
        finding = finding.with_expected(expected);
    }
    Ok(finding)
}

/// What a rule allows, for a refusal whose check states one value.
fn expected_of(rule: &'static Rule) -> Option<&'static str> {
    if std::ptr::eq(rule, &END_MARKER) {
        Some("7777")
    } else if std::ptr::eq(rule, &MESSAGE_EDITION) {
        Some("2")
    } else {
        None
    }
}

/// The first byte and length of what a refusal of `rule` in section
/// `section` covers, from `at`, the refusal's byte offset: the first of the
/// octets its check is about ([`located`]), which for a check of the
/// section as a whole is where the section starts. `None` when the
/// section's length is not in the file; a read of it the source fails is
/// the source's error.
fn span<S: fieldglass_core::bytes::ByteSource + ?Sized>(
    rule: &'static Rule,
    section: Option<u8>,
    at: u64,
    source: &S,
) -> Result<Option<(u64, u64)>, FieldglassError> {
    match span_of(rule, section) {
        Span::Octets(_, count) => Ok(Some((at, count))),
        Span::Section => {
            let head = match fieldglass_core::bytes::read_at(source, at, 4) {
                Ok(head) => head,
                Err(e) if e.is_source_failure() => return Err(e),
                Err(_) => return Ok(None),
            };
            let Some(declared) = head.get(..4).and_then(|h| <[u8; 4]>::try_from(h).ok()) else {
                return Ok(None);
            };
            let declared = u64::from(u32::from_be_bytes(declared));
            Ok(Some((at, declared.min(source.size().saturating_sub(at)))))
        }
    }
}

/// Findings a reader kept, at most [`FINDINGS_PER_RULE`] of a rule's
/// refusals and as many of its other findings, with the rest counted
/// (ADR-0022 decision 4). Capped apart, so a refusal is never lost behind the
/// repairs of its rule met before it.
#[derive(Debug, Default)]
pub(crate) struct FindingStore {
    kept: Vec<Finding>,
    /// Per rule and whether a refusal, how many it kept and how many more it
    /// found.
    counts: Vec<(&'static Rule, bool, usize, u64)>,
    /// The entries a decode-time check has already reported, by rule, so a
    /// field decoded twice is reported once.
    reported: HashSet<(usize, usize)>,
}

impl FindingStore {
    /// Record a finding of `rule` the reader read past, built by `build`
    /// only if it is kept.
    pub(crate) fn push(&mut self, rule: &'static Rule, build: impl FnOnce() -> Finding) {
        self.record(rule, false, build);
    }

    /// Record `finding`, a refusal or not by its action.
    pub(crate) fn keep(&mut self, finding: Finding) {
        let refusal = is_refusal(&finding);
        self.record(finding.rule(), refusal, || finding);
    }

    fn record(&mut self, rule: &'static Rule, refusal: bool, build: impl FnOnce() -> Finding) {
        let at = self
            .counts
            .iter()
            .position(|(r, f, ..)| std::ptr::eq(*r, rule) && *f == refusal);
        let entry = match at {
            Some(i) => &mut self.counts[i],
            None => {
                self.counts.push((rule, refusal, 0, 0));
                self.counts.last_mut().expect("just pushed")
            }
        };
        if entry.2 < FINDINGS_PER_RULE {
            entry.2 += 1;
            self.kept.push(build());
        } else {
            entry.3 += 1;
        }
    }

    /// Record a decode-time finding of `rule` about entry `entry` once,
    /// however often the entry is decoded.
    pub(crate) fn push_once(
        &mut self,
        rule: &'static Rule,
        entry: usize,
        build: impl FnOnce() -> Finding,
    ) {
        if self
            .reported
            .insert((std::ptr::from_ref(rule) as usize, entry))
        {
            self.push(rule, build);
        }
    }

    /// Take every finding of `other`, in its order, after this store's.
    pub(crate) fn extend(&mut self, other: Vec<Finding>) {
        for f in other {
            self.keep(f);
        }
    }

    /// The findings, in the order they were met, the last kept of each rule's
    /// refusals, and of its other findings, counting the rest of them in its
    /// `unlisted`.
    pub(crate) fn findings(&self) -> Vec<Finding> {
        let mut out = self.kept.clone();
        for (rule, refusal, _, more) in &self.counts {
            if *more == 0 {
                continue;
            }
            if let Some(last) = out
                .iter_mut()
                .rev()
                .find(|f| std::ptr::eq(f.rule(), *rule) && is_refusal(f) == *refusal)
            {
                let n = last.unlisted() + more;
                *last = last.clone().with_unlisted(n);
            }
        }
        out
    }
}

/// Whether `finding` is a refusal, which the cap counts apart.
fn is_refusal(finding: &Finding) -> bool {
    finding.action() == fieldglass_core::ReaderAction::Refused
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rules_are_listed_once_in_id_order() {
        let ids: Vec<&str> = RULES.iter().map(|r| r.id()).collect();
        let mut sorted = ids.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(ids, sorted);
        for r in RULES {
            assert!(!r.references().is_empty(), "{} cites nothing", r.id());
        }
    }

    #[test]
    fn a_store_keeps_the_cap_and_counts_the_rest() {
        let mut store = FindingStore::default();
        for i in 0..(FINDINGS_PER_RULE + 7) {
            store.keep(Finding::new(
                &SECTION_ORDER,
                fieldglass_core::ReaderAction::Refused,
                FieldglassErrorLocation::message(i),
                "x",
            ));
        }
        let found = store.findings();
        assert_eq!(found.len(), FINDINGS_PER_RULE);
        assert_eq!(found.last().map(Finding::unlisted), Some(7));
        assert_eq!(found[0].unlisted(), 0);
    }

    #[test]
    fn a_decode_time_finding_is_kept_once_per_entry() {
        let mut store = FindingStore::default();
        for _ in 0..3 {
            store.push_once(&DATA_COUNT, 4, || {
                Finding::new(
                    &DATA_COUNT,
                    fieldglass_core::ReaderAction::Repaired,
                    FieldglassErrorLocation::message(4),
                    "x",
                )
            });
        }
        assert_eq!(store.findings().len(), 1);
    }

    /// A refusal met after the cap's worth of repairs of its rule is kept,
    /// and the repairs past the cap are counted on the last repair kept.
    #[test]
    fn a_refusal_is_not_capped_away_by_repairs_of_its_rule() {
        let make = |action, i| {
            Finding::new(
                &CODE_TABLE,
                action,
                FieldglassErrorLocation::message(i),
                "x",
            )
        };
        let mut store = FindingStore::default();
        for i in 0..(FINDINGS_PER_RULE + 3) {
            store.push(&CODE_TABLE, || {
                make(fieldglass_core::ReaderAction::Repaired, i)
            });
        }
        store.keep(make(fieldglass_core::ReaderAction::Refused, 999));
        let found = store.findings();
        assert_eq!(found.len(), FINDINGS_PER_RULE + 1);
        let last = found.last().expect("the refusal");
        assert_eq!(last.action(), fieldglass_core::ReaderAction::Refused);
        assert_eq!(last.unlisted(), 0);
        assert_eq!(found[FINDINGS_PER_RULE - 1].unlisted(), 3);
    }
}

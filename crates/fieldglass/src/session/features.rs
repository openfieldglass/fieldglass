//! BUFR through `Session`: reports, and the features they describe (#1997,
//! ADR-0020).
//!
//! A BUFR file holds observations, not grids. Each message carries one or
//! more data subsets, each one report: a station's observation, a sounding,
//! a cyclone's track. A session over one is addressed by
//! [`Addressing::Features`] and answers two views of the same reports:
//!
//! - BUFR's own: [`Session::report_messages`] lists the messages from
//!   sections 0 to 3, and [`Session::report`] reads one subset as a tree of
//!   entries, each element with its descriptor, name, unit, value and code
//!   meaning, each replication with its repetitions.
//! - The features they describe, after CF's Discrete Sampling Geometries:
//!   [`Session::feature_types`] says which this session can present, and
//!   [`Session::points`] is the point feature, one element across every
//!   report that has a position, as columns a host draws as a station map.
//!   [`Session::report_elements`] lists the elements a host can ask for.
//!
//! # Picking an element
//!
//! An element is picked by descriptor and rank, [`ElementKey`], whose doc
//! states the rank rule and how it differs from eccodes' `#rank#key`
//! (ADR-0020).
//!
//! # Positions
//!
//! A report has a position when it carries a latitude (0 05 001 or 0 05 002)
//! and a longitude (0 06 001 or 0 06 002): the first of each in the subset,
//! in reading order. One that is missing, not finite, or outside -90 to 90
//! degrees of latitude or -180 to 360 of longitude gives the report no
//! position. A cyclone track carries one position per forecast step; until a
//! trajectory view exists, its report sits at the first.
//!
//! # Cost
//!
//! Nothing is kept between calls but what the reader records as it goes
//! (ADR-0020 decision 5): where each message is, and where each subset of
//! an uncompressed message starts once one is read. [`Session::report`] reads
//! one subset. [`Session::report_elements`] and [`Session::points`] read every
//! subset of the messages they cover, each message's data section once.

use std::collections::HashMap;
use std::ops::ControlFlow;

use fieldglass_bufr::{BufrReader, Descriptor, ElementEntry, Entry, FlagMeaning, Subset, Value};

use super::{Bytes, DecodeOptions, Reader, Session, pack_values, wrong_addressing};
#[cfg(any(
    feature = "grib1",
    feature = "grib2",
    feature = "netcdf",
    feature = "zarr",
    feature = "geotiff"
))]
use crate::api::Addressing;
use crate::api::{Dtype, Stats, Values, api_type};
use crate::error::Error;

api_type! {
    /// One BUFR message, as sections 0 to 3 describe it (ADR-0020 decision
    /// 6).
    ///
    /// Every `BUFR` the reader finds is listed, a message it can't decode
    /// included, with that message's [`refusal`](Self::refusal). What sections
    /// 0 to 3 of a damaged message couldn't give is `null`.
    #[serde(rename_all = "camelCase")]
    #[cfg_attr(feature = "schema", schemars(rename_all = "camelCase"))]
    pub struct ReportMessage {
        /// The message's place in the file, counting from 0: the `message`
        /// that [`Session::report`] and [`PointsRequest`] take.
        pub index: u32,
        /// Where its `BUFR` starts, in bytes from the start of the file.
        pub offset_bytes: u64,
        /// The total length section 0 states, in bytes. `null` for edition 0
        /// or 1, whose section 0 states none, and for a `BUFR` too close to the
        /// end of the file to hold a section 0.
        pub length_bytes: Option<u64>,
        /// The edition section 0 states: 3 and 4 are read.
        pub edition: Option<u8>,
        /// The BUFR master table number: 0 for meteorology, which is the one
        /// read. `null` when section 1 wasn't read.
        pub master_table: Option<u8>,
        /// The originating center (Common Code Table C-11; C-1 in edition 3).
        pub centre: Option<u16>,
        /// The originating sub-center (Common Code Table C-12).
        pub sub_centre: Option<u16>,
        /// The data category, from BUFR Table A: 0 surface data on land, 1 at
        /// sea, 2 vertical soundings, 7 synoptic features such as cyclone
        /// tracks, 11 BUFR tables.
        pub data_category: Option<u8>,
        /// The international data subcategory (Common Code Table C-13).
        /// Edition 4 only: `null` in edition 3, which has no such octet.
        pub international_subcategory: Option<u8>,
        /// The data subcategory the originating center defines.
        pub local_subcategory: Option<u8>,
        /// The master table version the message names.
        pub master_table_version: Option<u8>,
        /// The master table version the reader decodes the message with: the
        /// one named, the next one up when the tables weren't built from it,
        /// or the latest for a version newer than the latest. A host shows a
        /// note when it differs from `masterTableVersion`. `null` for a master
        /// table other than 0, which no table here describes.
        pub master_table_version_used: Option<u8>,
        /// The local table version.
        pub local_table_version: Option<u8>,
        /// The typical date and time of the message's content, as section 1
        /// states it.
        pub typical_time: Option<ReportTime>,
        /// How many data subsets, each one report, the message holds.
        pub subset_count: Option<u32>,
        /// Whether section 3 says the data are observed rather than of another
        /// kind, such as a forecast.
        pub observed: Option<bool>,
        /// Whether section 3 says the data are compressed. A compressed
        /// message's reports read exactly as an uncompressed one's.
        pub compressed: Option<bool>,
        /// Why the message can't be decoded, when sections 0 to 3 and the
        /// expansion of its descriptors already show it; `null` otherwise.
        /// [`Session::report`] and [`Session::points`] may still find a cause
        /// in the data itself, and fail with it.
        pub refusal: Option<ReportRefusal>,
    }

    /// Section 1's typical date and time, as the message states it, not
    /// checked as a calendar date.
    ///
    /// Edition 4 states the full year and the second, and edition 3 only the
    /// year of the century and no second. Which century an edition 3 message
    /// means is not stated, so it is not guessed: eccodes reads 26 as 2026,
    /// which puts an archive from the 1990s in the 2090s.
    #[serde(rename_all = "camelCase")]
    #[cfg_attr(feature = "schema", schemars(rename_all = "camelCase"))]
    pub struct ReportTime {
        /// The year, when the message states it whole (edition 4).
        pub year: Option<u16>,
        /// The year of the century, when the message states only that
        /// (edition 3).
        pub year_of_century: Option<u8>,
        /// The month, 1 to 12.
        pub month: u8,
        /// The day of the month.
        pub day: u8,
        /// The hour, 0 to 23.
        pub hour: u8,
        /// The minute.
        pub minute: u8,
        /// The second, in edition 4. `null` in edition 3, which stops at the
        /// minute.
        pub second: Option<u8>,
    }

    /// Why a BUFR message, or the rest of it from one subset on, can't be
    /// decoded (ADR-0020 decision 8).
    #[serde(rename_all = "camelCase")]
    #[cfg_attr(feature = "schema", schemars(rename_all = "camelCase"))]
    pub struct ReportRefusal {
        /// The refusal as the error a call on the message fails with:
        /// `unsupported` for a message that is valid and uses what this
        /// reader doesn't read, `decode` for one that breaks the format, with
        /// the message's place in `location`.
        pub error: Error,
        /// The descriptor the refusal is about, as its FXXYYY number, when
        /// the listing names one. `null` for a refusal found while reading the
        /// data, whose `error` says it in words.
        pub descriptor: Option<u32>,
    }

    /// One data subset of a BUFR message, one report, as its entries in the
    /// order the message's descriptors give them.
    ///
    /// Operators are applied, not listed: an element read under 2 01, 2 02 or
    /// 2 07 carries its changed width and scale in its value, and a new
    /// reference value 2 03 defines is applied to the element it is for. A
    /// report from a compressed message reads exactly as one from an
    /// uncompressed message.
    #[serde(rename_all = "camelCase")]
    #[cfg_attr(feature = "schema", schemars(rename_all = "camelCase"))]
    pub struct Report {
        /// The message, as [`ReportMessage::index`] numbers it.
        pub message: u32,
        /// The subset within it, counting from 0.
        pub subset: u32,
        /// The entries.
        pub entries: Vec<ReportEntry>,
    }

    /// One entry of a [`Report`]: an element, or a replication and what it
    /// repeats. `{"kind": "element", ...}` on the wire.
    ///
    /// A later release may add a kind; a host should show one it doesn't
    /// know as a row without a value rather than fail.
    #[serde(tag = "kind", rename_all = "snake_case", rename_all_fields = "camelCase")]
    pub enum ReportEntry {
        /// A value: a Table B element's, or the characters operator 2 05
        /// inserts.
        Element {
            /// The element descriptor as its FXXYYY number, 12101 for
            /// 0 12 101, which is how eccodes and the WMO tables key it. For
            /// the characters 2 05 inserts, the operator's: 205010 for 2 05
            /// 010.
            descriptor: u32,
            /// Its rank: which occurrence of this descriptor in the report it
            /// is, from 1, as an [`ElementKey`] counts it. `null` for an entry
            /// that isn't ranked: 2 05's characters, and an element skipped
            /// through 2 06.
            rank: Option<u32>,
            /// The element's name, as Table B (or the local table the message
            /// reads with) gives it. `null` for 2 05's characters, and for an
            /// element the tables don't define, which a 2 06 before it let the
            /// reader skip.
            name: Option<String>,
            /// The unit, as the table spells it: `K`, `m/s`, `Code table`,
            /// `CCITT IA5`. `null` where `name` is.
            unit: Option<String>,
            /// The value.
            value: ReportValue,
            /// What a code figure or a flag table's bits mean. For a code
            /// table, the entry for the figure. For a flag table, in table
            /// order (bit 1 is the most significant bit of the width):
            /// - the text of each entry with a bit set, as 0 08 042's
            ///   "Surface";
            /// - for an entry of one bit whose text gives both states, its
            ///   text then `: 1` when the bit is set and `: 0` when clear,
            ///   at every value, as "C band status (0 = On, 1 = Off): 0"
            ///   (0 40 023) or "0 = Data present, 1 = Data not present: 0"
            ///   (0 31 031);
            /// - the text of an entry of several bits that is a key to each
            ///   of them, at every value, as 0 33 052's;
            /// - `bit N set, not in the table` for a set bit no entry
            ///   covers.
            ///
            /// `null` when the element isn't a code or flag table, when its
            /// value is missing, and when its table isn't bundled: the WMO
            /// publishes some elsewhere, and a local element's tables are
            /// its center's own. An empty list for a code figure the table
            /// doesn't list, and for a flag table value with no bit set
            /// whose table has no entry that gives both states or is a key.
            meanings: Option<Vec<String>>,
        },
        /// A replication and its repetitions.
        Replication {
            /// The replication descriptor as its FXXYYY number: 103000 for
            /// 1 03 000.
            descriptor: u32,
            /// The delayed replication or repetition factor that gave the
            /// count, as its FXXYYY number: 31001 for 0 31 001. `null` for a
            /// fixed replication.
            factor: Option<u32>,
            /// How many repetitions there are.
            count: u32,
            /// The entries of each repetition, in order. Under a delayed
            /// repetition (0 31 011, 0 31 012) the data was read once and each
            /// repetition holds the same entries.
            repetitions: Vec<Vec<ReportEntry>>,
        },
    }

    /// An element's value. `{"kind": "number", "number": 285.15}` on the wire.
    ///
    /// A later release may add a kind; a host should show one it doesn't
    /// know as no value rather than fail.
    #[serde(tag = "kind", rename_all = "snake_case", rename_all_fields = "camelCase")]
    pub enum ReportValue {
        /// A number, a code figure or a flag table's bits: the stored value
        /// plus the reference value, over ten to the scale.
        Number {
            /// The value, in the element's unit.
            number: f64,
        },
        /// Text, one character per octet (CCITT IA5), as the message holds
        /// it, trailing spaces included: a station name, a call sign. It is
        /// the value, not a label.
        Text {
            /// The characters.
            text: String,
        },
        /// No value was reported: every bit set (WMO-No. 306, Regulation
        /// 94.1.5).
        Missing,
        /// Bits operator 2 06 describes that the reader can't read: an
        /// element the tables don't define, or characters of a width that
        /// isn't whole characters. The entry says it was there.
        Skipped {
            /// How many bits were stepped over.
            bits: u32,
        },
    }

    /// An element picked across reports: its descriptor, and which occurrence
    /// of it in each report.
    ///
    /// The rank counts, from 1 and within one report, the entries of this
    /// element descriptor that carry a value, in the order the report reads
    /// them. Not counted: an element that only defines a new reference value
    /// under operator 2 03, a delayed replication factor, an element skipped
    /// through 2 06, and 2 05's characters. Each repetition of a delayed
    /// repetition (0 31 011, 0 31 012) is counted. So a SYNOP's temperatures
    /// at two heights are ranks 1 and 2 of 0 12 101. A report that doesn't
    /// reach the rank has no value for the key.
    ///
    /// eccodes' `#rank#key` differs in two ways: it ranks by key name, which a
    /// few descriptors share (0 05 001 and 0 05 002 are both `latitude`), and
    /// in an uncompressed message of several subsets its rank runs on across
    /// the subsets.
    #[derive(Eq, Hash)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    #[cfg_attr(feature = "schema", schemars(rename_all = "camelCase"))]
    pub struct ElementKey {
        /// The element descriptor as its FXXYYY number: 12101 for 0 12 101.
        pub descriptor: u32,
        /// Which occurrence in each report, from 1.
        pub rank: u32,
    }

    /// What kind of value an element holds, as Table B gives it.
    #[derive(Eq)]
    #[serde(rename_all = "snake_case")]
    pub enum ElementKind {
        /// A number in the element's unit.
        Numeric,
        /// A code figure, whose meaning is in the element's code table.
        CodeTable,
        /// A set of flags, one bit each, as the element's flag table defines
        /// them.
        FlagTable,
        /// Text. It can't be drawn as a point value.
        Character,
    }

    /// One element the file's reports carry, for an element picker.
    #[serde(rename_all = "camelCase")]
    #[cfg_attr(feature = "schema", schemars(rename_all = "camelCase"))]
    pub struct ReportElement {
        /// The element, by descriptor and rank.
        pub element: ElementKey,
        /// Its name, as the first report that carries it reads it.
        pub name: Option<String>,
        /// Its unit, as the table spells it.
        pub unit: Option<String>,
        /// What kind of value it holds.
        pub kind: ElementKind,
        /// How many reports have a value for it, a missing one not counted.
        pub reports: u32,
    }

    /// The elements a file's reports carry, and the messages they couldn't be
    /// read from.
    #[serde(rename_all = "camelCase")]
    #[cfg_attr(feature = "schema", schemars(rename_all = "camelCase"))]
    pub struct ReportElements {
        /// Each element once, in the order the file first reads it.
        pub elements: Vec<ReportElement>,
        /// The messages, or the rest of a message, whose reports aren't
        /// counted, and why.
        pub skipped: Vec<SkippedReports>,
    }

    /// Reports a whole-file call couldn't read, and why.
    #[serde(rename_all = "camelCase")]
    #[cfg_attr(feature = "schema", schemars(rename_all = "camelCase"))]
    pub struct SkippedReports {
        /// The message, as [`ReportMessage::index`] numbers it.
        pub message: u32,
        /// The first subset not read: 0 when none of the message was, and
        /// otherwise the subset that failed. In an uncompressed message no
        /// subset after one that fails can be found.
        pub from_subset: u32,
        /// Why.
        pub refusal: ReportRefusal,
    }

    /// A feature type of CF's Discrete Sampling Geometries (CF 1.7, chapter 9),
    /// as netCDF-Java's Common Data Model reads observation formats.
    ///
    /// `time_series` is CF's `timeSeries`, spelled as every Fieldglass wire
    /// value is. Each is named from the start so it can be built later; 0.7.0
    /// presents `point` alone. A later release may add a type, and a host
    /// should pass over one it doesn't know.
    #[derive(Eq)]
    #[serde(rename_all = "snake_case")]
    pub enum FeatureType {
        /// Observations at positions with no relation between them: the
        /// station map, [`Session::points`].
        Point,
        /// A series of observations at one place, such as a station's.
        TimeSeries,
        /// Observations along a vertical line at one time, such as a
        /// sounding.
        Profile,
        /// Observations along a path, such as a cyclone's track or an
        /// aircraft's.
        Trajectory,
    }

    /// What [`Session::points`] reads: one element, across the reports of
    /// every message or of one.
    ///
    /// **On the wire** a host sends one as a camelCase object; `message` may
    /// be left out, and an unknown key is refused.
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    #[cfg_attr(feature = "schema", schemars(rename_all = "camelCase"))]
    pub struct PointsRequest {
        /// The element.
        pub element: ElementKey,
        /// One message, as [`ReportMessage::index`] numbers it; left out or
        /// `null`, every message in the file.
        #[serde(default)]
        pub message: Option<u32>,
    }

    /// The point feature: one element at each report that carries it and has
    /// a position, as columns (ADR-0020 decision 7).
    ///
    /// Point `i` is at `lat[i]`, `lon[i]`, has value `values[i]` when
    /// `mask[i]` is 1, and is the report `report(message[i], subset[i])`,
    /// which is what a host's hover asks for. A report that carries the
    /// element and whose value is missing is a point with `mask` 0.
    #[serde(rename_all = "camelCase")]
    #[cfg_attr(feature = "schema", schemars(rename_all = "camelCase"))]
    pub struct PointFeatures {
        /// The element the values are of.
        pub element: ElementKey,
        /// Its name, as the first report that carries it reads it; `null`
        /// when no report does.
        pub name: Option<String>,
        /// Its unit, as the table spells it; `null` where `name` is.
        pub unit: Option<String>,
        /// Each point's latitude, in degrees north.
        pub lat: Vec<f64>,
        /// Each point's longitude, in degrees east, as the report states it.
        pub lon: Vec<f64>,
        /// Each point's value, in the element's unit: `f32` when every value
        /// survives the round trip, as [`Dtype::Auto`] narrows a field, and
        /// otherwise `f64`. Read `mask` before a value.
        pub values: Values,
        /// One byte per point: `1` present, `0` missing.
        pub mask: Vec<u8>,
        /// Range and count over the present values.
        pub stats: Stats,
        /// Each point's message.
        pub message: Vec<u32>,
        /// Each point's subset within its message.
        pub subset: Vec<u32>,
        /// How many reports carry the element and have no position, and so
        /// aren't points.
        pub positionless: u32,
        /// The messages, or the rest of a message, whose reports weren't
        /// read, and why: what a host says "3 messages not drawn" from. Empty
        /// when the request names one message, which fails instead.
        pub skipped: Vec<SkippedReports>,
    }
}

/// The FXXYYY numbers of the descriptors a position is read from.
const LATITUDES: [u32; 2] = [5001, 5002];
const LONGITUDES: [u32; 2] = [6001, 6002];

/// Counts each element descriptor's occurrences in one report: the rank rule
/// of [`ElementKey`].
#[derive(Default)]
struct Ranks(HashMap<u16, u32>);

impl Ranks {
    /// The rank of `entry`, the next for its descriptor, or `None` for an
    /// entry the rule doesn't count.
    fn next(&mut self, entry: &ElementEntry) -> Option<u32> {
        let descriptor = entry.descriptor();
        // 2 05's characters carry the operator; a skipped element has no
        // value. A delayed replication factor and a 2 03 reference value are
        // not element entries, so they never get here.
        if descriptor.f() != 0 || matches!(entry.value(), Value::Skipped) {
            return None;
        }
        let rank = self.0.entry(descriptor.bits()).or_insert(0);
        *rank += 1;
        Some(*rank)
    }
}

/// Every element entry of `entries`, in reading order, with its rank:
/// repetitions in order, each in full.
fn each_element<'s>(
    entries: &'s [Entry],
    ranks: &mut Ranks,
    each: &mut impl FnMut(&'s ElementEntry, Option<u32>),
) {
    for entry in entries {
        match entry {
            Entry::Element(element) => each(element, ranks.next(element)),
            Entry::Replication(replication) => {
                for repetition in replication.repetitions() {
                    each_element(repetition, ranks, each);
                }
            }
            // A new reference value is applied to its element, and an entry
            // a later reader adds is no element of the rank rule.
            _ => {}
        }
    }
}

/// What a report says about one key and where it is.
struct Read<'s> {
    /// The entry the key names, when the report reaches its rank.
    entry: Option<&'s ElementEntry>,
    /// The report's position, when it has one.
    position: Option<(f64, f64)>,
}

/// The entry `key` names in `subset`, and the subset's position.
fn read<'s>(subset: &'s Subset, key: &ElementKey) -> Read<'s> {
    let mut found = None;
    let (mut lat, mut lon) = (None, None);
    each_element(
        subset.entries(),
        &mut Ranks::default(),
        &mut |entry, rank| {
            let number = entry.descriptor().fxxyyy();
            if found.is_none() && number == key.descriptor && rank == Some(key.rank) {
                found = Some(entry);
            }
            if lat.is_none() && LATITUDES.contains(&number) {
                lat = Some(entry.value());
            }
            if lon.is_none() && LONGITUDES.contains(&number) {
                lon = Some(entry.value());
            }
        },
    );
    let position = match (lat, lon) {
        (Some(Value::Number(lat)), Some(Value::Number(lon)))
            // A range holds no NaN and no infinity, so this is finite too.
            if (-90.0..=90.0).contains(lat)
                && (-180.0..=360.0).contains(lon) =>
        {
            Some((*lat, *lon))
        }
        _ => None,
    };
    Read {
        entry: found,
        position,
    }
}

/// The element's name and unit, when the tables define it.
fn label(entry: &ElementEntry) -> (Option<String>, Option<String>) {
    entry.element().map_or((None, None), |e| {
        (Some(e.name().to_string()), Some(e.unit().to_string()))
    })
}

/// What kind of value `entry` holds: its table's, or, for an element no table
/// defines, the value's own.
fn kind_of(entry: &ElementEntry) -> ElementKind {
    use fieldglass_bufr::tables::ValueKind;
    match entry.element().map(fieldglass_bufr::tables::Element::kind) {
        Some(ValueKind::CodeTable) => ElementKind::CodeTable,
        Some(ValueKind::FlagTable) => ElementKind::FlagTable,
        Some(ValueKind::Character) => ElementKind::Character,
        Some(_) => ElementKind::Numeric,
        None if matches!(entry.value(), Value::Text(_)) => ElementKind::Character,
        None => ElementKind::Numeric,
    }
}

/// The code or flag table meanings of `entry`'s value; see
/// [`ReportEntry::Element`]'s `meanings`.
fn meanings(entry: &ElementEntry) -> Option<Vec<String>> {
    let element = entry.element()?;
    let coded = matches!(
        kind_of(entry),
        ElementKind::CodeTable | ElementKind::FlagTable
    );
    let bundled =
        !element.is_local() && fieldglass_bufr::tables::code_table(entry.descriptor()).is_some();
    if !coded || !bundled || !matches!(entry.value(), Value::Number(_)) {
        return None;
    }
    if matches!(kind_of(entry), ElementKind::CodeTable) {
        return Some(
            entry
                .meanings()
                .iter()
                .map(|m| m.name().to_string())
                .collect(),
        );
    }
    Some(entry.flag_meanings().iter().map(flag_text).collect())
}

/// One flag table meaning as `meanings` words it: an entry's text, with
/// `: 1` or `: 0` after an entry of one bit that gives both states (one
/// colon, where the text already ends in one, as 0 25 096 bit 2's does),
/// and `bit N set, not in the table` for a set bit no entry covers.
fn flag_text(meaning: &FlagMeaning) -> String {
    match *meaning {
        FlagMeaning::State { entry, set } => format!(
            "{}: {}",
            entry.name().trim_end().trim_end_matches(':'),
            u8::from(set)
        ),
        FlagMeaning::Unlisted { bit } => format!("bit {bit} set, not in the table"),
        other => other
            .entry()
            .map(|e| e.name().to_string())
            .unwrap_or_default(),
    }
}

/// `entry`'s value on the wire. A number too large for an `f64` (a crafted
/// scale can ask for one) has no JSON form, and is refused naming the
/// element.
fn value_of(entry: &ElementEntry) -> Result<ReportValue, Error> {
    Ok(match entry.value() {
        Value::Number(n) if n.is_finite() => ReportValue::Number { number: *n },
        Value::Number(_) => {
            return Err(Error::unsupported(format!(
                "element {} reads as a number past what a 64-bit float holds, \
                 at scale {} and reference value {}",
                entry.descriptor(),
                entry.scale(),
                entry.reference()
            )));
        }
        Value::Text(text) => ReportValue::Text { text: text.clone() },
        Value::Missing => ReportValue::Missing,
        Value::Skipped => ReportValue::Skipped {
            bits: entry.width(),
        },
        // A value kind a later reader adds, which this build can't show.
        _ => {
            return Err(Error::unsupported(format!(
                "element {} holds a kind of value this build can't show",
                entry.descriptor()
            )));
        }
    })
}

/// `entries` as the wire's tree, ranked as one report.
fn entries_of(entries: &[Entry], ranks: &mut Ranks) -> Result<Vec<ReportEntry>, Error> {
    let mut out = Vec::with_capacity(entries.len());
    for entry in entries {
        match entry {
            Entry::Element(element) => {
                let rank = ranks.next(element);
                let (name, unit) = label(element);
                out.push(ReportEntry::Element {
                    descriptor: element.descriptor().fxxyyy(),
                    rank,
                    name,
                    unit,
                    value: value_of(element)?,
                    meanings: meanings(element),
                });
            }
            Entry::Replication(replication) => {
                let repetitions = replication
                    .repetitions()
                    .iter()
                    .map(|r| entries_of(r, ranks))
                    .collect::<Result<Vec<_>, _>>()?;
                out.push(ReportEntry::Replication {
                    descriptor: replication.descriptor().fxxyyy(),
                    factor: replication.factor().map(|f| f.descriptor().fxxyyy()),
                    count: count(repetitions.len()),
                    repetitions,
                });
            }
            // Applied to its element, not shown (ADR-0020 decision 6).
            Entry::NewReference(_) => {}
            // An entry a later reader adds; nothing in this build makes one.
            _ => {}
        }
    }
    Ok(out)
}

/// A count or index as the wire carries it. A BUFR message holds at most
/// 65,535 subsets and a subset a bounded number of entries, so the clamp is
/// never reached.
fn count(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

/// A message's refusal on the wire, from the listing.
fn listed_refusal(message: &fieldglass_bufr::Message) -> Option<ReportRefusal> {
    let error = message.refusal_error()?;
    Some(ReportRefusal {
        error: error.into(),
        descriptor: message
            .refusal()
            .and_then(fieldglass_bufr::Refusal::descriptor)
            .map(Descriptor::fxxyyy),
    })
}

/// The wire form of message `message` of a reader.
fn report_message(message: &fieldglass_bufr::Message) -> ReportMessage {
    let identification = message.identification();
    let description = message.description();
    let typical_time = identification.map(|i| {
        let t = i.typical_time();
        let (year, year_of_century) = match t.year() {
            fieldglass_bufr::Year::Full(y) => (Some(y), None),
            fieldglass_bufr::Year::OfCentury(y) => (None, Some(y)),
            // A year form a later reader adds: neither is stated here.
            _ => (None, None),
        };
        ReportTime {
            year,
            year_of_century,
            month: t.month(),
            day: t.day(),
            hour: t.hour(),
            minute: t.minute(),
            second: t.second(),
        }
    });
    ReportMessage {
        index: count(message.index()),
        offset_bytes: message.offset(),
        length_bytes: message.length(),
        edition: message.edition(),
        master_table: identification.map(fieldglass_bufr::Identification::master_table),
        centre: identification.map(fieldglass_bufr::Identification::centre),
        sub_centre: identification.map(fieldglass_bufr::Identification::sub_centre),
        data_category: identification.map(fieldglass_bufr::Identification::data_category),
        international_subcategory: identification
            .and_then(fieldglass_bufr::Identification::international_subcategory),
        local_subcategory: identification.map(fieldglass_bufr::Identification::local_subcategory),
        master_table_version: identification
            .map(fieldglass_bufr::Identification::master_table_version),
        master_table_version_used: identification
            .and_then(fieldglass_bufr::Identification::master_table_version_used),
        local_table_version: identification
            .map(fieldglass_bufr::Identification::local_table_version),
        typical_time,
        subset_count: description.map(|d| u32::from(d.subset_count())),
        observed: description.map(fieldglass_bufr::DataDescription::observed),
        compressed: description.map(fieldglass_bufr::DataDescription::compressed),
        refusal: listed_refusal(message),
    }
}

/// A refusal found while reading a message's data, which names no
/// descriptor but in words.
fn read_refusal(error: fieldglass_core::FieldglassError) -> ReportRefusal {
    ReportRefusal {
        error: error.into(),
        descriptor: None,
    }
}

impl ElementKey {
    /// A key, from its parts. A constructor for the reason
    /// [`DecodeOptions::new`] gives.
    #[must_use]
    pub fn new(descriptor: u32, rank: u32) -> Self {
        Self { descriptor, rank }
    }

    /// The key's descriptor, or `invalid_option` for one that is no element
    /// descriptor or a rank of 0.
    fn check(&self) -> Result<Descriptor, Error> {
        let descriptor = Descriptor::from_fxxyyy(self.descriptor)
            .filter(|d| d.f() == 0)
            .ok_or_else(|| {
                Error::invalid_option(format!(
                    "the element's descriptor {} is no element descriptor: an FXXYYY number \
                     with F 0, such as 12101 for 0 12 101",
                    self.descriptor
                ))
            })?;
        if self.rank == 0 {
            return Err(Error::invalid_option(
                "an element's rank counts from 1".to_string(),
            ));
        }
        Ok(descriptor)
    }
}

impl PointsRequest {
    /// A request for `element` across every message. Set
    /// [`message`](Self::message) to read one.
    #[must_use]
    pub fn new(element: ElementKey) -> Self {
        Self {
            element,
            message: None,
        }
    }
}

impl Session {
    /// The BUFR reader, or the refusal `called` gets on a session of another
    /// addressing, naming the call to make there when there is one.
    // A build with BUFR alone holds no other reader, so the refusal is never
    // reached there.
    #[cfg_attr(
        not(any(
            feature = "grib1",
            feature = "grib2",
            feature = "netcdf",
            feature = "zarr",
            feature = "geotiff"
        )),
        allow(unreachable_code, unused_variables)
    )]
    fn bufr(
        &self,
        called: &str,
        on_messages: Option<&str>,
        on_variables: Option<&str>,
    ) -> Result<&BufrReader<Bytes>, Error> {
        #[cfg(not(any(feature = "grib1", feature = "grib2")))]
        let _ = on_messages;
        #[cfg(not(any(feature = "netcdf", feature = "zarr", feature = "geotiff")))]
        let _ = on_variables;
        let (mode, instead): (crate::api::Addressing, Option<&str>) = match &self.reader {
            Reader::Bufr(reader) => return Ok(reader),
            #[cfg(feature = "grib1")]
            Reader::Grib1(_) => (Addressing::Messages, on_messages),
            #[cfg(feature = "grib2")]
            Reader::Grib2(_) => (Addressing::Messages, on_messages),
            #[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
            Reader::Arrays(_) => (Addressing::Variables, on_variables),
        };
        Err(match instead {
            Some(instead) => wrong_addressing(mode, called, instead),
            None => Error::wrong_addressing(mode, called, None),
        })
    }

    /// Message `message` of the reader, or [`Error::NoSuchMessage`].
    fn report_message_at(
        reader: &BufrReader<Bytes>,
        message: u32,
    ) -> Result<&fieldglass_bufr::Message, Error> {
        reader
            .messages()
            .get(message as usize)
            .ok_or(Error::NoSuchMessage {
                index: message,
                count: count(reader.message_count()),
            })
    }

    /// Every message of a BUFR file, from sections 0 to 3 (ADR-0020
    /// decision 6): one [`ReportMessage`] each, in file order, a message the
    /// reader can't decode included, with its refusal.
    ///
    /// This, not [`count`](Session::count), is how many messages a BUFR file
    /// holds: `count` answers 0 for it, because its messages aren't fields.
    ///
    /// # Errors
    ///
    /// [`Error::WrongAddressing`] for a session not addressed by features.
    pub fn report_messages(&self) -> Result<Vec<ReportMessage>, Error> {
        let reader = self.bufr("report_messages", Some("message"), Some("variables"))?;
        Ok(reader.messages().iter().map(report_message).collect())
    }

    /// Subset `subset` of message `message`, counting both from 0: one
    /// report, as its entries.
    ///
    /// Read again on each call, from the subset's own bits once the reader
    /// knows where it starts.
    ///
    /// # Errors
    ///
    /// [`Error::WrongAddressing`] for a session not addressed by features;
    /// [`Error::NoSuchMessage`] for a message past the list;
    /// [`Error::InvalidOption`] for a subset past the message's; the
    /// message's refusal, `unsupported` or `decode`, when it has one; and
    /// the error its data gives when the subset can't be read.
    pub fn report(&self, message: u32, subset: u32) -> Result<Report, Error> {
        let reader = self.bufr("report", Some("decode"), Some("decode_slice"))?;
        let listed = Self::report_message_at(reader, message)?;
        let subsets = listed
            .description()
            .map_or(0, |d| u32::from(d.subset_count()));
        if listed.refusal().is_none() && subset >= subsets {
            return Err(Error::invalid_option(format!(
                "subset {subset} of message {message}, which holds {subsets}"
            )));
        }
        let read = reader.subset(message as usize, subset as usize)?;
        Ok(Report {
            message,
            subset,
            entries: entries_of(read.entries(), &mut Ranks::default())?,
        })
    }

    /// The elements the file's reports carry, by [`ElementKey`], each with
    /// its name, unit and kind and how many reports have a value for it:
    /// what a host offers in an element picker.
    ///
    /// Reads every subset of every message. A message that can't be read,
    /// and the rest of one from a subset that can't, is listed in
    /// [`ReportElements::skipped`] and its reports aren't counted.
    ///
    /// # Errors
    ///
    /// [`Error::WrongAddressing`] for a session not addressed by features,
    /// and a failure of the source.
    pub fn report_elements(&self) -> Result<ReportElements, Error> {
        let reader = self.bufr("report_elements", Some("message"), Some("variables"))?;
        let mut elements: Vec<ReportElement> = Vec::new();
        let mut at: HashMap<ElementKey, usize> = HashMap::new();
        let mut skipped = Vec::new();
        for index in 0..reader.message_count() {
            // A canceled read stops at the next message (#1085).
            fieldglass_core::cancel::check()?;
            let mut read = 0;
            let result = reader.each_subset(index, |_, subset| {
                read += 1;
                each_element(
                    subset.entries(),
                    &mut Ranks::default(),
                    &mut |entry, rank| {
                        let Some(rank) = rank else { return };
                        let key = ElementKey::new(entry.descriptor().fxxyyy(), rank);
                        let slot = *at.entry(key.clone()).or_insert_with(|| {
                            let (name, unit) = label(entry);
                            elements.push(ReportElement {
                                element: key,
                                name,
                                unit,
                                kind: kind_of(entry),
                                reports: 0,
                            });
                            elements.len() - 1
                        });
                        if !matches!(entry.value(), Value::Missing) {
                            elements[slot].reports += 1;
                        }
                    },
                );
                ControlFlow::Continue(())
            });
            if let Err(e) = result {
                skipped.push(skip(reader, index, read, e)?);
            }
        }
        Ok(ReportElements { elements, skipped })
    }

    /// Which feature types this session can present: `[point]` when any
    /// message the reader can decode has a latitude and a longitude among
    /// its descriptors (0 05 001 or 0 05 002, and 0 06 001 or 0 06 002), and
    /// otherwise none. 0.7.0 presents no other type.
    ///
    /// Read from the messages' descriptors, not their data: a report whose
    /// position is missing still says it carries one.
    ///
    /// # Errors
    ///
    /// [`Error::WrongAddressing`] for a session not addressed by features.
    pub fn feature_types(&self) -> Result<Vec<FeatureType>, Error> {
        let reader = self.bufr("feature_types", None, None)?;
        let placed = (0..reader.message_count()).any(|index| {
            reader.messages()[index].refusal().is_none()
                && reader.expanded_descriptors(index).is_ok_and(|expansion| {
                    let (mut lat, mut lon) = (false, false);
                    visit(expansion.nodes(), &mut |number| {
                        lat |= LATITUDES.contains(&number);
                        lon |= LONGITUDES.contains(&number);
                    });
                    lat && lon
                })
        });
        Ok(if placed {
            vec![FeatureType::Point]
        } else {
            Vec::new()
        })
    }

    /// The point feature (ADR-0020 decision 7): `request`'s element at every
    /// report that carries it and has a position, over every message or the
    /// one the request names.
    ///
    /// A report carries the element when it reaches the key's rank. Its
    /// position is its first latitude and longitude (see the module's
    /// "Positions"); one without is counted in
    /// [`PointFeatures::positionless`]. Over the whole file a message that
    /// can't be read, and the rest of one from a subset that can't, is
    /// listed in [`PointFeatures::skipped`]; the points read before it are
    /// kept.
    ///
    /// # Errors
    ///
    /// [`Error::WrongAddressing`] for a session not addressed by features;
    /// [`Error::InvalidOption`] for a key that is no element descriptor, a
    /// rank of 0, or an element whose value is text, which has no value to
    /// draw; [`Error::NoSuchMessage`] for a message past the list; and, for
    /// one message, its refusal or the error its data gives.
    pub fn points(&self, request: &PointsRequest) -> Result<PointFeatures, Error> {
        let reader = self.bufr("points", Some("decode"), Some("decode_slice"))?;
        let key = &request.element;
        key.check()?;
        let messages: Vec<usize> = match request.message {
            Some(message) => {
                Self::report_message_at(reader, message)?;
                vec![message as usize]
            }
            None => (0..reader.message_count()).collect(),
        };
        let mut points = Points::default();
        let mut skipped = Vec::new();
        for index in messages {
            // A canceled read stops at the next message (#1085).
            fieldglass_core::cancel::check()?;
            let mut read = 0;
            let mut text = None;
            let result = reader.each_subset(index, |at, subset| {
                read += 1;
                match points.add(&subset, key, index, at) {
                    Ok(()) => ControlFlow::Continue(()),
                    Err(e) => {
                        text = Some(e);
                        ControlFlow::Break(())
                    }
                }
            });
            if let Some(e) = text {
                return Err(e);
            }
            match result {
                Ok(()) => {}
                Err(e) if request.message.is_some() => return Err(e.into()),
                Err(e) => skipped.push(skip(reader, index, read, e)?),
            }
        }
        let (values, mask, stats) = pack_values(&points.values, &DecodeOptions::new(Dtype::Auto));
        Ok(PointFeatures {
            element: key.clone(),
            name: points.name,
            unit: points.unit,
            lat: points.lat,
            lon: points.lon,
            values,
            mask,
            stats,
            message: points.message,
            subset: points.subset,
            positionless: points.positionless,
            skipped,
        })
    }
}

/// The point columns, as they are gathered.
#[derive(Default)]
struct Points {
    name: Option<String>,
    unit: Option<String>,
    lat: Vec<f64>,
    lon: Vec<f64>,
    values: Vec<Option<f64>>,
    message: Vec<u32>,
    subset: Vec<u32>,
    positionless: u32,
}

impl Points {
    /// The point `subset` of message `message` makes for `key`, if any.
    fn add(
        &mut self,
        subset: &Subset,
        key: &ElementKey,
        message: usize,
        at: usize,
    ) -> Result<(), Error> {
        let read = read(subset, key);
        let Some(entry) = read.entry else {
            return Ok(());
        };
        let value = match entry.value() {
            Value::Number(n) => Some(*n),
            Value::Missing => None,
            Value::Text(_) => {
                return Err(Error::invalid_option(format!(
                    "element {} rank {} is text in message {message} subset {at}, \
                     which has no value to draw",
                    entry.descriptor(),
                    key.rank
                )));
            }
            // Not ranked, so never found; and a kind a later reader adds.
            _ => None,
        };
        if self.name.is_none() {
            (self.name, self.unit) = label(entry);
        }
        let Some((lat, lon)) = read.position else {
            self.positionless += 1;
            return Ok(());
        };
        self.lat.push(lat);
        self.lon.push(lon);
        self.values.push(value);
        self.message.push(count(message));
        self.subset.push(count(at));
        Ok(())
    }
}

/// The entry for message `index`, which failed with `e` after `read`
/// subsets were handed over.
fn skip(
    reader: &BufrReader<Bytes>,
    index: usize,
    read: usize,
    e: fieldglass_core::FieldglassError,
) -> Result<SkippedReports, Error> {
    // A failure of the source is the host's to see, not a message's
    // refusal.
    if e.is_source_failure() {
        return Err(e.into());
    }
    let listed = reader.messages().get(index);
    let refusal = match listed.and_then(listed_refusal) {
        Some(refusal) => refusal,
        None => read_refusal(e),
    };
    Ok(SkippedReports {
        message: count(index),
        from_subset: count(read),
        refusal,
    })
}

/// Every element descriptor of `nodes`, as FXXYYY numbers, replications'
/// members included.
fn visit(nodes: &[fieldglass_bufr::Node], each: &mut impl FnMut(u32)) {
    for node in nodes {
        match node {
            fieldglass_bufr::Node::Element(d) => each(d.fxxyyy()),
            fieldglass_bufr::Node::Replication(r) => visit(r.members(), each),
            _ => {}
        }
    }
}

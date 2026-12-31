//! Finding messages and variables by name (#1071).
//!
//! Two questions a caller asks before it has an index. Of a message stream,
//! which messages are this parameter at this level and step:
//! [`Session::find_messages`], with a [`MessageFilter`] that reads like a
//! `grib_ls -w` where-clause. Of an array dataset, which variable is
//! `t2m`: [`Session::variable`].
//!
//! Neither one guesses. A filter answers with every message it matches, in
//! file order, so a caller sees when a name, level and step do not single out
//! one field: RAP writes `WEASD` at the surface under four step texts, RRFS
//! writes `COLMD` four times at one level and step, once per aerosol, and an
//! ensemble's members can differ in nothing a filter reads. A variable name
//! that could mean more than one variable is refused with the candidates.

use std::collections::HashSet;

use super::{Session, wrong_addressing};
use crate::api::{Addressing, MessageFingerprint, MessageInfo, VariableInfo};
use crate::error::Error;
use fieldglass_core::LeftOut;

// The names of both editions are read whatever the build, since a filter
// refuses a name neither gives; the rules of an edition the build leaves out
// are never asked.
#[cfg_attr(
    not(all(feature = "grib1", feature = "grib2")),
    allow(
        dead_code,
        reason = "an edition the build leaves out never asks its rules"
    )
)]
mod type_of_level;

/// Which messages [`Session::find_messages`] keeps: a `grib_ls -w`
/// where-clause, as data (#1071).
///
/// Each key set is one condition, and a message is kept when it meets every
/// one, as `grib_ls -w typeOfLevel=isobaricInhPa,level=500` keeps a message
/// that is both. A key left `None` keeps every message. A filter with no key
/// set keeps them all, as `grib_ls` without `-w` lists them all.
///
/// | key | compared with |
/// |---|---|
/// | `abbreviation` | [`MessageInfo::abbreviation`] |
/// | `type_of_level` | eccodes' `typeOfLevel` name for the surface |
/// | `level` | eccodes' `level`: a surface's value, in eccodes' units |
/// | `step` | the hours to the end of the message's period for a number, the period for `a-b` |
///
/// `type_of_level` and `level` are eccodes' keys, worked out from the
/// message's own codes, so `typeOfLevel=isobaricInhPa,level=925` keeps here
/// what it keeps in `grib_ls -w`. `abbreviation` is not eccodes'
/// `shortName`: it is the name a message list shows, wgrib2's for a GRIB2
/// message from any center (`TMP`, where eccodes says `t` or `2t`).
///
/// How one value is compared is [`KeyCondition`]'s.
///
/// **On the wire** it is a camelCase object, each key optional and an unknown
/// one refused: a misspelt `abreviation` dropped silently would keep every
/// message. `{ "abbreviation": { "oneOf": ["VGRD"] }, "level": { "noneOf":
/// ["10"] } }` is `grib_ls -w shortName=VGRD,level!=10` where the two names
/// agree. Before 0.7.0 the keys `shortName` and `levelType` were read; both
/// are refused now, naming `abbreviation` and `typeOfLevel`.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "schema", schemars(rename_all = "camelCase"))]
#[non_exhaustive]
pub struct MessageFilter {
    /// The parameter's abbreviation, compared with
    /// [`MessageInfo::abbreviation`]: `2t`, `TMP`, `WEASD`. A GRIB2 message's
    /// is wgrib2's for every center, so ECMWF's 2 m temperature is `TMP`.
    #[serde(default)]
    pub abbreviation: Option<KeyCondition>,
    /// The surface, by the name eccodes' `typeOfLevel` gives it:
    /// `isobaricInhPa`, `surface`, `heightAboveGround`, `depthBelowLandLayer`.
    ///
    /// The name comes from eccodes' own definitions (2.34.1), the center's
    /// local names included, by eccodes' rule, so a message has the name
    /// `grib_ls -p typeOfLevel` prints: NCEP's GRIB2 surface 200 is
    /// `atmosphereSingleLayer`, and a surface no table names is `unknown`. A
    /// GRIB2 isobaric surface below 1 hPa is `isobaricInPa`, as in eccodes. A
    /// GRIB2 message whose product template the reader does not parse states
    /// no surface, and only `missing` keeps it.
    ///
    /// A name eccodes does not give in either edition is refused as
    /// `invalid_option`, with the nearest name when one is near, rather than
    /// keeping nothing.
    #[serde(default)]
    pub type_of_level: Option<KeyCondition>,
    /// The level, as eccodes' `level` reads it, in eccodes' units for the
    /// surface. A layer is compared by its first surface (GRIB1 PDS octet
    /// 11, GRIB2 §4's first fixed surface), except a GRIB2 layer of soil,
    /// snow, sea ice or ocean model levels (both surfaces of type 151, 152,
    /// 168 or 114), which eccodes compares by its second: ECMWF's soil layer
    /// from level 2 to level 3 is `3`.
    ///
    /// * An isobaric level is in hectopascals: `925` for GRIB2's 92500 Pa,
    ///   and `850` for GRIB1's type 100. A GRIB2 isobaric surface below
    ///   1 hPa is in pascals, as eccodes gives it with `typeOfLevel`
    ///   `isobaricInPa`; GRIB1's type 210 is in pascals too.
    /// * A GRIB2 potential vorticity surface is in 10⁻⁹ K m² kg⁻¹ s⁻¹, as
    ///   GRIB1's type 117 is: `2000` for 2 PVU. Data from TIGGE (§1
    ///   production status 4 or 5) is in PVU, as eccodes reads it.
    /// * Any other GRIB2 surface is its scaled value times 10 to the minus
    ///   its scale factor, in the unit Code Table 4.5 gives: `0.995` for a
    ///   sigma level written 9950 with scale factor 4, `0.1` for a depth of
    ///   0.1 m.
    /// * Any other GRIB1 level is PDS octets 11-12 as one number, unscaled, as
    ///   eccodes reads it: `9950` for sigma 0.995 (type 107). A layer is its
    ///   first octet: `10` finds the 10–40 cm layer of type 112, and `40`
    ///   finds neither.
    ///
    /// The layers are the ones FM 92 Code Table 3 lays out as two octets,
    /// which are eccodes' too, and NCEP's type 236 (ON388 Table 3).
    ///
    /// Each value is a number, or `missing` for a message that states no
    /// level: a GRIB1 type whose octets FM 92 gives no meaning (a surface, a
    /// whole column), a GRIB2 surface whose value is coded missing, or a
    /// product template the reader does not parse. Any other text is refused
    /// as `invalid_option`: a surface is named with `type_of_level`.
    ///
    /// The number is exact, where eccodes 2.34.1 rounds: it reads a GRIB2
    /// isobaric level in whole hectopascals, so 1050 Pa is `10` there and
    /// `10.5` here, and `grib_ls -w level=0.995` misses a sigma level written
    /// 9950 with scale factor 4, which it works out as 0.9949999999999999.
    #[serde(default)]
    pub level: Option<KeyCondition>,
    /// The step, as `grib_ls -w step=` reads it. A number is the hours to the
    /// end of what the message describes: the forecast time of a field at an
    /// instant, exactly in the unit the message states it in, so `0.5` is a
    /// 30-minute lead; and the end of a statistic's period, so `6` keeps a
    /// `0–6h` accumulation and not a `6–12h` one. A number may end in `h`,
    /// `m` or `s` for hours, minutes or seconds, as eccodes writes a step:
    /// `30m` is `0.5`. `a-b` is eccodes' `stepRange`, the period from `a` to
    /// `b` exactly, so `0-6` keeps the `0–6h` accumulation alone and
    /// `15m-45m` an accumulation over those minutes. Any other text, except
    /// `missing`, is refused as `invalid_option`: `6hr`, `6d` and `NaN` name
    /// no step.
    ///
    /// eccodes 2.34.1 reads a number without a unit in the message's own
    /// unit, so its `step=30` keeps a 30-minute lead; here it is 30 hours.
    ///
    /// The period is the one eccodes' `endStep` reads. For GRIB2 it is the
    /// time range of templates 4.8 to 4.12 within one run (Code Table 4.11
    /// type 2); a statistic over successive runs at one forecast time, type
    /// 1, has its step at that forecast time. For GRIB1 it is P1 to P2 of
    /// time-range indicators 2 to 5. Every other GRIB1 indicator has its step
    /// where [`MessageInfo::forecast_hours`] puts it, before that rounds it
    /// to the hour, so an analysis (indicator 1) is at `0` whatever P1 holds,
    /// as FM 92 Code Table 5 defines it. A period whose end has no length in
    /// hours, a month for instance, has no number, where eccodes counts a
    /// month as 30 days.
    ///
    /// `a-b` is the period this reads, which can differ from eccodes'
    /// `stepRange` text: for a month of 6-hour accumulations, whose `endStep`
    /// is 6, eccodes writes `0-262800`, and `0-6` finds it here.
    #[serde(default)]
    pub step: Option<KeyCondition>,
}

impl MessageFilter {
    /// A filter with no key set, which keeps every message. Set the keys with
    /// [`abbreviation`](Self::abbreviation),
    /// [`type_of_level`](Self::type_of_level), [`level`](Self::level) and
    /// [`step`](Self::step).
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// This filter, with its `abbreviation` condition set.
    #[must_use]
    pub fn abbreviation(mut self, condition: KeyCondition) -> Self {
        self.abbreviation = Some(condition);
        self
    }

    /// This filter, with its `type_of_level` condition set.
    #[must_use]
    pub fn type_of_level(mut self, condition: KeyCondition) -> Self {
        self.type_of_level = Some(condition);
        self
    }

    /// This filter, with its `level` condition set.
    #[must_use]
    pub fn level(mut self, condition: KeyCondition) -> Self {
        self.level = Some(condition);
        self
    }

    /// This filter, with its `step` condition set.
    #[must_use]
    pub fn step(mut self, condition: KeyCondition) -> Self {
        self.step = Some(condition);
        self
    }

    /// The conditions that are set, with the wire name of each key.
    fn conditions(&self) -> impl Iterator<Item = (&'static str, &KeyCondition)> {
        [
            ("abbreviation", self.abbreviation.as_ref()),
            ("typeOfLevel", self.type_of_level.as_ref()),
            ("level", self.level.as_ref()),
            ("step", self.step.as_ref()),
        ]
        .into_iter()
        .filter_map(|(key, condition)| condition.map(|c| (key, c)))
    }

    /// Refuse a condition that lists no value, or an empty one, as
    /// `grib_ls -w` refuses `level=`: no message states an empty value, so
    /// the condition could only ever keep nothing or keep everything. Refuse
    /// too a value its key never has: a `level` that is not a number, a
    /// `step` that is neither a step nor a period, and a `typeOfLevel` that
    /// eccodes never gives, which would keep nothing without saying why.
    fn check(&self) -> Result<(), Error> {
        for (key, condition) in self.conditions() {
            let values = condition.values();
            if values.is_empty() {
                return Err(Error::invalid_option(format!(
                    "the filter's `{key}` condition lists no values; give at least one"
                )));
            }
            if values.iter().any(String::is_empty) {
                return Err(Error::invalid_option(format!(
                    "the filter's `{key}` condition lists an empty value; every value must \
                     have text"
                )));
            }
        }
        if let Some(condition) = &self.level
            && let Some(text) = condition
                .values()
                .iter()
                .find(|v| number(v).is_none() && !is_missing(v))
        {
            return Err(Error::invalid_option(format!(
                "the filter's `level` value {:?} is not a number; name a surface with \
                 `typeOfLevel`",
                shown(text)
            )));
        }
        if let Some(condition) = &self.step
            && let Some(text) = condition.values().iter().find(|v| {
                step_value(v).is_none() && period(v, step_value).is_none() && !is_missing(v)
            })
        {
            return Err(Error::invalid_option(format!(
                "the filter's `step` value {:?} is not a step: give hours (`6`, `0.5`), a \
                 number ending in `h`, `m` or `s` (`30m`), or a period `a-b` (`0-6`)",
                shown(text)
            )));
        }
        if let Some(condition) = &self.type_of_level
            && let Some(text) = condition.values().iter().find(|v| {
                type_of_level::NAMES.binary_search(&v.as_str()).is_err() && !is_missing(v)
            })
        {
            return Err(unknown_type_of_level(text));
        }
        Ok(())
    }

    /// The filter with every value read once, to test many messages with.
    fn compile(&self) -> CompiledFilter<'_> {
        CompiledFilter {
            abbreviation: self.abbreviation.as_ref().map(|c| Compiled::new(c, number)),
            type_of_level: self
                .type_of_level
                .as_ref()
                .map(|c| Compiled::new(c, number)),
            level: self.level.as_ref().map(|c| Compiled::new(c, number)),
            step: self.step.as_ref().map(|c| Compiled::new(c, step_value)),
        }
    }
}

/// A [`MessageFilter`] whose values have been read: each one's number,
/// period and missing word, worked out once per filter rather than once per
/// message.
struct CompiledFilter<'f> {
    abbreviation: Option<Compiled<'f>>,
    type_of_level: Option<Compiled<'f>>,
    level: Option<Compiled<'f>>,
    step: Option<Compiled<'f>>,
}

impl CompiledFilter<'_> {
    /// Whether `message`, whose codes `facts` reads, meets every condition
    /// that is set.
    fn keeps(&self, message: &MessageInfo, facts: &Facts) -> bool {
        let abbreviation = Key::text(message.abbreviation.as_deref());
        let type_of_level = Key::text(facts.type_of_level);
        let level = Key {
            text: None,
            number: facts.level,
            period: None,
            stated: facts.level.is_some(),
        };
        let (end, period) = step_hours(&message.fingerprint, facts.lead_seconds);
        let step = Key {
            text: None,
            number: end,
            period,
            stated: message.forecast_hours.is_some(),
        };
        [
            (&self.abbreviation, abbreviation),
            (&self.type_of_level, type_of_level),
            (&self.level, level),
            (&self.step, step),
        ]
        .into_iter()
        .all(|(condition, key)| condition.as_ref().is_none_or(|c| c.holds(&key)))
    }
}

/// One condition, with its values read into sets: a message's key is then
/// looked up once in each, so a long list of values costs the same for every
/// message as a short one.
///
/// A key equals the condition's values when it equals any one of them, and
/// it equals a value as text, as a number, as a period, or as `missing`
/// ([`KeyCondition`]). Those are four independent tests, so the union of
/// four sets answers what testing each value in turn would.
struct Compiled<'f> {
    /// `noneOf` rather than `oneOf`.
    negated: bool,
    /// Every value, as text.
    texts: HashSet<&'f str>,
    /// Some value is `missing`, `MISSING` or `Missing`.
    missing: bool,
    /// The values that read as numbers, by [`number_bits`].
    numbers: HashSet<u64>,
    /// The values that read as periods `a-b`, each end by [`number_bits`].
    periods: HashSet<(u64, u64)>,
}

impl<'f> Compiled<'f> {
    /// `condition` read, each value's number by `read`.
    fn new(condition: &'f KeyCondition, read: fn(&str) -> Option<f64>) -> Self {
        let values = condition.values();
        Self {
            negated: matches!(condition, KeyCondition::NoneOf(_)),
            texts: values.iter().map(String::as_str).collect(),
            missing: values.iter().any(|v| is_missing(v)),
            numbers: values
                .iter()
                .filter_map(|v| read(v))
                .map(number_bits)
                .collect(),
            periods: values
                .iter()
                .filter_map(|v| period(v, read))
                .map(|(start, end)| (number_bits(start), number_bits(end)))
                .collect(),
        }
    }

    /// Whether `key` meets this condition.
    fn holds(&self, key: &Key<'_>) -> bool {
        self.equals(key) != self.negated
    }

    /// Whether `key` equals one of the values.
    fn equals(&self, key: &Key<'_>) -> bool {
        (!key.stated && self.missing)
            || key.text.is_some_and(|text| self.texts.contains(text))
            || key
                .number
                .is_some_and(|n| self.numbers.contains(&number_bits(n)))
            || key.period.is_some_and(|(start, end)| {
                self.periods
                    .contains(&(number_bits(start), number_bits(end)))
            })
    }
}

/// The refusal of a `typeOfLevel` eccodes never gives, with the nearest name
/// when one is near. The names are too many to list, so the refusal counts
/// them. A build without `render` or `analysis` has no nearest-name rule, and
/// names the name alone.
fn unknown_type_of_level(text: &str) -> Error {
    #[cfg(any(feature = "render", feature = "analysis"))]
    let nearest = fieldglass_core::UnknownName::new("typeOfLevel", text, type_of_level::NAMES)
        .suggestion()
        .map(|name| format!("; did you mean {name:?}?"))
        .unwrap_or_default();
    #[cfg(not(any(feature = "render", feature = "analysis")))]
    let nearest = "";
    Error::invalid_option(format!(
        "unknown typeOfLevel {:?}{nearest} (not one of the {} names eccodes gives)",
        shown(text),
        type_of_level::NAMES.len(),
    ))
}

/// `text` as a refusal repeats it: its first 64 characters, and `…` when it
/// is longer, so a megabyte sent as a value is not a megabyte of message.
fn shown(text: &str) -> std::borrow::Cow<'_, str> {
    match text.char_indices().nth(64) {
        Some((at, _)) => format!("{}…", &text[..at]).into(),
        None => text.into(),
    }
}

/// `missing`, `MISSING` or `Missing`, the word for a key a message does not
/// state.
fn is_missing(value: &str) -> bool {
    matches!(value, "missing" | "MISSING" | "Missing")
}

/// A finite number as a set key: its bits, with `-0` read as `0`, so two
/// numbers have one key exactly when `==` holds between them.
fn number_bits(n: f64) -> u64 {
    (n + 0.0).to_bits()
}

/// One condition of a [`MessageFilter`]: the key's value is one of these, or
/// none of them (#1071).
///
/// `grib_ls -w` writes the two as `key=a/b` and `key!=a/b`. A value is
/// compared the way `grib_ls` compares it:
///
/// * as text, exactly, case and all, for `abbreviation` and
///   `type_of_level`;
/// * as a number when it reads as one and the key has a number, so `10.0`
///   is the level `10` and `6` the step of a message 6 hours out. An integer,
///   a decimal or an exponent reads as a number; `inf` and `NaN` do not. A
///   `step` may end in `h`, `m` or `s`;
/// * for `step` alone, as a period when it reads as two numbers joined by
///   `-`, as eccodes' `stepRange` is written: `0-6` is the period from hour 0
///   to hour 6. A field at an instant has no period, and neither has a
///   period that starts where it ends, which eccodes writes as one number;
/// * `missing` (or `MISSING`, or `Missing`) is also a message that states no
///   value for the key: for `abbreviation` and `step`, [`MessageInfo`]'s
///   field is `null` ([`MessageInfo::forecast_hours`] for `step`), and for
///   `type_of_level` and `level`, the message has no surface or no value
///   for it ([`MessageFilter::level`] says which).
///
/// A message that states no value for a key never equals a value, so `oneOf`
/// does not keep it and `noneOf` does. eccodes 2.34.1 differs there for a key
/// it computes as a number: it reads a key it cannot get as 0, and a GRIB1
/// surface's level octets, or a GRIB2 surface coded missing, as the level 0.
///
/// **On the wire** it is an object of one key, `{ "oneOf": [...] }` or
/// `{ "noneOf": [...] }`. Every value is text, numbers included, as on the
/// `grib_ls` command line. A condition with no values, or with an empty one,
/// is refused as `invalid_option`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub enum KeyCondition {
    /// The key's value is one of these: `key=a/b`.
    OneOf(Vec<String>),
    /// The key's value is none of these: `key!=a/b`.
    NoneOf(Vec<String>),
}

impl KeyCondition {
    /// The key is one of `values`: `key=a/b`.
    #[must_use]
    pub fn one_of<S: Into<String>>(values: impl IntoIterator<Item = S>) -> Self {
        Self::OneOf(values.into_iter().map(Into::into).collect())
    }

    /// The key is none of `values`: `key!=a/b`.
    #[must_use]
    pub fn none_of<S: Into<String>>(values: impl IntoIterator<Item = S>) -> Self {
        Self::NoneOf(values.into_iter().map(Into::into).collect())
    }

    fn values(&self) -> &[String] {
        match self {
            Self::OneOf(values) | Self::NoneOf(values) => values,
        }
    }
}

/// What one message states for one key.
struct Key<'a> {
    /// The key as text.
    text: Option<&'a str>,
    /// The key as a number, when it has one.
    number: Option<f64>,
    /// The key as a period from one hour to another, for a step that covers
    /// one.
    period: Option<(f64, f64)>,
    /// Whether the message states the key at all.
    stated: bool,
}

impl<'a> Key<'a> {
    /// A key that is text alone.
    fn text(text: Option<&'a str>) -> Self {
        Self {
            text,
            number: None,
            period: None,
            stated: text.is_some(),
        }
    }
}

/// `text` as a finite number, when the whole of it reads as one.
fn number(text: &str) -> Option<f64> {
    // Rust reads `inf`, `infinity` and `NaN` as numbers, which `strtod` would
    // too; no message states a level of NaN, and a value that never equals
    // anything is no help, so those stay text.
    text.parse::<f64>().ok().filter(|n| n.is_finite())
}

/// A step value in hours: a number of hours, or a number followed by `h`,
/// `m` or `s`, as eccodes writes a step (`15m`). Worked out as seconds over
/// 3600, as a message's step is, so `20m` equals a 20-minute lead exactly.
fn step_value(text: &str) -> Option<f64> {
    if let Some(hours) = number(text) {
        return Some(hours);
    }
    // By suffix, never by byte index: a value is any text a host sends, and
    // its last character may take more than one byte.
    let (count, seconds) = [('h', 3_600.0), ('m', 60.0), ('s', 1.0)]
        .into_iter()
        .find_map(|(unit, seconds)| Some((text.strip_suffix(unit)?, seconds)))?;
    // `1e3m` would read too, as eccodes' `strtol` would not; the number is
    // the same either way.
    Some(number(count)? * seconds / 3_600.0).filter(|hours| hours.is_finite())
}

/// `text` as a period `a-b` of two values `read` reads, as eccodes writes
/// `stepRange`. The `-` that joins them is the first one after the first
/// character, so the start may be negative.
fn period(text: &str, read: fn(&str) -> Option<f64>) -> Option<(f64, f64)> {
    let at = text.get(1..)?.find('-')? + 1;
    Some((read(&text[..at])?, read(&text[at + 1..])?))
}

/// What a filter reads of a message beyond its [`MessageInfo`]: the codes
/// eccodes' `typeOfLevel`, `level` and an instant's step are worked out from,
/// which the message list only words for display.
#[derive(Debug, Default)]
struct Facts {
    /// eccodes' `typeOfLevel`; `None` with no surface.
    type_of_level: Option<&'static str>,
    /// eccodes' `level`, exactly; `None` when no level is stated.
    level: Option<f64>,
    /// The seconds from the reference time to where the message starts, as
    /// [`MessageInfo::forecast_hours`] places it, before it rounds them.
    lead_seconds: Option<i64>,
}

/// [`Facts`] of a GRIB1 message.
#[cfg(feature = "grib1")]
fn grib1_facts(reader: &fieldglass_grib1::Grib1Reader<super::Bytes>, index: usize) -> Facts {
    let pds = reader.messages()[index].pds();
    let lead_seconds = grib1_lead_seconds(reader, index);
    // eccodes' `level`, and whether it is coded missing (all ones).
    let level = grib1_level_octets(pds);
    let surface = type_of_level::Grib1Surface {
        centre: pds.originating_centre,
        level_type: pds.level_type,
        level,
    };
    Facts {
        type_of_level: Some(type_of_level::grib1(&surface)),
        // A type whose octets FM 92 gives no meaning states no level, as the
        // message list shows none.
        level: grib1_level(pds),
        lead_seconds,
    }
}

/// The seconds from the reference time to where GRIB1 message `index`
/// starts: [`Facts::lead_seconds`], which message groups read too (#2292).
#[cfg(feature = "grib1")]
pub(super) fn grib1_lead_seconds(
    reader: &fieldglass_grib1::Grib1Reader<super::Bytes>,
    index: usize,
) -> Option<i64> {
    let pds = reader.messages()[index].pds();
    match reader.number_included(index).ok() {
        Some(n) => fieldglass_grib1::forecast_seconds_with_number_included(pds, n),
        None => fieldglass_grib1::forecast_seconds(pds),
    }
}

/// eccodes' `level` of a GRIB1 message, exactly: [`Facts::level`], which
/// message groups read too (#2292).
#[cfg(feature = "grib1")]
pub(super) fn grib1_level(pds: &fieldglass_grib1::ProductDefinition) -> Option<f64> {
    grib1_level_octets(pds)
        .filter(|_| fieldglass_grib1::level_value_str(pds).is_some())
        .map(f64::from)
}

/// eccodes' `level` of a GRIB1 message as its octets give it, `None` when
/// coded missing (all ones): the first octet of a layer, both octets of any
/// other level type.
///
/// This is eccodes' reading on purpose, for the message filter, and it is
/// not `fieldglass_grib1::level_coded_missing`, which everything a host
/// shows follows (#2364, ADR 0024): eccodes takes a layer top of 255 as
/// missing even where it is a value, so NCEP's 255 to 0 hPa layer (type
/// 116) has no `level` here while it reads `255 – 0`, with number 255, in
/// the message list and its group.
#[cfg(feature = "grib1")]
fn grib1_level_octets(pds: &fieldglass_grib1::ProductDefinition) -> Option<u16> {
    if grib1_layer(pds.level_type, pds.originating_centre) {
        Some(u16::from(pds.level_value_1)).filter(|&top| top != 0xFF)
    } else {
        Some(u16::from(pds.level_value_1) << 8 | u16::from(pds.level_value_2))
            .filter(|&level| level != 0xFFFF)
    }
}

/// Whether GRIB1 level type `code` is a layer, its PDS octets 11 and 12 two
/// bounds: the layers of FM 92 Code Table 3, which eccodes'
/// `grib1/section.1.def` lists, and NCEP's 236 (ON388 Table 3), a layer
/// between two depths below the ocean surface that eccodes reads as one
/// number.
#[cfg(feature = "grib1")]
pub(super) fn grib1_layer(code: u8, centre: u8) -> bool {
    matches!(
        code,
        101 | 104 | 106 | 108 | 110 | 112 | 114 | 116 | 120 | 121 | 128 | 141
    ) || (centre == 7 && code == 236)
}

/// [`Facts`] of a GRIB2 field.
#[cfg(feature = "grib2")]
fn grib2_facts(message: &fieldglass_grib2::Grib2Message) -> Facts {
    let Some(common) = message.pds().common() else {
        return Facts::default();
    };
    let code = |s: &fieldglass_grib2::FixedSurface| type_of_level::SurfaceCode {
        surface_type: s.surface_type,
        scale_factor: s.scale_factor,
        scaled_value: s.scaled_value,
    };
    let first = code(&common.first_surface);
    let second = code(&common.second_surface);
    let pressure_in_pascals = first.surface_type == 100 && below_one_hectopascal(&first);
    let surface = type_of_level::Grib2Surface {
        centre: message.ids().centre,
        first,
        second,
        pressure_in_pascals,
        coordinate_values: message.pds().num_coordinate_values,
    };
    Facts {
        type_of_level: Some(type_of_level::grib2(&surface)),
        level: grib2_level(
            level_surface(&first, &second),
            pressure_in_pascals,
            matches!(message.ids().production_status, 4 | 5),
        ),
        lead_seconds: grib2_lead_seconds(common),
    }
}

/// The seconds from the reference time to where a GRIB2 field starts:
/// [`Facts::lead_seconds`], which message groups read too (#2292).
#[cfg(feature = "grib2")]
pub(super) fn grib2_lead_seconds(
    common: &fieldglass_grib2::HorizontalProductCommon,
) -> Option<i64> {
    let unit = common.forecast_time_unit;
    match common.forecast_time {
        _ if unit == fieldglass_core::lead_time::MISSING_TIME_UNIT => None,
        0 => Some(0),
        time => {
            fieldglass_grib2::time_range_unit_seconds(unit).and_then(|per| time.checked_mul(per))
        }
    }
}

/// Whether an isobaric surface's stated value is below 1 hPa, which eccodes
/// gives in pascals. `G2Level.cc` switches to pascals when the whole
/// hectopascals are 0 and the scale factor, once applied, is 0: so never for
/// a value or a scale factor coded missing, and for a value of 0 only with a
/// scale factor of 0.
#[cfg(feature = "grib2")]
fn below_one_hectopascal(first: &type_of_level::SurfaceCode) -> bool {
    match (first.scale_factor, first.scaled_value) {
        (None, _) | (_, None) => false,
        (Some(scale), Some(0)) => scale == 0,
        (Some(scale), Some(value)) => {
            level_number(value, i32::from(scale)).is_some_and(|pascals| pascals.abs() < 100.0)
        }
    }
}

/// The surface whose value is eccodes' `level`: the first, except for a
/// layer of soil, snow, sea ice or ocean model levels (both surfaces of type
/// 151, 152, 168 or 114), which eccodes' `template.4.horizontal.def` gives
/// its bottom, the second surface (ECC-854, ECC-1435, ECC-1451, ECC-1462): so
/// ECMWF's soil layer 2 to 3 is `level` 3.
#[cfg(feature = "grib2")]
fn level_surface<'s>(
    first: &'s type_of_level::SurfaceCode,
    second: &'s type_of_level::SurfaceCode,
) -> &'s type_of_level::SurfaceCode {
    if first.surface_type == second.surface_type
        && matches!(first.surface_type, 114 | 151 | 152 | 168)
    {
        second
    } else {
        first
    }
}

/// eccodes' `level` of a GRIB2 surface, exactly: `None` for a surface
/// coded missing (type 255) or a value coded missing.
#[cfg(feature = "grib2")]
fn grib2_level(first: &type_of_level::SurfaceCode, in_pascals: bool, tigge: bool) -> Option<f64> {
    if first.surface_type == 255 {
        return None;
    }
    let value = first.scaled_value?;
    // A scale factor coded missing leaves the value as written, in eccodes.
    let mut exponent = i32::from(first.scale_factor.unwrap_or(0));
    match first.surface_type {
        // Pascals to hectopascals.
        100 if !in_pascals => exponent += 2,
        // SI units to 10^-9 K m2 kg-1 s-1 (GRIB-637), or to PVU for TIGGE,
        // which eccodes does only with a scale factor to change.
        109 if first.scale_factor.is_some() => exponent -= if tigge { 6 } else { 9 },
        _ => {}
    }
    level_number(value, exponent)
}

/// `value` times 10 to the `-exponent`, correctly rounded: written as
/// `<value>e<-exponent>` and read, as a value written in decimal is read, so
/// `9950` with exponent 4 is the same number as the text `0.995`.
#[cfg(feature = "grib2")]
fn level_number(value: i64, exponent: i32) -> Option<f64> {
    number(&format!("{value}e{}", -exponent))
}

/// A message's step as `step` compares it: the hours to its end, and the
/// period it covers, `None` for a field at an instant. The rule is eccodes'
/// `endStep`, described at [`MessageFilter::step`]; an instant is
/// `lead_seconds` in hours.
pub(super) fn step_hours(
    fingerprint: &MessageFingerprint,
    lead_seconds: Option<i64>,
) -> (Option<f64>, Option<(f64, f64)>) {
    match statistical_period(fingerprint) {
        // Exact for any lead a message states: a count of 32 bits of a unit no
        // longer than a day is far inside 2^53 seconds.
        #[allow(clippy::cast_precision_loss)]
        Period::Instant => (lead_seconds.map(|s| s as f64 / 3_600.0), None),
        Period::NoHours => (None, None),
        Period::Hours(start, end) => (Some(end), (start != end).then_some((start, end))),
    }
}

/// What a message's statistic covers, as [`statistical_period`] reads it.
enum Period {
    /// A field at an instant, or a statistic whose step is its forecast time.
    Instant,
    /// A period whose ends have no length in hours, or that names no period
    /// within a run.
    NoHours,
    /// From one hour to another, from the reference time.
    Hours(f64, f64),
}

/// The period a message's statistic covers, as eccodes' `endStep` reads it.
fn statistical_period(fingerprint: &MessageFingerprint) -> Period {
    let hours =
        |ends: Option<(f64, f64)>| ends.map_or(Period::NoHours, |(s, e)| Period::Hours(s, e));
    match fingerprint {
        MessageFingerprint::Grib1 {
            time_unit,
            p1,
            p2,
            time_range,
            ..
        } => {
            if !matches!(time_range, 2..=5) {
                return Period::Instant;
            }
            let unit = grib1_unit_seconds(*time_unit);
            hours(hours_between(
                unit,
                i64::from(*p1),
                unit,
                i64::from(*p2),
                false,
            ))
        }
        MessageFingerprint::Grib2 {
            forecast_time_unit,
            forecast_time,
            statistics,
            ..
        } => {
            // eccodes' `endStep` (G2EndStep.cc): one range adds its length
            // unless it moves the reference time (GRIB-488); of two, the first
            // that moves the forecast time is the period, and with none of
            // them it has no end.
            let range = match statistics.as_slice() {
                [] => return Period::Instant,
                [one] if one.increment_type == Some(1) => return Period::Instant,
                [one] => Some(one),
                several => several.iter().find(|s| s.increment_type == Some(2)),
            };
            hours(range.and_then(|range| {
                hours_between(
                    grib2_unit_seconds((*forecast_time_unit)?),
                    (*forecast_time)?,
                    grib2_unit_seconds(range.length_unit),
                    i64::from(range.length),
                    true,
                )
            }))
        }
    }
}

/// A start and an end in hours from the reference time: the start `start`
/// units of `start_unit` seconds, and the end `end` units of `end_unit`
/// seconds, counted from the start when `end_after_start`. A count of 0 is no
/// time in any unit; any other count of a unit with no length in seconds has
/// no hours.
fn hours_between(
    start_unit: Option<i64>,
    start: i64,
    end_unit: Option<i64>,
    end: i64,
    end_after_start: bool,
) -> Option<(f64, f64)> {
    let seconds = |unit: Option<i64>, count: i64| match count {
        0 => Some(0),
        _ => count.checked_mul(unit?),
    };
    let start = seconds(start_unit, start)?;
    let mut end = seconds(end_unit, end)?;
    if end_after_start {
        end = start.checked_add(end)?;
    }
    // Exact for any period a message states: §4 counts in 32 bits, and a
    // 32-bit count of a unit no longer than a day is far inside 2^53 seconds.
    #[allow(clippy::cast_precision_loss)]
    Some((start as f64 / 3_600.0, end as f64 / 3_600.0))
}

/// One GRIB1 time unit (ON388 Table 4) in seconds. No GRIB1 message exists
/// without the `grib1` feature, so without it nothing asks.
fn grib1_unit_seconds(unit: u8) -> Option<i64> {
    #[cfg(feature = "grib1")]
    return fieldglass_grib1::time_range_unit_seconds(unit);
    #[cfg(not(feature = "grib1"))]
    {
        let _ = unit;
        None
    }
}

/// One GRIB2 time unit (Code Table 4.4) in seconds, as
/// [`grib1_unit_seconds`] is for GRIB1.
fn grib2_unit_seconds(unit: u8) -> Option<i64> {
    #[cfg(feature = "grib2")]
    return fieldglass_grib2::time_range_unit_seconds(unit);
    #[cfg(not(feature = "grib2"))]
    {
        let _ = unit;
        None
    }
}

/// The variable `name` names among `variables`, as [`Session::variable`]
/// finds it (#1071), or the refusal of the array of `left_out` it names
/// (#2729).
///
/// Not advertised API: it exists for a host that lists variables without a
/// `Session`, as the Node addon lists a NetCDF file's, so that it finds one
/// by the same rule over the same [`VariableInfo`] list.
///
/// `left_out` is the container's [`ArraySource::left_out`] list. A name is
/// looked up among the variables and those arrays together, by the one rule,
/// so a name the file holds is never called absent because this build could
/// not read it.
///
/// # Errors
///
/// The entry's [`LeftOut::refusal`], converted as every reader error is
/// (`unsupported`, or `decode` for an array whose metadata is damaged), when
/// `name` names an array of `left_out`; [`Error::NoSuchVariable`] when it
/// names neither a variable nor such an array; and
/// [`Error::AmbiguousVariable`] when `name` is the last part of more than one
/// of their paths and the whole of none.
///
/// [`ArraySource::left_out`]: fieldglass_core::ArraySource::left_out
#[doc(hidden)]
pub fn variable_named(
    variables: &[VariableInfo],
    left_out: &[LeftOut],
    name: &str,
) -> Result<VariableInfo, Error> {
    /// One name the lookup can land on: a variable, or an array the
    /// container left out, which is refused for its cause.
    enum Named<'a> {
        Listed(&'a VariableInfo),
        LeftOut(&'a LeftOut),
    }
    impl Named<'_> {
        fn name(&self) -> &str {
            match self {
                Named::Listed(v) => &v.name,
                Named::LeftOut(l) => &l.name,
            }
        }
        fn found(&self) -> Result<VariableInfo, Error> {
            match self {
                Named::Listed(v) => Ok((*v).clone()),
                Named::LeftOut(l) => Err(Error::from(l.refusal())),
            }
        }
    }
    // The variables first, so a candidate list names them in the order
    // `Session::variables` does, and then what was left out, in its order.
    let named: Vec<Named<'_>> = variables
        .iter()
        .map(Named::Listed)
        .chain(left_out.iter().map(Named::LeftOut))
        .collect();
    // A leading `/` is the root: `/t2m` is a `t2m` at the root and nothing
    // else, as a path from the root names one array in HDF5 and Zarr.
    let (wanted, anchored) = match name.strip_prefix('/') {
        Some(rest) => (rest, true),
        None => (name, false),
    };
    let path = |n: &Named<'_>| -> String {
        let whole = n.name();
        whole.strip_prefix('/').unwrap_or(whole).to_string()
    };
    // A variable's whole name is that variable, whatever else ends in it: the
    // names a list holds are unique, so `variable(v.name)` is always `v`.
    if let Some(exact) = named.iter().find(|n| path(n) == wanted) {
        return exact.found();
    }
    if anchored {
        return Err(Error::no_such_variable(name));
    }
    let suffix = format!("/{wanted}");
    let mut matches = named
        .iter()
        .filter(|n| !wanted.is_empty() && path(n).ends_with(&suffix));
    match (matches.next(), matches.next()) {
        (None, _) => Err(Error::no_such_variable(name)),
        (Some(one), None) => one.found(),
        (Some(first), Some(second)) => {
            let candidates = [first, second]
                .into_iter()
                .chain(matches)
                .map(|n| n.name().to_string())
                .collect();
            Err(Error::ambiguous_variable(name, candidates))
        }
    }
}

impl Session {
    /// The messages `filter` keeps, by index, in file order (#1071).
    ///
    /// Every message it keeps, never one picked from several: when a short
    /// name, level and step do not single out one field, the caller sees all
    /// of them. An ensemble's members, a probability field's thresholds and a
    /// chemistry field's constituents can differ in nothing a filter reads,
    /// and each is its own entry here. Empty when nothing matches. See
    /// [`MessageFilter`] for what each key is compared with.
    ///
    /// Reads each message's metadata as [`Session::message`] does, and
    /// decodes nothing.
    ///
    /// # Errors
    ///
    /// [`Error::WrongAddressing`] for an array dataset, which holds variables:
    /// call [`Session::variable`]. A BUFR file's refusal names
    /// `report_messages`. [`Error::InvalidOption`] for a condition
    /// that lists no values, or an empty one; a `level` that is not a number;
    /// a `step` that is not a step or a period; and a `typeOfLevel` eccodes
    /// never gives. A value `missing` is never refused. A failure of the source reading a GRIB1 message's data section header or
    /// PDS extension, as [`Session::message`] reads them, is that failure
    /// (#2512): [`Error::ShortRead`], [`Error::NotFetched`],
    /// [`Error::Canceled`], or [`Error::Decode`] for an I/O error.
    pub fn find_messages(&self, filter: &MessageFilter) -> Result<Vec<u32>, Error> {
        match self.addressing() {
            Addressing::Variables => {
                return Err(wrong_addressing(
                    Addressing::Variables,
                    "find_messages",
                    "variable",
                ));
            }
            // A BUFR file's messages are reports, which no filter of field
            // keys reads (#1997).
            Addressing::Features => {
                return Err(wrong_addressing(
                    Addressing::Features,
                    "find_messages",
                    "report_messages",
                ));
            }
            _ => {}
        }
        filter.check()?;
        let filter = filter.compile();
        let mut kept = Vec::new();
        for index in 0..self.count() {
            let message = self.message_called(index, "find_messages")?;
            if filter.keeps(&message, &self.filter_facts(index)) {
                kept.push(index);
            }
        }
        Ok(kept)
    }

    /// [`Facts`] of message `index`, which [`Session::message_called`] has
    /// range-checked.
    fn filter_facts(&self, index: u32) -> Facts {
        let i = index as usize;
        match &self.reader {
            #[cfg(feature = "grib1")]
            super::Reader::Grib1(r) => grib1_facts(r, i),
            #[cfg(feature = "grib2")]
            super::Reader::Grib2(r) => grib2_facts(&r.messages()[i]),
            // A variable dataset has no messages to filter.
            #[allow(unreachable_patterns)]
            _ => {
                let _ = i;
                Facts::default()
            }
        }
    }

    /// The variable called `name`, as [`Session::variables`] lists it (#1071).
    ///
    /// `name` is a variable's whole name, path-qualified for a nested group
    /// (`forecast/t2m`), or the end of one: its last part (`t2m`) or any
    /// trailing run of its parts. A variable's whole name always finds it,
    /// even when another variable's path ends in it. The end of a name finds
    /// a variable only when one variable ends in it: when `t2m` is both
    /// `analysis/t2m` and `forecast/t2m`, neither is picked, and the refusal
    /// names both. A name that starts with `/` is a path from the root and
    /// never the end of a longer one: `/t2m` is a `t2m` at the root and not
    /// `forecast/t2m`, and `/forecast/t2m` is `forecast/t2m`. Names are
    /// compared exactly, case and all.
    ///
    /// Only the variables [`Session::variables`] lists are found: a
    /// coordinate, or an array of fewer than two dimensions, is not one. An
    /// array the file holds and this build left out, one
    /// [`Session::left_out`] lists, is named by the same rule and refused
    /// for its cause, as a read of it is (#2729).
    ///
    /// # Errors
    ///
    /// For a name of an array [`Session::left_out`] lists, the refusal a
    /// read of that array gives: [`Error::Unsupported`] for what this build
    /// does not read, or [`Error::Decode`] for an array whose metadata is
    /// damaged, with the reader's reason. [`Error::NoSuchVariable`] when no
    /// variable and no such array is called `name`,
    /// [`Error::AmbiguousVariable`] when its end names several and its whole
    /// names none, and [`Error::WrongAddressing`] for a message stream: call
    /// [`Session::find_messages`]. A BUFR file's refusal names
    /// `report_elements`.
    pub fn variable(&self, name: &str) -> Result<VariableInfo, Error> {
        match self.addressing() {
            Addressing::Messages => {
                return Err(wrong_addressing(
                    Addressing::Messages,
                    "variable",
                    "find_messages",
                ));
            }
            // A BUFR file's elements are found by descriptor and rank (#1997).
            Addressing::Features => {
                return Err(wrong_addressing(
                    Addressing::Features,
                    "variable",
                    "report_elements",
                ));
            }
            _ => {}
        }
        variable_named(&self.variables(), &self.left_out_entries(), name)
    }

    /// The container's [`ArraySource::left_out`] entries, which a name lookup
    /// refuses for their cause: empty for a message stream.
    ///
    /// [`ArraySource::left_out`]: fieldglass_core::ArraySource::left_out
    fn left_out_entries(&self) -> Vec<LeftOut> {
        match &self.reader {
            #[cfg(any(feature = "netcdf", feature = "zarr", feature = "geotiff"))]
            super::Reader::Arrays(a) => a.source.left_out(),
            #[allow(unreachable_patterns)]
            _ => Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    #[cfg(feature = "grib1")]
    use super::grib1_layer;
    #[cfg(feature = "grib2")]
    use super::{grib2_level, level_surface, type_of_level};
    use super::{number, period, step_value};

    /// A period is two numbers joined by the first `-` after the first
    /// character, so a start before the reference time reads; nothing that
    /// reads as a number also reads as a period.
    #[test]
    fn a_period_is_two_numbers_and_may_start_negative() {
        let period = |text| period(text, number);
        assert_eq!(period("0-6"), Some((0.0, 6.0)));
        assert_eq!(period("-6-0"), Some((-6.0, 0.0)));
        assert_eq!(period("1.5-3"), Some((1.5, 3.0)));
        assert_eq!(period("0--6"), Some((0.0, -6.0)));
        for text in ["6", "-6", "1e-5", "0-", "a-b", "0-6h", "-", ""] {
            assert_eq!(period(text), None, "{text:?}");
        }
        for text in ["6", "-6", "1e-5", "6.0"] {
            assert!(number(text).is_some(), "{text}");
        }
    }

    /// Potential vorticity of 2 x 10^-6 K m2 kg-1 s-1 is eccodes' `level`
    /// 2000 (10^-9 units, GRIB-637), and 2 PVU for a TIGGE message
    /// (production status 4 or 5), as `G2Level.cc` reads them. No committed
    /// fixture is TIGGE, so the arm is held here.
    #[cfg(feature = "grib2")]
    #[test]
    fn potential_vorticity_is_in_pvu_for_tigge() {
        let pv = type_of_level::SurfaceCode {
            surface_type: 109,
            scale_factor: Some(6),
            scaled_value: Some(2),
        };
        assert_eq!(grib2_level(&pv, false, false), Some(2000.0));
        assert_eq!(grib2_level(&pv, false, true), Some(2.0));
        let unscaled = type_of_level::SurfaceCode {
            scale_factor: None,
            ..pv
        };
        assert_eq!(grib2_level(&unscaled, false, true), Some(2.0));
        assert_eq!(grib2_level(&unscaled, false, false), Some(2.0));
    }

    /// eccodes' `level` is a layer's second surface only when both surfaces
    /// are one of the four types that read down from the top (soil, snow,
    /// sea ice, ocean model levels); a lone surface, or a layer from one
    /// such type to another, is its first.
    #[cfg(feature = "grib2")]
    #[test]
    fn a_layer_is_read_by_its_bottom_only_within_one_type() {
        let surface = |surface_type| type_of_level::SurfaceCode {
            surface_type,
            scale_factor: Some(0),
            scaled_value: Some(1),
        };
        for (first, second, bottom) in [
            (151, 151, true),
            (152, 152, true),
            (168, 168, true),
            (114, 114, true),
            (151, 255, false),
            (151, 152, false),
            (152, 151, false),
            (106, 106, false),
            (100, 100, false),
        ] {
            let (a, b) = (surface(first), surface(second));
            assert!(
                std::ptr::eq(level_surface(&a, &b), if bottom { &b } else { &a }),
                "{first} to {second}"
            );
        }
    }

    /// NCEP's GRIB1 level type 236 is a layer between two depths below sea
    /// level in ON388 Table 3, so `level` is its top octet, as for the
    /// layers eccodes lists. Another center's 236 is not one.
    #[cfg(feature = "grib1")]
    #[test]
    fn ncep_236_is_a_layer() {
        assert!(grib1_layer(236, 7));
        assert!(!grib1_layer(236, 98));
        assert!(grib1_layer(112, 98));
        assert!(!grib1_layer(100, 7));
    }

    /// A step may end in a unit, as eccodes writes one; the hours are
    /// seconds over 3600, as a message's step is.
    #[test]
    fn a_step_may_end_in_a_unit() {
        assert_eq!(step_value("6"), Some(6.0));
        assert_eq!(step_value("6h"), Some(6.0));
        assert_eq!(step_value("30m"), Some(0.5));
        assert_eq!(step_value("20m"), Some(1_200.0 / 3_600.0));
        assert_eq!(step_value("90s"), Some(0.025));
        assert_eq!(step_value("-15m"), Some(-0.25));
        for text in [
            "", "m", "6d", "6 m", "6hm", "NaNm", "infh", "1e308h", "-1e308h",
        ] {
            assert_eq!(step_value(text), None, "{text:?}");
        }
        assert_eq!(period("15m-45m", step_value), Some((0.25, 0.75)));
        assert_eq!(period("0-6h", step_value), Some((0.0, 6.0)));
        // Text ending in a character of more than one byte reads as nothing,
        // and does not panic.
        for text in ["1é", "é", "€", "6日", "0-é", "é-6", "-€"] {
            assert_eq!(step_value(text), None, "{text:?}");
            assert_eq!(period(text, step_value), None, "{text:?}");
        }
    }
}

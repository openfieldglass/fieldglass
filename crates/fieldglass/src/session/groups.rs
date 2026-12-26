//! A GRIB file's messages grouped into hypercubes (#2292).
//!
//! A GRIB file is a flat list of messages, and a forecast file holds the same
//! parameter many times: temperature at 41 pressure levels, wind at a dozen
//! heights, every member of an ensemble. [`Session::message_groups`] puts the
//! messages that differ only in their level, forecast step, ensemble member
//! or reference time into one group, so a host lists one row per parameter
//! and level type and steps through the rest with sliders, as cfgrib and
//! xarray present GRIB. The rule lives here once, and every host reads it
//! through `Session`.
//!
//! **What keeps two messages apart** is every code below, compared as the
//! message writes it, never a name a table gives it:
//!
//! | | GRIB2 | GRIB1 |
//! |---|---|---|
//! | who wrote it | §1 center and sub-center, and the generating process (§4 octets 12 and 14) | PDS center, sub-center and generating process (octets 5, 26, 6) |
//! | what kind of data | §1 production status, type of data and significance of the reference time (octets 20, 21, 12) | the time-range indicator (octet 21) |
//! | the parameter | discipline, category and number; for a local category or number, the local tables version (§1 octet 11) | table version and parameter (octets 4 and 9) |
//! | the level type | both fixed surface types (a layer is not a level); 2 m and 10 m above ground, below | the level type (octet 10); 2 m and 10 m above ground, below |
//! | the product | the product template, and the octets of it the reader does not read into fields: a probability's type and limits, a percentile, a spatial process, a constituent | the PDS extension from octet 29, with the ensemble member's number and the ensemble size cleared |
//! | the ensemble | the type of ensemble forecast (Code Table 4.6) of a member, the derived forecast (Code Table 4.7) of a mean or spread | as the extension states it |
//! | the time | each statistical process, its period (below) and its increment | the time-range indicator, 0 and 10 as one; for a statistic over P1 to P2 (codes 2 to 5) its period (below); P2 for any other code but 0, 1 and 10, with the time unit; N (octets 22-23) |
//! | the grid | every octet of §3 after its header | every octet of the GDS, or the predefined grid number |
//!
//! **Two exceptions** follow how eccodes and cfgrib name parameters:
//!
//! - **2 m and 10 m above ground** (GRIB2 surface type 103 with no second
//!   surface, GRIB1 level type 105) are groups of their own, as `2t`, `2d`,
//!   `2r`, `10u` and `10v` are, while every other height above ground (80 m,
//!   100 m) shares one group with a level slider (owner decision on #2292,
//!   2026-12-17).
//! - **A statistic's period.** One that starts at the reference time (a
//!   GRIB2 forecast time of 0 with one statistical process, a GRIB1 P1 of 0)
//!   is a running total, and its length is not part of the key, so 0–24 h,
//!   0–27 h and 0–30 h form one group along the forecast. Any other is a
//!   window, kept apart by its length in seconds, so 18–24 h and 24–30 h
//!   form a `6h` group. A window that starts at the reference time (0–6 h)
//!   joins the windows of its length when no running total of its kind
//!   ends later, so 0–6, 6–12 and 12–18 h are one series, for every run and
//!   member; beside longer running totals (0–12, 0–18 h) it stays with
//!   them.
//!
//! **The forecast coordinate** is the seconds from the reference time to
//! where the message ends (an instant's lead, a statistic's end), whatever
//! unit or code wrote it: +24 h and +1440 min are one value, and GRIB1's
//! time-range indicators 0 and 10 too. A lead in a unit with no fixed number
//! of seconds (a month) is compared as written, with its unit. A unit coded
//! missing is still a group of its own.
//!
//! **What varies inside a group** are its dimensions, each only when it has
//! more than one value: the ensemble member, the reference time, the
//! forecast step and the level, in that order, cfgrib's (`number`, `time`,
//! `step`, then the level). A group is not always full: a cell no message
//! fills is not listed, and nothing is made up for it.
//!
//! **Nothing is merged on a guess.** A message whose parameter, level type,
//! level, time unit, statistical process or grid is coded missing, or that
//! the reader cannot read far enough to say, is a group of its own and says
//! why. So is a message that would land on a cell another message of its
//! group already holds: two messages the codes above cannot tell apart are
//! listed separately rather than one hidden behind the other.
//!
//! Built from what the scan read: nothing is decoded.

#[cfg(any(feature = "grib1", feature = "grib2"))]
use std::collections::HashMap;

use super::{Session, wrong_addressing};
use crate::api::{Addressing, api_type};
use crate::error::Error;

api_type! {
    /// Messages of one GRIB file that differ only in their level, forecast
    /// step, ensemble member or reference time: one parameter at one level
    /// type, which a host lists as one row and steps through with sliders
    /// (#2292). [`crate::Session::message_groups`] lists them.
    ///
    /// The messages are [`cells`](Self::cells), each a message index a host
    /// decodes as it does any other. A message that cannot be grouped is a
    /// group of one, with [`not_grouped`](Self::not_grouped) saying why.
    #[serde(rename_all = "camelCase")]
    #[cfg_attr(feature = "schema", schemars(rename_all = "camelCase"))]
    pub struct MessageGroup {
        /// Names the group among the file's groups, for a host to keep in a
        /// saved view: 16 hex digits, a hash of the codes its messages share
        /// in a versioned byte encoding. In the same build, a group's id
        /// does not change with the order of the messages or of the grids in
        /// the file, except for a group of one that is not grouped and on a
        /// hash collision, both below.
        ///
        /// A group of one that is not grouped adds `-` and its message's
        /// index, so its id moves with that message. Where its codes were
        /// read, the hash is that of the group it would have joined: of two
        /// messages that would take the same cell, such as two exact copies,
        /// the first in the file is grouped and keeps the plain id, and the
        /// other gains `-` and its index. That
        /// group may since have moved into a series of windows, under the
        /// series' id, so the prefix need not be another listed id. Two
        /// groups of one listing never share an id: on a hash collision the
        /// later gains `-` and its first message's index.
        ///
        /// Another version may give other ids, so a host that finds no group
        /// by a saved id falls back to the message it saved.
        pub id: String,
        /// The group as a list shows it: the parameter, then the level (its
        /// type when the level is a dimension, else the one level), then
        /// whatever else keeps it apart from a group with the same two, such
        /// as `Positively perturbed forecast`, `probability above 0.254`,
        /// the one member, `0–24h accum` or `accumulation since the start`.
        /// Where groups would still read alike, each gains in words the
        /// first code that keeps them apart: `grid 2`, `process 81`,
        /// `analysis`. A group that is not grouped ends with its message.
        /// Joined by ` · `. Worded for display; it may be reworded.
        pub label: String,
        /// The parameter's name, as [`crate::MessageInfo::parameter`] gives
        /// it for every message of the group.
        pub parameter: Option<String>,
        /// The parameter's short name, as
        /// [`crate::MessageInfo::abbreviation`] gives it.
        pub abbreviation: Option<String>,
        /// The parameter's units, as [`crate::MessageInfo::units`] gives them.
        pub units: Option<String>,
        /// The level type, as [`crate::MessageInfo::level_type`] gives it for
        /// every message of the group.
        pub level_type: Option<String>,
        /// [`level_type`](Self::level_type) in the unit the group's labels
        /// and level numbers state, as
        /// [`crate::MessageInfo::display_level_type`] gives it for every
        /// message of the group (#2328): for the three GRIB2 types Code
        /// Table 4.5 states in pascals (a mixed-layer parcel's departure
        /// level, type 18, an isobaric surface, 100, and a pressure
        /// difference from the ground, 108), its `(Pa)` reads `(hPa)`, so
        /// `"Isobaric surface (Pa)"` is `"Isobaric surface (hPa)"`, and for
        /// a GRIB1 level Code Table 3 states in pascals or kilopascals at
        /// the message's center (for example an isobaric surface in Pa,
        /// type 210 from ECMWF, or a layer between two isobaric levels in
        /// kPa, 101) its `(Pa)` or `(kPa)` does, and for one it states in
        /// hectometres or decametres (types 104 and 106, and NCEP's 236)
        /// its `(hm)` or `(dam)` reads `(m)` (#2497). A GRIB2 potential
        /// vorticity surface (type 109) reads in PVU, its `(K m² kg⁻¹ s⁻¹)` reading
        /// `(PVU)` (#2427). Every other level type is `level_type`
        /// unchanged. `None` exactly when `level_type` is.
        pub display_level_type: Option<String>,
        /// What varies across the group, each with two or more values, in
        /// the order member, reference time, forecast, level, leaving out any
        /// that does not vary. Empty for a group of one message.
        pub dimensions: Vec<GroupDimension>,
        /// What every message of the group shares, among the four: each with
        /// its one value, in the same order. A message that states no level
        /// (a surface, or the whole atmosphere) or names no ensemble member
        /// has no level or member here or in `dimensions`.
        pub fixed: Vec<GroupDimension>,
        /// One per message of the group, in the order of their positions:
        /// along the first dimension, then the second, and so on. Only the
        /// cells a message fills are listed.
        pub cells: Vec<GroupCell>,
        /// Why the group's one message was not grouped with others, or `None`
        /// for a group the rule formed, of any size. Worded for display; it
        /// may be reworded.
        pub not_grouped: Option<String>,
    }

    /// One of the four ways the messages of a [`MessageGroup`] can differ.
    ///
    /// A host should keep a fallback, since a later release may add a kind.
    #[derive(Eq, Copy, Hash)]
    #[serde(rename_all = "snake_case")]
    pub enum GroupDimensionKind {
        /// The ensemble member (the perturbation number).
        Member,
        /// The reference time (the analysis time of the run).
        ReferenceTime,
        /// The forecast step, or the period of a statistic.
        Forecast,
        /// The level, or the layer.
        Level,
    }

    /// The values a [`MessageGroup`] holds along one dimension, in order.
    #[serde(rename_all = "camelCase")]
    #[cfg_attr(feature = "schema", schemars(rename_all = "camelCase"))]
    pub struct GroupDimension {
        /// Which dimension.
        pub kind: GroupDimensionKind,
        /// Its values, in order: members by number, reference times from the
        /// earliest, forecasts by where they end, and levels by value, a
        /// layer by its first surface then its second, from the highest
        /// pressure on a pressure level or a layer between two (as cfgrib
        /// orders them) and from the lowest value on any other. A GRIB1
        /// value is the one its label reads, so a layer whose bounds Code
        /// Table 3 counts down from a constant (121 and 141 from 1100 hPa,
        /// 114 from 475 K) is ordered by that, not by its octets.
        pub values: Vec<GroupValue>,
    }

    /// One value along a [`GroupDimension`].
    #[serde(rename_all = "camelCase")]
    #[cfg_attr(feature = "schema", schemars(rename_all = "camelCase"))]
    pub struct GroupValue {
        /// The value as a slider shows it: `member 7`, `2026-12-16 00:00
        /// UTC`, `+24h` or `18–24h accum` as
        /// [`crate::MessageInfo::forecast`] words it, `850 hPa`. Worded for
        /// display; it may be reworded.
        pub label: String,
        /// The value as a number, where it has one: the member's number; the
        /// hours from the reference time to where the forecast ends (an
        /// instant's lead, a statistic's end); for a level, GRIB2's first
        /// surface in the unit its label states, so in hectopascals on each
        /// type Code Table 4.5 states in pascals (a mixed-layer parcel's
        /// departure level, type 18, an isobaric surface, 100, and a
        /// pressure difference from the ground, 108) and in PVU on a
        /// potential vorticity surface (109, stated in K m² kg⁻¹ s⁻¹, so 2
        /// for 2 × 10⁻⁶; #2427), and GRIB1's level, a
        /// layer's top, as its label reads it, in the label's unit (#2364):
        /// so in hectopascals on a level Code Table 3 states in pascals or
        /// kilopascals at the message's center (for example type 210 from
        /// ECMWF, or 101), in metres on one it states in hectometres or
        /// decametres (300 for a type 106 layer whose top octet is 3, and 30
        /// for NCEP's 236 with the same octet; #2497), `0.99` for sigma
        /// 9900 (type 107, in ten thousandths), and `1000` for a type 121 layer whose top octet is
        /// 100 (1100 hPa minus it). Not eccodes' `level`, which is the
        /// octets, and which a message filter compares. So along a level
        /// dimension the numbers run in the order of the labels.
        /// `None`
        /// for a reference time, a forecast whose end is not a whole number
        /// of seconds from the reference time (a step in months), and a
        /// level with no value, a GRIB1 level coded missing among them
        /// (0xFFFF, or a layer's bounds 0xFF, or one where 255 is no value
        /// that bound can take; #2364).
        pub number: Option<f64>,
        /// For a reference time, the time as RFC 3339, as
        /// [`crate::MessageInfo::reference_time`] gives it. `None` for the
        /// other kinds.
        pub time: Option<String>,
    }

    /// One message of a [`MessageGroup`], and where it sits.
    #[serde(rename_all = "camelCase")]
    #[cfg_attr(feature = "schema", schemars(rename_all = "camelCase"))]
    pub struct GroupCell {
        /// The message's index, which every message call takes.
        pub message: u32,
        /// Its position along each of the group's
        /// [`dimensions`](MessageGroup::dimensions), in their order, as an
        /// index into that dimension's values. Empty when the group has no
        /// dimension.
        pub at: Vec<u32>,
        /// When what the message describes is valid, as RFC 3339: the
        /// reference time plus the forecast value's `number` of hours, so the
        /// end of a statistic's period. `None` when that value has no number,
        /// or the reference time is not a date.
        pub valid_time: Option<String>,
    }
}

impl Session {
    /// The file's messages grouped into hypercubes (#2292): one
    /// [`MessageGroup`] per parameter and level type, with the levels,
    /// forecast steps, ensemble members and reference times it holds as its
    /// dimensions. See the module documentation for the rule.
    ///
    /// Every message is in exactly one group. The groups are in the order of
    /// their first message. Built from the codes the scan read; nothing is
    /// decoded.
    ///
    /// # Errors
    ///
    /// [`Error::WrongAddressing`] for a container of variables or of reports,
    /// which hold no messages to group. A failure of the source reading what
    /// the scan did not keep (a GRIB1 message's GDS and PDS extension, the
    /// §3 of a GRIB2 grid whose template has resolution and component
    /// flags) is that failure
    /// (#2512): [`Error::ShortRead`], [`Error::NotFetched`],
    /// [`Error::Canceled`], or [`Error::Decode`] for an I/O error.
    pub fn message_groups(&self) -> Result<Vec<MessageGroup>, Error> {
        match self.addressing() {
            Addressing::Variables => Err(wrong_addressing(
                Addressing::Variables,
                "message_groups",
                "variables",
            )),
            Addressing::Features => Err(wrong_addressing(
                Addressing::Features,
                "message_groups",
                "report_messages",
            )),
            Addressing::Messages => {
                #[cfg(any(feature = "grib1", feature = "grib2"))]
                return rule::groups(self);
                // A build with no GRIB reader opens no message container.
                #[cfg(not(any(feature = "grib1", feature = "grib2")))]
                Ok(Vec::new())
            }
        }
    }
}

#[cfg(any(feature = "grib1", feature = "grib2"))]
mod rule {
    use std::cmp::Ordering;

    use fieldglass_core::GridFingerprint;
    use fieldglass_core::cf::time::{Calendar, CfTime};

    #[cfg(feature = "grib2")]
    use super::super::grib2_display_shift;
    use super::super::{LevelCodes, Reader, level_label_of};
    use super::{GroupCell, GroupDimension, GroupDimensionKind, GroupValue, HashMap, MessageGroup};
    use crate::api::MessageFingerprint;
    use crate::error::Error;
    use crate::session::Session;
    use crate::session::lookup;

    /// The version of the key's byte encoding. A change to what the key holds
    /// or how it is written changes this byte, and so every id.
    const KEY_VERSION: u8 = 1;

    /// Everything that keeps two messages apart, written as bytes: a version
    /// byte, the edition, then each code the rule compares as a
    /// length-prefixed field in a fixed order. Two messages are in one group
    /// when their keys are equal, and a group's id is a hash of its key, so
    /// the id depends on this encoding alone and not on any Rust type's
    /// layout or `Debug` text.
    #[derive(Debug, Clone, PartialEq, Eq, Hash)]
    struct Key(Vec<u8>);

    impl Key {
        fn new(edition: u8) -> Self {
            Self(vec![KEY_VERSION, edition])
        }

        /// One field: its length as four octets, then its octets.
        fn field(&mut self, bytes: &[u8]) -> &mut Self {
            let len = u32::try_from(bytes.len()).unwrap_or(u32::MAX);
            self.0.extend_from_slice(&len.to_be_bytes());
            self.0.extend_from_slice(bytes);
            self
        }

        fn u8(&mut self, v: u8) -> &mut Self {
            self.field(&[v])
        }

        fn u16(&mut self, v: u16) -> &mut Self {
            self.field(&v.to_be_bytes())
        }

        fn u32(&mut self, v: u32) -> &mut Self {
            self.field(&v.to_be_bytes())
        }

        fn i64(&mut self, v: i64) -> &mut Self {
            self.field(&v.to_be_bytes())
        }

        /// An optional value: an empty field for `None`.
        fn opt(&mut self, v: Option<&[u8]>) -> &mut Self {
            match v {
                None => self.field(&[]),
                Some(bytes) => {
                    // A tag, so `Some` of no octets differs from `None`.
                    let mut tagged = vec![1];
                    tagged.extend_from_slice(bytes);
                    self.field(&tagged)
                }
            }
        }

        fn id(&self) -> String {
            String::from(GridFingerprint::of(&self.0))
        }
    }

    /// How long a statistic runs, as the key compares it.
    #[derive(Debug, Clone, Copy)]
    enum Length {
        /// From the reference time to the forecast's end: a running total,
        /// whose length is where it ends, so it is the forecast coordinate
        /// and not part of the key.
        FromStart,
        /// A window of this many seconds.
        Seconds(i64),
        /// A length whose unit has no fixed number of seconds (a month), as
        /// written.
        Written(u8, u32),
    }

    impl Length {
        fn write(self, key: &mut Key) {
            match self {
                Self::FromStart => key.u8(0),
                Self::Seconds(s) => key.u8(1).i64(s),
                Self::Written(unit, length) => key.u8(2).u8(unit).u32(length),
            };
        }
    }

    /// Where a message sits in its group.
    #[derive(Debug, Clone, PartialEq, Eq, Hash)]
    struct Coords {
        member: Option<u8>,
        reference: String,
        forecast: ForecastId,
        level: Option<LevelId>,
    }

    /// A forecast's place on its axis: the seconds from the reference time to
    /// where it ends, whatever unit or time-range code wrote it; as written,
    /// with its unit, when its end has no number of seconds.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
    enum ForecastId {
        Seconds(i64),
        Written(u8, i64),
    }

    /// A level as written, reduced so one value has one spelling.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
    enum LevelId {
        #[cfg(feature = "grib1")]
        Grib1([u8; 2]),
        #[cfg(feature = "grib2")]
        Grib2(Option<(i64, i32)>, Option<(i64, i32)>),
    }

    /// One message, keyed, or why it has no key.
    struct Placed {
        key: Result<Key, &'static str>,
        /// For a running total, the key it would have as a window of its own
        /// length: the group it joins when it is the first window of a
        /// series of windows and no other running total shares its key.
        window: Option<Key>,
        coords: Coords,
    }

    /// What a label says of a message beyond its parameter and level, and
    /// the key's fields in words, for telling apart groups that read alike.
    #[derive(Default)]
    struct Describe {
        pressure: bool,
        statistic: Option<String>,
        qualifiers: Vec<String>,
        grid: Option<GridFingerprint>,
        /// The grid with its resolution and component flags (GRIB2 Flag
        /// Table 3.3, GRIB1 Table 7) left out: two grids that differ only in
        /// those flags are one geometry, which a label names by its frame
        /// rather than as two grids.
        geometry: Option<GridFingerprint>,
        /// Those flags, as GRIB2 numbers its bits: 0x08 set when u and v run
        /// along the grid's axes.
        flags: Option<u8>,
        /// Each key field that a label can leave out, by name, in words.
        fields: Vec<(&'static str, String)>,
    }

    /// A group as it fills.
    struct Building {
        key: Option<Key>,
        /// The messages and where each sits, in file order.
        members: Vec<(u32, Coords)>,
        taken: HashMap<Coords, u32>,
        not_grouped: Option<String>,
        describe: Describe,
        /// [`Placed::window`] of the group's first message.
        window: Option<Key>,
    }

    /// A failure of the source reading what a key is built from past the
    /// scan (a GRIB1 message's GDS and PDS extension, a GRIB2 message's
    /// §3) is the error (#2512), not a message left ungrouped or keyed
    /// without it.
    pub(super) fn groups(session: &Session) -> Result<Vec<MessageGroup>, Error> {
        let count = session.count();
        let mut building: Vec<Building> = Vec::new();
        let mut by_key: HashMap<Key, usize> = HashMap::new();
        for index in 0..count {
            let i = index as usize;
            let (placed, describe): (Placed, Describe) = match &session.reader {
                #[cfg(feature = "grib1")]
                Reader::Grib1(r) => grib1_placed(r, i)?,
                #[cfg(feature = "grib2")]
                Reader::Grib2(r) => {
                    let (placed, mut describe) = grib2_placed(&r.messages()[i]);
                    // Read from §3 only here, so an open pays nothing for it.
                    if describe.flags.is_some() {
                        describe.geometry =
                            fieldglass_core::unless_source_failed(r.geometry_fingerprint(i))?;
                    }
                    (placed, describe)
                }
                #[allow(unreachable_patterns)]
                _ => return Ok(Vec::new()),
            };
            let alone = |reason: String, key: Option<Key>, describe: Describe| Building {
                key,
                members: vec![(index, placed.coords.clone())],
                taken: HashMap::new(),
                not_grouped: Some(reason),
                describe,
                window: None,
            };
            match placed.key {
                Err(why) => building.push(alone(format!("not grouped: {why}"), None, describe)),
                Ok(key) => match by_key.get(&key) {
                    Some(&g) => match building[g].taken.get(&placed.coords) {
                        Some(&other) => building.push(alone(
                            format!(
                                "not grouped: message {other} has the same parameter, level, \
                                 forecast, member and reference time, and nothing this reads \
                                 tells the two apart"
                            ),
                            Some(key),
                            describe,
                        )),
                        None => {
                            let group = &mut building[g];
                            group.taken.insert(placed.coords.clone(), index);
                            group.members.push((index, placed.coords));
                        }
                    },
                    None => {
                        by_key.insert(key.clone(), building.len());
                        let mut taken = HashMap::new();
                        taken.insert(placed.coords.clone(), index);
                        building.push(Building {
                            key: Some(key),
                            members: vec![(index, placed.coords)],
                            taken,
                            not_grouped: None,
                            describe,
                            window: placed.window,
                        });
                    }
                },
            }
        }
        fold_first_windows(&mut building, &by_key);
        let mut infos = Infos {
            session,
            cache: HashMap::new(),
            clocks: HashMap::new(),
        };
        // The file's grids, numbered in the order they first appear. A grid
        // is its geometry: two that differ only in their resolution and
        // component flags have one number, and the groups on it are told
        // apart by those flags in words, such as their frame, so the label
        // does not change with the order of the file.
        let geometry = |d: &Describe| d.geometry.or(d.grid);
        let mut flags_on: HashMap<GridFingerprint, Vec<Option<u8>>> = HashMap::new();
        for group in &building {
            if let (Some(_), Some(g)) = (group.describe.grid, geometry(&group.describe)) {
                let seen = flags_on.entry(g).or_default();
                if !seen.contains(&group.describe.flags) {
                    seen.push(group.describe.flags);
                }
            }
        }
        let mut grid_numbers: HashMap<GridFingerprint, usize> = HashMap::new();
        let mut fields = Vec::with_capacity(building.len());
        for group in &mut building {
            let mut own = std::mem::take(&mut group.describe.fields);
            if let (Some(_), Some(g)) = (group.describe.grid, geometry(&group.describe)) {
                let next = grid_numbers.len();
                let number = *grid_numbers.entry(g).or_insert(next);
                own.insert(0, ("grid", format!("grid {}", number + 1)));
                let flags = flags_on.get(&g).map_or(&[][..], Vec::as_slice);
                if flags.len() > 1 {
                    own.insert(1, ("frame", flags_words(group.describe.flags, flags)));
                }
            }
            fields.push(own);
        }
        let mut groups: Vec<MessageGroup> = building
            .into_iter()
            .map(|group| finish(group, &mut infos))
            .collect();
        name_apart(&mut groups, &fields);
        // Two keys whose ids are the same 64 bits: the later group's id gains
        // its first message's index, so no two groups of a listing share one.
        let mut seen = std::collections::HashSet::new();
        for group in &mut groups {
            if !seen.insert(group.id.clone()) {
                let first = group.cells.iter().map(|c| c.message).min().unwrap_or(0);
                group.id = format!("{}-{first}", group.id);
                seen.insert(group.id.clone());
            }
        }
        Ok(groups)
    }

    /// The resolution and component flags of a group, in words, among the
    /// `others` its geometry has: the frame of its u and v where the frames
    /// differ, else the flags as written.
    fn flags_words(flags: Option<u8>, others: &[Option<u8>]) -> String {
        let frame = |f: Option<u8>| f.map(|f| f & 0x08 != 0);
        if others.iter().any(|&o| frame(o) != frame(flags)) {
            return match frame(flags) {
                Some(true) => "grid-relative winds".into(),
                Some(false) => "earth-relative winds".into(),
                None => "no component frame".into(),
            };
        }
        flags.map_or_else(
            || "no resolution flags".into(),
            |f| format!("resolution flags {f:#04x}"),
        )
    }

    /// A running-total group whose messages all end at one time, whose key
    /// as a window of that length is a group of windows, and whose every
    /// cell is free there, is that series' first window (0–6 h of 6 h
    /// windows, for each run or member): its messages move into the window
    /// group, and their own group is gone. A running total that shares its
    /// group with longer ones (0–6, 0–12, 0–18 h) stays, and so does one
    /// whose cell a window already holds.
    fn fold_first_windows(building: &mut Vec<Building>, by_key: &HashMap<Key, usize>) {
        let mut gone = vec![false; building.len()];
        for at in 0..building.len() {
            let group = &building[at];
            if group.not_grouped.is_some() {
                continue;
            }
            let Some(&target) = group.window.as_ref().and_then(|w| by_key.get(w)) else {
                continue;
            };
            // One end: the forecast axis is the single value the window's
            // length is, so every message's window key is the first's.
            let end = &group.members[0].1.forecast;
            if group.members.iter().any(|(_, c)| c.forecast != *end) {
                continue;
            }
            if target == at
                || gone[target]
                || group
                    .members
                    .iter()
                    .any(|(_, c)| building[target].taken.contains_key(c))
            {
                continue;
            }
            let moving = group.members.clone();
            let target = &mut building[target];
            for (message, coords) in moving {
                target.taken.insert(coords.clone(), message);
                target.members.push((message, coords));
            }
            target.members.sort_by_key(|(m, _)| *m);
            gone[at] = true;
        }
        let mut at = 0;
        building.retain(|_| {
            at += 1;
            !gone[at - 1]
        });
    }

    /// What a value's label is read from, of one message: what its
    /// [`MessageInfo`](crate::MessageInfo) would say, without the grid it
    /// would build.
    struct Described {
        fingerprint: MessageFingerprint,
        /// [`MessageInfo::forecast`](crate::MessageInfo::forecast).
        forecast: Option<String>,
        /// The seconds from the reference time to where it starts.
        lead: Option<i64>,
        /// [`MessageInfo::level`](crate::MessageInfo::level).
        level: Option<String>,
        /// [`MessageInfo::level_type`](crate::MessageInfo::level_type).
        level_type: Option<String>,
        /// [`MessageInfo::display_level`](crate::MessageInfo::display_level).
        display_level: Option<String>,
        /// [`MessageInfo::display_level_type`](crate::MessageInfo::display_level_type).
        display_level_type: Option<String>,
        /// The level's [`GroupValue::number`].
        level_number: Option<f64>,
        /// A GRIB1 level's value as numbers, a layer's top then bottom, for
        /// ordering: `fieldglass_grib1::level_numbers`. `None` for GRIB2,
        /// whose [`LevelId`] holds its values.
        level_order: Option<(f64, f64)>,
        /// A GRIB1 message's originating center, which says whether its
        /// level is coded missing (#2364). `None` for GRIB2.
        centre: Option<u8>,
    }

    /// [`Described`] messages, each read once, and the reference times
    /// valid times are counted from.
    struct Infos<'s> {
        session: &'s Session,
        cache: HashMap<u32, Described>,
        clocks: HashMap<String, Option<CfTime>>,
    }

    impl Infos<'_> {
        /// Hours since `reference`, an RFC 3339 time, on the proleptic
        /// Gregorian calendar GRIB counts in; `None` when it is not a date.
        fn clock(&mut self, reference: &str) -> Option<CfTime> {
            *self.clocks.entry(reference.to_string()).or_insert_with(|| {
                CfTime::parse(
                    &format!("hours since {reference}"),
                    Calendar::ProlepticGregorian,
                )
            })
        }

        fn of(&mut self, index: u32) -> &Described {
            let session = self.session;
            self.cache
                .entry(index)
                .or_insert_with(|| describe(session, index as usize))
        }
    }

    /// Message `index` [`Described`]. `index` is below the session's count.
    fn describe(session: &Session, index: usize) -> Described {
        match &session.reader {
            #[cfg(feature = "grib1")]
            Reader::Grib1(r) => {
                let pds = r.messages()[index].pds();
                let (display_level, display_level_type) = super::super::grib1_display_level(pds);
                // The number is the level's value as its label reads it
                // (#2364): `fieldglass_grib1::level_numbers`, a layer's top,
                // the value the levels are ordered by, so the two run
                // together, in hectopascals where Code Table 3 states it in
                // pascals or kilopascals and in metres where it states it in
                // hectometres or decametres (#2497). eccodes' `level` is the
                // octets (9900 for sigma 0.99, 100 for a type 121 top that reads
                // 1000 hPa); the message filter still compares that. A level
                // coded missing has no number.
                let shown = super::super::grib1_shown_unit(pds);
                let numbers = fieldglass_grib1::level_numbers(pds);
                let level_number =
                    numbers.map(|(top, _)| shown.map_or(top, |unit| unit.number(top)));
                Described {
                    // A label reads only its time and level codes, so the
                    // PDS extension is not read for it.
                    fingerprint: super::super::grib1_fingerprint_with(r, index, None),
                    // As `MessageInfo::forecast` words it, with N (#1623).
                    forecast: Some(match r.number_included(index).ok() {
                        Some(n) => fieldglass_grib1::forecast_display_with_number_included(pds, n),
                        None => fieldglass_grib1::forecast_display(pds),
                    }),
                    lead: lookup::grib1_lead_seconds(r, index),
                    level: fieldglass_grib1::level_value_str(pds),
                    level_type: Some(fieldglass_grib1::level_type_str(pds)),
                    display_level,
                    display_level_type: Some(display_level_type),
                    level_number,
                    level_order: numbers.map(|(top, bottom)| (top, bottom.unwrap_or(0.0))),
                    centre: Some(pds.originating_centre),
                }
            }
            #[cfg(feature = "grib2")]
            Reader::Grib2(r) => {
                let msg = &r.messages()[index];
                let common = msg.pds().common();
                // A level stated in pascals has its number in hectopascals,
                // and a potential vorticity surface in PVU, as its label.
                let level_number = common.and_then(|c| {
                    let first = &c.first_surface;
                    if fieldglass_grib2::is_named_surface(first.surface_type) {
                        return None;
                    }
                    let shift = grib2_display_shift(first.surface_type);
                    decimal(first.scaled_value?, i32::from(first.scale_factor?) + shift)
                });
                let level = common.and_then(fieldglass_grib2::level_value_str);
                let level_type = common.map(fieldglass_grib2::level_type_str);
                let (display_level, display_level_type) = match common {
                    Some(c) => super::super::grib2_display_level(
                        c,
                        level.as_deref(),
                        level_type.as_deref(),
                    ),
                    None => (None, None),
                };
                Described {
                    fingerprint: super::super::grib2_fingerprint(msg),
                    forecast: fieldglass_grib2::product_forecast_display(msg.pds()),
                    lead: common.and_then(lookup::grib2_lead_seconds),
                    level,
                    level_type,
                    display_level,
                    display_level_type,
                    level_number,
                    level_order: None,
                    centre: None,
                }
            }
            #[allow(unreachable_patterns)]
            _ => unreachable!("only a message stream is grouped"),
        }
    }

    /// The parameter's `(abbreviation, name, units)` of message `index`, as
    /// [`MessageInfo`](crate::MessageInfo) gives them.
    fn parameter_names(session: &Session, index: usize) -> super::super::ParameterNames {
        match &session.reader {
            #[cfg(feature = "grib1")]
            Reader::Grib1(r) => super::super::grib1_parameter(&r.messages()[index]),
            #[cfg(feature = "grib2")]
            Reader::Grib2(r) => super::super::grib2_parameter(&r.messages()[index]),
            #[allow(unreachable_patterns)]
            _ => unreachable!("only a message stream is grouped"),
        }
    }

    /// `value` times 10 to the `-scale`, correctly rounded: written as
    /// decimal text and read, so 9950 with scale 4 is the number `0.995`.
    #[cfg(feature = "grib2")]
    fn decimal(value: i64, scale: i32) -> Option<f64> {
        format!("{value}e{}", -scale).parse().ok()
    }

    /// The forecast coordinate of a message: the seconds from its reference
    /// time to where it ends, as [`lookup::step_hours`] reads the end (an
    /// instant's lead, a statistic's end), or as written, with its unit.
    fn forecast_id(
        fingerprint: &MessageFingerprint,
        lead_seconds: Option<i64>,
        unit: u8,
        written: i64,
    ) -> ForecastId {
        // `step_hours` divides whole seconds by 3600; multiplying back and
        // rounding gives the seconds again for any lead GRIB can write.
        #[allow(clippy::cast_possible_truncation)]
        lookup::step_hours(fingerprint, lead_seconds)
            .0
            .map(|hours| (hours * 3_600.0).round())
            .filter(|s| s.is_finite() && s.abs() < 9.0e15)
            .map_or(ForecastId::Written(unit, written), |s| {
                ForecastId::Seconds(s as i64)
            })
    }

    /// One axis's values, each with the message its label is read from.
    struct Axis<T> {
        values: Vec<(T, u32)>,
        /// Where each value is in `values`, once they are in order.
        positions: HashMap<T, u32>,
    }

    impl<T: Eq + std::hash::Hash + Clone> Axis<T> {
        fn new() -> Self {
            Self {
                values: Vec::new(),
                positions: HashMap::new(),
            }
        }

        fn add(&mut self, value: &T, message: u32) {
            if !self.positions.contains_key(value) {
                self.positions.insert(value.clone(), 0);
                self.values.push((value.clone(), message));
            }
        }

        /// Puts the values in order, `before` saying which comes first.
        fn sort_by(&mut self, mut before: impl FnMut(&T, &T) -> Ordering) {
            self.values.sort_by(|(a, _), (b, _)| before(a, b));
            for (at, (value, _)) in self.values.iter().enumerate() {
                // A group holds fewer than 2^32 messages: indices are u32.
                self.positions
                    .insert(value.clone(), u32::try_from(at).unwrap_or(u32::MAX));
            }
        }

        /// Where `value` is, once sorted. Every value was added first.
        fn position(&self, value: &T) -> u32 {
            self.positions.get(value).copied().unwrap_or(0)
        }
    }

    fn finish(group: Building, infos: &mut Infos<'_>) -> MessageGroup {
        let mut members = Axis::new();
        let mut references = Axis::new();
        let mut forecasts = Axis::new();
        let mut levels = Axis::new();
        for (message, coords) in &group.members {
            if let Some(m) = coords.member {
                members.add(&m, *message);
            }
            references.add(&coords.reference, *message);
            forecasts.add(&coords.forecast, *message);
            if let Some(level) = coords.level {
                levels.add(&level, *message);
            }
        }
        members.sort_by(Ord::cmp);
        references.sort_by(Ord::cmp);
        forecasts.sort_by(Ord::cmp);
        let pressure = group.describe.pressure;
        // A GRIB1 level's numbers come from its message, which the octets
        // alone do not give.
        let read: HashMap<LevelId, (f64, f64)> = levels
            .values
            .iter()
            .filter_map(|(level, message)| Some((*level, infos.of(*message).level_order?)))
            .collect();
        levels.sort_by(|a, b| level_order(*a, *b, pressure, &read));

        let first = group.members[0].0;
        let (abbreviation, parameter, units) = parameter_names(infos.session, first as usize);
        // The values of a level stated in pascals or kilopascals read in
        // hectopascals, so the level type does too, as the first message's
        // says. Every message of a group shares its level type.
        let level_type = infos.of(first).level_type.clone();
        let display_level_type = infos.of(first).display_level_type.clone();

        let member_values: Vec<GroupValue> = members
            .values
            .iter()
            .map(|(m, _)| GroupValue {
                label: format!("member {m}"),
                number: Some(f64::from(*m)),
                time: None,
            })
            .collect();
        let reference_values: Vec<GroupValue> = references
            .values
            .iter()
            .map(|(r, _)| GroupValue {
                label: reference_label(r),
                number: None,
                time: Some(r.clone()),
            })
            .collect();
        let forecast_values: Vec<GroupValue> = forecasts
            .values
            .iter()
            .map(|(f, message)| {
                let described = infos.of(*message);
                GroupValue {
                    label: described.forecast.clone().unwrap_or_else(|| match f {
                        ForecastId::Seconds(s) => format!("{s} s"),
                        ForecastId::Written(unit, v) => format!("forecast time {v} (unit {unit})"),
                    }),
                    number: lookup::step_hours(&described.fingerprint, described.lead).0,
                    time: None,
                }
            })
            .collect();
        let level_values: Vec<GroupValue> = levels
            .values
            .iter()
            .map(|(_, message)| {
                let d = infos.of(*message);
                let label = LevelCodes::of_codes(&d.fingerprint, d.level.is_some(), d.centre)
                    .map_or_else(
                        || d.display_level.clone().unwrap_or_default(),
                        |codes| {
                            level_label_of(
                                &codes,
                                d.display_level.as_deref(),
                                d.display_level_type.as_deref(),
                            )
                        },
                    );
                GroupValue {
                    label,
                    number: d.level_number,
                    time: None,
                }
            })
            .collect();

        let axes = [
            (GroupDimensionKind::Member, member_values),
            (GroupDimensionKind::ReferenceTime, reference_values),
            (GroupDimensionKind::Forecast, forecast_values),
            (GroupDimensionKind::Level, level_values),
        ];
        let varies: Vec<bool> = axes.iter().map(|(_, v)| v.len() > 1).collect();
        let level_fixed = axes[3]
            .1
            .first()
            .filter(|_| !varies[3])
            .map(|v| v.label.clone());
        let forecast_fixed = axes[2]
            .1
            .first()
            .filter(|_| !varies[2])
            .map(|v| v.label.clone());

        let mut label = vec![
            parameter
                .clone()
                .unwrap_or_else(|| "Unknown parameter".into()),
        ];
        if let Some(level) = level_fixed {
            label.push(level);
        } else if let Some(kind) = &display_level_type {
            label.push(kind.clone());
        }
        label.extend(group.describe.qualifiers.iter().cloned());
        if !varies[0]
            && let Some(member) = axes[0].1.first()
        {
            label.push(member.label.clone());
        }
        if let Some(statistic) = &group.describe.statistic {
            // A statistic says its period: the one forecast's words when it
            // is fixed, which name the period, and else what was done over
            // how long, which every value shares.
            match &forecast_fixed {
                Some(forecast) => label.push(forecast.clone()),
                None => label.push(statistic.clone()),
            }
        }
        if group.not_grouped.is_some() {
            label.push(format!("message {first}"));
        }

        // The valid time of each forecast value at each reference time.
        let hours: Vec<Option<f64>> = axes[2].1.iter().map(|v| v.number).collect();
        let starts: Vec<Option<CfTime>> = references
            .values
            .iter()
            .map(|(r, _)| infos.clock(r))
            .collect();

        let mut cells: Vec<GroupCell> = group
            .members
            .iter()
            .map(|(message, coords)| {
                let forecast = forecasts.position(&coords.forecast) as usize;
                let reference = references.position(&coords.reference) as usize;
                let mut at = Vec::new();
                if varies[0] {
                    at.push(coords.member.map_or(0, |m| members.position(&m)));
                }
                if varies[1] {
                    at.push(reference as u32);
                }
                if varies[2] {
                    at.push(forecast as u32);
                }
                if varies[3] {
                    at.push(coords.level.map_or(0, |l| levels.position(&l)));
                }
                let valid_time = match (&starts[reference], hours[forecast]) {
                    (Some(start), Some(h)) => start.date_time(h).map(|t| format!("{t}Z")),
                    _ => None,
                };
                GroupCell {
                    message: *message,
                    at,
                    valid_time,
                }
            })
            .collect();
        cells.sort_by(|a, b| a.at.cmp(&b.at));

        let mut dimensions = Vec::new();
        let mut fixed = Vec::new();
        for ((kind, values), varies) in axes.into_iter().zip(varies) {
            match values.len() {
                0 => {}
                _ if varies => dimensions.push(GroupDimension { kind, values }),
                _ => fixed.push(GroupDimension { kind, values }),
            }
        }

        let id = match (&group.key, &group.not_grouped) {
            (Some(key), None) => key.id(),
            (Some(key), Some(_)) => format!("{}-{first}", key.id()),
            (None, _) => {
                let mut key = Key::new(0);
                key.field(b"not grouped");
                format!("{}-{first}", key.id())
            }
        };
        MessageGroup {
            id,
            label: label.join(" · "),
            parameter,
            abbreviation,
            units,
            level_type,
            display_level_type,
            dimensions,
            fixed,
            cells,
            not_grouped: group.not_grouped,
        }
    }

    /// Groups the rule formed that read alike are told apart: each gains,
    /// in words, the first of the key's fields whose values differ among
    /// them (`grid 2`, `analysis`, `process 81`), field after field until
    /// their labels differ. A group of one that was not grouped already
    /// names its message.
    fn name_apart(groups: &mut [MessageGroup], fields: &[Vec<(&'static str, String)>]) {
        let mut by_label: HashMap<String, Vec<usize>> = HashMap::new();
        for (at, group) in groups.iter().enumerate() {
            if group.not_grouped.is_none() {
                by_label.entry(group.label.clone()).or_default().push(at);
            }
        }
        let mut alike: Vec<Vec<usize>> = by_label.into_values().filter(|s| s.len() > 1).collect();
        alike.sort();
        for same in alike {
            // Every field name any of them has, in the order the first has
            // them, then any the others add.
            let mut names: Vec<&'static str> = Vec::new();
            for &at in &same {
                for (name, _) in &fields[at] {
                    if !names.contains(name) {
                        names.push(name);
                    }
                }
            }
            let value = |at: usize, name: &str| {
                fields[at]
                    .iter()
                    .find(|(n, _)| *n == name)
                    .map(|(_, v)| v.clone())
            };
            let mut extra: Vec<Vec<String>> = vec![Vec::new(); same.len()];
            let distinct = |extra: &Vec<Vec<String>>| {
                let mut seen = std::collections::HashSet::new();
                extra.iter().all(|e| seen.insert(e.clone()))
            };
            for name in names {
                if distinct(&extra) {
                    break;
                }
                let values: Vec<Option<String>> = same.iter().map(|&at| value(at, name)).collect();
                if values.iter().all(|v| *v == values[0]) {
                    continue;
                }
                for (e, v) in extra.iter_mut().zip(values) {
                    e.push(v.unwrap_or_else(|| format!("no {name}")));
                }
            }
            if !distinct(&extra) {
                // Nothing the key holds in words tells them apart: number them.
                for (n, e) in extra.iter_mut().enumerate() {
                    e.push(format!("#{}", n + 1));
                }
            }
            for (&at, e) in same.iter().zip(extra) {
                for words in e {
                    groups[at].label.push_str(" · ");
                    groups[at].label.push_str(&words);
                }
            }
        }
    }

    /// `2026-12-16 00:00 UTC` for `2026-12-16T00:00:00Z`, with the seconds
    /// where they are not 0; any other text as it is.
    fn reference_label(rfc3339: &str) -> String {
        match (
            rfc3339.get(..10),
            rfc3339.get(11..16),
            rfc3339.get(16..19),
            rfc3339.get(19..),
        ) {
            (Some(date), Some(clock), Some(seconds), Some("Z")) => {
                let seconds = if seconds == ":00" { "" } else { seconds };
                format!("{date} {clock}{seconds} UTC")
            }
            _ => rfc3339.to_string(),
        }
    }

    /// Levels in a slider's order: by value, a layer by its top then its
    /// bottom, the highest pressure first on a pressure level or layer, the
    /// lowest value first on any other. `read` holds a GRIB1 level's values.
    fn level_order(
        a: LevelId,
        b: LevelId,
        pressure: bool,
        read: &HashMap<LevelId, (f64, f64)>,
    ) -> Ordering {
        let order = level_numbers(a, read)
            .partial_cmp(&level_numbers(b, read))
            .unwrap_or(Ordering::Equal);
        if pressure { order.reverse() } else { order }
    }

    /// A level's values as numbers, for ordering only.
    #[allow(clippy::cast_precision_loss)]
    fn level_numbers(level: LevelId, read: &HashMap<LevelId, (f64, f64)>) -> (f64, f64) {
        #[cfg(not(feature = "grib1"))]
        let _ = read;
        match level {
            // The values the level reads (#2364): a type 121 layer counts
            // down from 1100 hPa, so its octets run the other way. A level
            // with none read (coded missing) goes by its octets.
            #[cfg(feature = "grib1")]
            LevelId::Grib1(octets) => read
                .get(&level)
                .copied()
                .unwrap_or((f64::from(u16::from_be_bytes(octets)), 0.0)),
            #[cfg(feature = "grib2")]
            LevelId::Grib2(first, second) => {
                let number = |s: Option<(i64, i32)>| {
                    s.map_or(f64::NEG_INFINITY, |(v, scale)| {
                        v as f64 * 10f64.powi(-scale)
                    })
                };
                (number(first), number(second))
            }
        }
    }

    /// A code table's words for `code`, lowercased, or `<what> <code>`.
    fn words(found: Option<&str>, what: &str, code: impl std::fmt::Display) -> String {
        found.map_or_else(|| format!("{what} {code}"), str::to_lowercase)
    }

    // ---- GRIB2 ------------------------------------------------------------

    #[cfg(feature = "grib2")]
    fn grib2_placed(msg: &fieldglass_grib2::Grib2Message) -> (Placed, Describe) {
        use super::super::{grib2_fingerprint, surface_codes};

        let fp = grib2_fingerprint(msg);
        let MessageFingerprint::Grib2 {
            ref product_octets,
            ensemble_type,
            ensemble_member,
            derived_forecast,
            local_centre,
            first_surface,
            second_surface,
            ref reference_time,
            ref statistics,
            ..
        } = fp
        else {
            unreachable!("a GRIB2 message has a GRIB2 fingerprint");
        };
        let mut describe = Describe::default();
        let common = msg.pds().common();
        let coords = |forecast: ForecastId, level: Option<LevelId>| Coords {
            member: ensemble_member,
            reference: reference_time.clone(),
            forecast,
            level,
        };
        let Some(common) = common else {
            return (
                Placed {
                    key: Err("its product template is not one this build reads"),
                    window: None,
                    coords: coords(ForecastId::Written(255, 0), None),
                },
                describe,
            );
        };
        let (Some(first), Some(second)) = (first_surface, second_surface) else {
            unreachable!("a template with a common part states both surfaces");
        };
        let level = match (surface_codes(&first), surface_codes(&second)) {
            (Some(a), Some(b)) => Ok((a.and_then(|s| s.1), b.and_then(|s| s.1))),
            _ => Err("its level is coded missing"),
        };
        let has_level = matches!(level, Ok((Some(_), _) | (_, Some(_))));
        let level_id = level
            .ok()
            .filter(|_| has_level)
            .map(|(a, b)| LevelId::Grib2(a, b));
        let forecast = forecast_id(
            &fp,
            lookup::grib2_lead_seconds(common),
            common.forecast_time_unit,
            common.forecast_time,
        );
        let placed_coords = coords(forecast, level_id);

        let unknown = if common.parameter_category == 255 || common.parameter_number == 255 {
            Some("its parameter is coded missing")
        } else if first.surface_type == 255 {
            Some("its level type is coded missing")
        } else if let Err(why) = level {
            Some(why)
        } else if common.forecast_time_unit == 255 {
            Some("its forecast time unit is coded missing")
        } else if statistics
            .iter()
            .any(|s| s.process == 255 || s.length_unit == 255)
        {
            Some("its statistical process is coded missing")
        } else if derived_forecast == Some(255) {
            Some("its derived forecast is coded missing")
        } else {
            None
        };

        describe.pressure = first.surface_type == 100;
        describe.grid = Some(msg.gds().fingerprint);
        describe.flags = msg.gds().resolution_flags();
        if let Some(kind) = ensemble_type {
            describe.qualifiers.push(
                fieldglass_grib2::lookup_ensemble_type(kind)
                    .map_or_else(|| format!("Ensemble type {kind}"), str::to_string),
            );
        }
        if let Some(code) = derived_forecast {
            describe
                .qualifiers
                .push(super::super::derived_forecast_wording(code));
        }
        if matches!(msg.pds().template_number, 5 | 9)
            && let Some(words) = probability_words(msg.pds().unread_octets())
        {
            describe.qualifiers.push(words);
        }

        // A statistic over one range that starts at the reference time is a
        // running total; any other keeps its length.
        let from_start = statistics.len() == 1
            && common.forecast_time == 0
            && statistics[0].increment_type != Some(1);
        let windows: Vec<Length> = statistics
            .iter()
            .map(|s| {
                fieldglass_grib2::time_range_unit_seconds(s.length_unit)
                    .and_then(|unit| i64::from(s.length).checked_mul(unit))
                    .map_or(Length::Written(s.length_unit, s.length), Length::Seconds)
            })
            .collect();
        let lengths: Vec<Length> = if from_start {
            vec![Length::FromStart; statistics.len()]
        } else {
            windows.clone()
        };
        if !statistics.is_empty() {
            describe.statistic = Some(
                statistics
                    .iter()
                    .zip(&lengths)
                    .map(|(s, length)| {
                        let process = words(
                            fieldglass_grib2::lookup_statistical_process(s.process),
                            "statistical process",
                            s.process,
                        );
                        match length {
                            Length::FromStart => format!("{process} since the start"),
                            Length::Seconds(seconds) => {
                                format!("{process} over {}", duration_text(*seconds))
                            }
                            Length::Written(unit, length) => {
                                format!("{process} over {length} (time unit {unit})")
                            }
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(", "),
            );
        }

        let ids = msg.ids();
        let local_tables = local_centre.map(|_| ids.local_tables_version);
        describe.fields = vec![
            (
                "center",
                words(
                    fieldglass_grib2::lookup_centre(ids.centre),
                    "center",
                    ids.centre,
                ),
            ),
            ("sub-center", format!("sub-center {}", ids.sub_centre)),
            (
                "process type",
                words(
                    fieldglass_grib2::lookup_generating_process_type(
                        common.generating_process_type,
                    ),
                    "process type",
                    common.generating_process_type,
                ),
            ),
            ("process", format!("process {}", common.forecast_process_id)),
            (
                "production status",
                words(
                    fieldglass_grib2::lookup_production_status(ids.production_status),
                    "production status",
                    ids.production_status,
                ),
            ),
            (
                "type of data",
                words(
                    fieldglass_grib2::lookup_data_type(ids.data_type),
                    "type of data",
                    ids.data_type,
                ),
            ),
            (
                "reference time",
                words(
                    fieldglass_grib2::lookup_reference_time_significance(
                        ids.reference_time_significance,
                    ),
                    "reference time significance",
                    ids.reference_time_significance,
                ),
            ),
            (
                "parameter",
                format!(
                    "parameter {}/{}/{}",
                    msg.is().discipline,
                    common.parameter_category,
                    common.parameter_number
                ),
            ),
            (
                "local tables",
                local_tables
                    .map_or_else(|| "no local tables".into(), |v| format!("local tables {v}")),
            ),
            (
                "template",
                format!("template 4.{}", msg.pds().template_number),
            ),
            (
                "surfaces",
                format!("surfaces {}/{}", first.surface_type, second.surface_type),
            ),
            (
                "product",
                product_octets.as_deref().map_or_else(
                    || "no product octets".into(),
                    |o| {
                        format!(
                            "product {}",
                            String::from(GridFingerprint::of(o.as_bytes()))
                        )
                    },
                ),
            ),
        ];
        if let Some(statistic) = &describe.statistic {
            describe.fields.push(("statistic", statistic.clone()));
        }

        let key_with = |lengths: &[Length]| {
            let mut key = Key::new(2);
            key.u16(ids.centre)
                .u16(ids.sub_centre)
                .u8(common.generating_process_type)
                .u8(common.forecast_process_id)
                .u8(ids.production_status)
                .u8(ids.data_type)
                .u8(ids.reference_time_significance)
                .u8(msg.is().discipline)
                .u8(common.parameter_category)
                .u8(common.parameter_number)
                .opt(local_tables.map(|v| [v]).as_ref().map(|v| &v[..]))
                .u16(msg.pds().template_number)
                .opt(product_octets.as_deref().map(str::as_bytes))
                .u8(first.surface_type)
                .u8(second.surface_type)
                .opt(
                    screen_height_grib2(&first, &second)
                        .map(|h| [h])
                        .as_ref()
                        .map(|v| &v[..]),
                )
                .opt(ensemble_type.map(|v| [v]).as_ref().map(|v| &v[..]))
                .opt(derived_forecast.map(|v| [v]).as_ref().map(|v| &v[..]));
            key.u32(u32::try_from(statistics.len()).unwrap_or(u32::MAX));
            for (s, length) in statistics.iter().zip(lengths) {
                key.u8(s.process);
                length.write(&mut key);
                key.opt(s.increment_type.map(|v| [v]).as_ref().map(|v| &v[..]))
                    .opt(s.increment_unit.map(|v| [v]).as_ref().map(|v| &v[..]))
                    .opt(s.increment.map(u32::to_be_bytes).as_ref().map(|v| &v[..]));
            }
            key.field(&msg.gds().fingerprint.value().to_be_bytes());
            key
        };
        let (key, window) = match unknown {
            Some(why) => (Err(why), None),
            None => (
                Ok(key_with(&lengths)),
                from_start.then(|| key_with(&windows)),
            ),
        };
        (
            Placed {
                key,
                window,
                coords: placed_coords,
            },
            describe,
        )
    }

    /// The height of a GRIB2 level 2 m or 10 m above ground (surface type
    /// 103 alone, the screen and anemometer heights), which forms groups of
    /// its own, as eccodes and cfgrib name `2t` and `10u` apart from other
    /// heights (owner decision on #2292, 2026-12-17).
    #[cfg(feature = "grib2")]
    fn screen_height_grib2(
        first: &crate::api::SurfaceCodes,
        second: &crate::api::SurfaceCodes,
    ) -> Option<u8> {
        if first.surface_type != 103 || second.surface_type != 255 {
            return None;
        }
        let metres = decimal(first.scaled_value?, i32::from(first.scale_factor?))?;
        #[allow(clippy::float_cmp)]
        [2u8, 10].into_iter().find(|&h| metres == f64::from(h))
    }

    /// A probability's type and limits (templates 4.5 and 4.9, §4 octets 37
    /// to 47, Code Table 4.9) worded: `probability above 0.254`. `block` is
    /// the template's octets from 35. `None` when it is too short, or names a
    /// type the table does not define.
    #[cfg(feature = "grib2")]
    fn probability_words(block: &[u8]) -> Option<String> {
        use fieldglass_core::bits::sign_magnitude_to_i64;
        let limit = |at: usize| -> Option<String> {
            let scale = *block.get(at)?;
            let value = u32::from_be_bytes(block.get(at + 1..at + 5)?.try_into().ok()?);
            if scale == 0xFF || value == u32::MAX {
                return Some("missing".to_string());
            }
            let scale = i32::try_from(sign_magnitude_to_i64(u32::from(scale), 8)).ok()?;
            Some(fieldglass_grib2::scaled_value_text(
                sign_magnitude_to_i64(value, 32),
                scale,
            ))
        };
        let (lower, upper) = (limit(3)?, limit(8)?);
        Some(match block.get(2)? {
            0 => format!("probability below {lower}"),
            1 => format!("probability above {upper}"),
            2 => format!("probability between {lower} and {upper}"),
            3 => format!("probability above {lower}"),
            4 => format!("probability below {upper}"),
            _ => return None,
        })
    }

    /// A length of time as the message list words a lead: `6h`, `30min`,
    /// `90s`.
    fn duration_text(seconds: i64) -> String {
        if seconds % 3_600 == 0 {
            format!("{}h", seconds / 3_600)
        } else if seconds % 60 == 0 {
            format!("{}min", seconds / 60)
        } else {
            format!("{seconds}s")
        }
    }

    // ---- GRIB1 ------------------------------------------------------------

    #[cfg(feature = "grib1")]
    fn grib1_placed(
        reader: &fieldglass_grib1::Grib1Reader<super::super::Bytes>,
        index: usize,
    ) -> Result<(Placed, Describe), Error> {
        use fieldglass_core::unless_source_failed;
        let msg = &reader.messages()[index];
        let pds = msg.pds();
        // For the forecast, which reads only time codes; the key reads the
        // PDS extension itself, below.
        let fp = super::super::grib1_fingerprint_with(reader, index, None);
        let member = reader.ensemble_member(index).ok().flatten();
        let has_level = fieldglass_grib1::level_value_str(pds).is_some();
        // Code 10 writes P1 and P2 as one number, a lead as code 0 does.
        let time_range = if pds.time_range == 10 {
            0
        } else {
            pds.time_range
        };
        let length = |p1: u8, p2: u8| {
            let p = i64::from(p2) - i64::from(p1);
            fieldglass_grib1::time_range_unit_seconds(pds.time_unit)
                .and_then(|unit| p.checked_mul(unit))
                .map_or(
                    Length::Written(pds.time_unit, u32::try_from(p.max(0)).unwrap_or(0)),
                    Length::Seconds,
                )
        };
        // What of P1 and P2 the code makes part of the product rather than
        // its place on the forecast axis.
        let held = match pds.time_range {
            // A forecast or an analysis: its lead is its coordinate.
            0 | 1 | 10 => None,
            // A statistic over P1 to P2: a running total from the reference
            // time, or a window of its length.
            2..=5 if pds.p1 == 0 => Some(Length::FromStart),
            2..=5 => Some(length(pds.p1, pds.p2)),
            // Any other code: P2 is held whole, with its unit.
            _ => Some(Length::Written(pds.time_unit, u32::from(pds.p2))),
        };
        let written = if pds.time_range == 10 {
            i64::from(u16::from_be_bytes([pds.p1, pds.p2]))
        } else {
            i64::from(pds.p1)
        };
        let coords = Coords {
            member,
            reference: fieldglass_grib1::reference_time(pds),
            forecast: forecast_id(
                &fp,
                lookup::grib1_lead_seconds(reader, index),
                pds.time_unit,
                written,
            ),
            level: has_level.then_some(LevelId::Grib1([pds.level_value_1, pds.level_value_2])),
        };
        // An isobaric surface, in hectopascals (100) or in pascals (210 or
        // NCEP's 126, which Code Table 3 states in Pa), or a layer between
        // two (101, 121 and 141), as GRIB2's type 100 is either (#2364). Not
        // a pressure difference from the ground (115, 116), which GRIB2's
        // 108 is not either.
        let pressure = matches!(pds.level_type, 100 | 101 | 121 | 141)
            || super::super::grib1_shown_unit(pds) == Some(super::super::Grib1Shown::Pascals);
        let mut describe = Describe {
            pressure,
            ..Describe::default()
        };
        if matches!(pds.time_range, 2..=5) {
            let name = match pds.time_range {
                2 => "range",
                3 => "average",
                4 => "accumulation",
                _ => "difference",
            };
            describe.statistic = Some(match held {
                Some(Length::FromStart) => format!("{name} since the start"),
                Some(Length::Seconds(s)) => format!("{name} over {}", duration_text(s)),
                _ => {
                    let p = i64::from(pds.p2) - i64::from(pds.p1);
                    format!("{name} over {p} (time unit {})", pds.time_unit)
                }
            });
        } else if !matches!(pds.time_range, 0 | 1 | 10) {
            describe.statistic = Some(format!("time range {}", pds.time_range));
        }

        let grid = match msg.gds() {
            Some(fieldglass_grib1::GridDescription::Unsupported { .. }) => {
                Err("its grid is of a type this build does not read")
            }
            Some(_) => match unless_source_failed(reader.gds_octets(index))? {
                Some(Some(octets)) => Ok(GridFingerprint::of(&octets)),
                _ => Err("its grid description could not be read"),
            },
            None if pds.grid_number == 255 => Err("it names no grid"),
            // A predefined grid this build has no catalog entry for: its
            // number is the grid.
            None => Ok(GridFingerprint::of(&[0xFF, 0xFF, 0xFF, pds.grid_number])),
        };
        let extension = unless_source_failed(reader.pds_extension(index))?
            .zip(unless_source_failed(reader.ensemble_member_octets(index))?)
            .map(|(octets, member_octets)| {
                let mut octets = octets.into_owned();
                // PDS octet n is extension octet n - 29.
                for range in member_octets {
                    let (start, end) = (range.start() - 29, range.end() - 29);
                    if let Some(span) = octets.get_mut(start..=end) {
                        span.fill(0);
                    }
                }
                octets
            });

        describe.grid = grid.ok();
        // GDS octet 17 holds the resolution and component flags of every
        // family that has them (ON388 Table 7, bits as GRIB2's Table 3.3).
        if msg
            .gds()
            .as_ref()
            .and_then(|g| g.resolution_flags())
            .is_some()
            && let Some(Some(octets)) = unless_source_failed(reader.gds_octets(index))?
        {
            let mut octets = octets.into_owned();
            if let Some(o) = octets.get_mut(16) {
                describe.flags = Some(*o);
                *o = 0;
                describe.geometry = Some(GridFingerprint::of(&octets));
            }
        }
        let n = reader.number_included(index).unwrap_or(0);
        describe.fields = vec![
            (
                "center",
                words(
                    fieldglass_grib1::lookup_centre(pds.originating_centre),
                    "center",
                    pds.originating_centre,
                ),
            ),
            ("sub-center", format!("sub-center {}", pds.sub_centre)),
            ("process", format!("process {}", pds.generating_process)),
            ("table", format!("table {}", pds.table_version)),
            ("parameter", format!("parameter {}", pds.parameter_id)),
            ("level type", format!("level type {}", pds.level_type)),
            ("time range", format!("time range {time_range}")),
            ("N", format!("N {n}")),
            (
                "extension",
                extension.as_deref().map_or_else(
                    || "no extension".into(),
                    |e| format!("extension {}", String::from(GridFingerprint::of(e))),
                ),
            ),
        ];
        if let Some(statistic) = &describe.statistic {
            describe.fields.push(("statistic", statistic.clone()));
        }

        // A running total's key as a window of its own length, P1 to P2.
        let as_window = matches!(held, Some(Length::FromStart)).then(|| length(pds.p1, pds.p2));
        let key = if pds.parameter_id == 255 {
            Err("its parameter is coded missing")
        } else if pds.level_type == 255 {
            Err("its level type is coded missing")
        } else if has_level && super::super::grib1_level_missing(pds) {
            Err("its level is coded missing")
        } else if pds.time_unit == 255 {
            Err("its time unit is coded missing")
        } else {
            match (grid, extension) {
                (Err(why), _) => Err(why),
                (_, None) => Err("its PDS extension could not be read"),
                (Ok(grid), Some(extension)) => {
                    // 2 m and 10 m above ground (level type 105) form groups
                    // of their own, as in GRIB2.
                    let level = u16::from_be_bytes([pds.level_value_1, pds.level_value_2]);
                    let screen = (pds.level_type == 105 && matches!(level, 2 | 10))
                        .then(|| u8::try_from(level).unwrap_or(0));
                    let key_with = |held: Option<Length>| {
                        let mut key = Key::new(1);
                        key.u8(pds.originating_centre)
                            .u8(pds.sub_centre)
                            .u8(pds.generating_process)
                            .u8(pds.table_version)
                            .u8(pds.parameter_id)
                            .u8(pds.level_type)
                            .opt(screen.map(|h| [h]).as_ref().map(|v| &v[..]))
                            .u8(time_range);
                        match held {
                            None => key.field(&[]),
                            Some(length) => {
                                length.write(&mut key);
                                &mut key
                            }
                        };
                        key.u16(n)
                            .field(&extension)
                            .field(&grid.value().to_be_bytes());
                        key
                    };
                    Ok((key_with(held), as_window.map(|w| key_with(Some(w)))))
                }
            }
        };
        let (key, window) = match key {
            Ok((key, window)) => (Ok(key), window),
            Err(why) => (Err(why), None),
        };
        Ok((
            Placed {
                key,
                window,
                coords,
            },
            describe,
        ))
    }
}

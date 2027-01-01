//! Tables B, C and D, and the code and flag tables.
//!
//! Every lookup takes a [`Descriptor`], which converts to and from the
//! `FXXYYY` number the WMO tables and eccodes key entries by: `12101` is
//! 0 12 101 and `301001` is 3 01 001.
//!
//! # Master table versions
//!
//! Section 1 of a message names the master table version it was encoded
//! with, and the Table B and Table D lookups take it. The latest tables ship
//! whole. An entry that an older version defines differently, or that an
//! older version has and the latest lacks, is held again with the versions it
//! applies to, so a message reads with the definitions it was written with.
//! An entry an older version doesn't define reads with the latest's
//! definition: the tables record how entries changed, not when each was
//! added.
//!
//! The tables were built from the versions `master_table_versions` lists:
//! 2, 6, and 13 to the latest. Every lookup reads a message with the version
//! `master_table_version_used` gives for the one it names: that version when
//! it is in the list, the next one up in the list when it isn't, and the
//! latest for a version newer than that. A reader reports both, so a host
//! can say when they differ.
//!
//! "Defines differently" means what changes a decoded value, or the unit it
//! is in: the scale, reference value or width of a Table B entry, its
//! `ValueKind` (Table C's operators 2 01, 2 02 and 2 07 leave code tables,
//! flag tables and characters alone), and a unit that means something else
//! (`J m-2` against `W m-2`). A name only reworded, or a unit only respelled
//! (`/m` and `m-1`), is not a change, and the lookup gives the latest's
//! wording. A descriptor that once named another element keeps that
//! element's name at the versions that had it.
//!
//! The Table C operator list and the code and flag tables are the latest
//! version's for every message.

#[cfg(feature = "wmo-tables")]
mod tables_eccodes;
#[cfg(feature = "wmo-tables")]
mod tables_local;
#[cfg(feature = "wmo-tables")]
mod tables_wmo;

#[cfg(feature = "code-tables")]
mod tables_code_flag;

#[cfg(feature = "wmo-tables")]
use std::collections::HashMap;
#[cfg(feature = "wmo-tables")]
use std::sync::Arc;

pub use crate::descriptor::Descriptor;
#[cfg(feature = "wmo-tables")]
use crate::descriptor::d;

/// The master table version the lookups read a message with when it names
/// `named`.
///
/// `named` itself when the tables were built from it (see
/// [`master_table_versions`]). Otherwise the next version up that they were
/// built from, and the latest for a version newer than the latest. So 7 to
/// 12 read as 13, which is what eccodes does too: its definitions for 7 to
/// 12 are links to 13's.
///
/// For 0, 1, 3, 4 and 5 this is more permissive than eccodes, which has no
/// tables for them and refuses such a message. No table of any version was
/// written for them either, so the next version up (2 or 6) is the nearest
/// definition there is, and reading with it, and saying so, serves the user
/// better than a refusal. A reader reports `named` and this version both,
/// and a host shows a note when they differ (ADR-0020 decision 2).
///
/// Every older definition the tables hold covers a run of versions that
/// starts just above a version they were built from, so `element` and
/// `sequence` answer for `named` exactly as they do for this version.
#[cfg(feature = "wmo-tables")]
pub fn master_table_version_used(named: u8) -> u8 {
    let known = master_table_versions();
    known
        .iter()
        .copied()
        .find(|&version| version >= named)
        .unwrap_or(LATEST_MASTER_TABLE_VERSION)
}

/// The newest master table version these tables hold.
#[cfg(feature = "wmo-tables")]
pub const LATEST_MASTER_TABLE_VERSION: u8 = tables_wmo::LATEST_MASTER_TABLE_VERSION;

/// Every master table version the tables were built from, ascending. The
/// last is [`LATEST_MASTER_TABLE_VERSION`].
///
/// A version missing from the list has no tables of its own here; see
/// [`master_table_version_used`] for the version a lookup reads it with.
#[cfg(feature = "wmo-tables")]
pub fn master_table_versions() -> &'static [u8] {
    tables_wmo::MASTER_TABLE_VERSIONS
}

/// What kind of value a Table B element holds.
#[cfg(feature = "wmo-tables")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ValueKind {
    /// A number: the stored integer plus the reference value, divided by ten
    /// to the power of the scale.
    Numeric,
    /// A code figure, whose meaning is in the element's code table.
    CodeTable,
    /// A set of flags, one bit each, as the element's flag table defines them.
    FlagTable,
    /// Text, in CCITT IA5, one character per eight bits of width.
    Character,
}

/// One Table B element: what a descriptor `0 XX YYY` names and how to read
/// its value.
///
/// The definition is the WMO's, a bundled local table's (see
/// [`local_table`]), or one a file's own tables message gave; see
/// [`is_local`](Self::is_local).
#[cfg(feature = "wmo-tables")]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct Element {
    descriptor: Descriptor,
    kind: ValueKind,
    scale: i8,
    reference: i64,
    width: u16,
    name: Text,
    unit: Text,
    local: bool,
}

/// A table's text: compiled in, or read from a file's tables message.
#[cfg(feature = "wmo-tables")]
#[derive(Debug, Clone)]
enum Text {
    Static(&'static str),
    Shared(Arc<str>),
}

#[cfg(feature = "wmo-tables")]
impl Text {
    fn as_str(&self) -> &str {
        match self {
            Self::Static(text) => text,
            Self::Shared(text) => text,
        }
    }
}

#[cfg(feature = "wmo-tables")]
impl PartialEq for Text {
    fn eq(&self, other: &Self) -> bool {
        self.as_str() == other.as_str()
    }
}

#[cfg(feature = "wmo-tables")]
impl Eq for Text {}

#[cfg(feature = "wmo-tables")]
impl std::hash::Hash for Text {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.as_str().hash(state);
    }
}

#[cfg(feature = "wmo-tables")]
impl Element {
    /// The descriptor.
    pub fn descriptor(&self) -> Descriptor {
        self.descriptor
    }

    /// The element's name, as the table words it.
    pub fn name(&self) -> &str {
        self.name.as_str()
    }

    /// The unit, as the table spells it: `K`, `m s-1`, `Code table`,
    /// `CCITT IA5`.
    pub fn unit(&self) -> &str {
        self.unit.as_str()
    }

    /// Whether the definition is a local table's, a bundled one or a file's
    /// own, rather than the WMO's. A local element has no code or flag table
    /// here: [`code_table`] holds the WMO's only.
    pub fn is_local(&self) -> bool {
        self.local
    }

    /// What kind of value the element holds.
    pub fn kind(&self) -> ValueKind {
        self.kind
    }

    /// The power of ten the stored value is divided by.
    pub fn scale(&self) -> i32 {
        i32::from(self.scale)
    }

    /// The reference value, added to the stored integer before scaling.
    pub fn reference(&self) -> i64 {
        self.reference
    }

    /// The data width in bits.
    pub fn width(&self) -> u32 {
        u32::from(self.width)
    }
}

/// Shorthand for the generated Table B rows.
#[cfg(feature = "wmo-tables")]
const fn e(
    descriptor: u32,
    kind: ValueKind,
    scale: i8,
    reference: i32,
    width: u16,
    name: &'static str,
    unit: &'static str,
) -> Element {
    Element {
        descriptor: d(descriptor),
        kind,
        scale,
        reference: reference as i64,
        width,
        name: Text::Static(name),
        unit: Text::Static(unit),
        local: false,
    }
}

/// Shorthand for the generated rows of a bundled local Table B.
#[cfg(feature = "wmo-tables")]
const fn le(
    descriptor: u32,
    kind: ValueKind,
    scale: i8,
    reference: i32,
    width: u16,
    name: &'static str,
    unit: &'static str,
) -> Element {
    let mut element = e(descriptor, kind, scale, reference, width, name, unit);
    element.local = true;
    element
}

#[cfg(feature = "wmo-tables")]
impl Element {
    /// An element a file's tables message defines.
    pub(crate) fn from_file(
        descriptor: Descriptor,
        kind: ValueKind,
        scale: i8,
        reference: i64,
        width: u16,
        name: Arc<str>,
        unit: Arc<str>,
    ) -> Self {
        Self {
            descriptor,
            kind,
            scale,
            reference,
            width,
            name: Text::Shared(name),
            unit: Text::Shared(unit),
            local: true,
        }
    }

    /// Whether `other` reads a value exactly as this does: the same kind,
    /// scale, reference value and width.
    pub(crate) fn same_coding(&self, other: &Element) -> bool {
        (self.kind, self.scale, self.reference, self.width)
            == (other.kind, other.scale, other.reference, other.width)
    }
}

/// The Table B element `descriptor` names, as master table version
/// `master_table_version` defines it.
///
/// `None` when neither that version nor the latest defines it: a local
/// descriptor (class 48 to 63, or entry 192 to 255), or an entry the latest
/// no longer has and that version didn't have either. A version the tables
/// weren't built from reads as [`master_table_version_used`] gives.
#[cfg(feature = "wmo-tables")]
pub fn element(descriptor: Descriptor, master_table_version: u8) -> Option<&'static Element> {
    // Versions 2 to 30 come from eccodes' copies, 31 on from the WMO's. Each
    // file is sorted by descriptor, and no two ranges overlap.
    for older in [tables_eccodes::OLDER_ELEMENTS, tables_wmo::OLDER_ELEMENTS] {
        let start = older.partition_point(|(_, _, e)| e.descriptor < descriptor);
        for (first, last, element) in &older[start..] {
            if element.descriptor != descriptor {
                break;
            }
            if (*first..=*last).contains(&master_table_version) {
                return Some(element);
            }
        }
    }
    let latest = tables_wmo::ELEMENTS;
    latest
        .binary_search_by_key(&descriptor, |e| e.descriptor)
        .ok()
        .map(|i| &latest[i])
}

/// The members of the Table D sequence `descriptor` names, in order, as
/// master table version `master_table_version` defines it.
///
/// A member may itself be a sequence, a replication or an operator; this is
/// one level of the expansion. `None` when neither that version nor the
/// latest defines the sequence. A version the tables weren't built from
/// reads as [`master_table_version_used`] gives.
#[cfg(feature = "wmo-tables")]
pub fn sequence(descriptor: Descriptor, master_table_version: u8) -> Option<&'static [Descriptor]> {
    let descriptor = descriptor.fxxyyy();
    for older in [tables_eccodes::OLDER_SEQUENCES, tables_wmo::OLDER_SEQUENCES] {
        let start = older.partition_point(|(_, _, d, _)| *d < descriptor);
        for (first, last, d, members) in &older[start..] {
            if *d != descriptor {
                break;
            }
            if (*first..=*last).contains(&master_table_version) {
                return Some(members);
            }
        }
    }
    let latest = tables_wmo::SEQUENCES;
    latest
        .binary_search_by_key(&descriptor, |(d, _)| *d)
        .ok()
        .map(|i| latest[i].1)
}

/// One center's local Table B and Table D, as one local table version gives
/// them. See [`local_table`].
#[cfg(feature = "wmo-tables")]
#[derive(Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct LocalTable {
    elements: &'static [Element],
    sequences: &'static [(u32, &'static [Descriptor])],
}

/// Shorthand for the generated local tables.
#[cfg(feature = "wmo-tables")]
const fn local(
    elements: &'static [Element],
    sequences: &'static [(u32, &'static [Descriptor])],
) -> LocalTable {
    LocalTable {
        elements,
        sequences,
    }
}

#[cfg(feature = "wmo-tables")]
impl LocalTable {
    /// The table's definition of the element `descriptor`, if it has one.
    pub fn element(&self, descriptor: Descriptor) -> Option<&'static Element> {
        let elements = self.elements;
        elements
            .binary_search_by_key(&descriptor, |e| e.descriptor)
            .ok()
            .map(|i| &elements[i])
    }

    /// The members of the table's sequence `descriptor`, if it has one.
    pub fn sequence(&self, descriptor: Descriptor) -> Option<&'static [Descriptor]> {
        let sequences = self.sequences;
        sequences
            .binary_search_by_key(&descriptor.fxxyyy(), |(d, _)| *d)
            .ok()
            .map(|i| sequences[i].1)
    }

    /// Every element the table defines, sorted by descriptor.
    pub fn elements(&self) -> &'static [Element] {
        self.elements
    }

    /// Every sequence the table defines, with its members, sorted by
    /// descriptor.
    pub fn sequences(&self) -> impl Iterator<Item = (Descriptor, &'static [Descriptor])> + use<> {
        self.sequences
            .iter()
            .map(|(code, members)| (d(*code), *members))
    }
}

/// The local table a message reads with when section 1 names
/// `master_table_version`, `local_table_version`, `center` and `sub_center`,
/// if this crate bundles it.
///
/// The key is eccodes' own (`definitions/bufr/section.3.def`): local table
/// version, center and sub-center exactly, with no fallback to another
/// sub-center, and master table version 19 apart, whose local tables are
/// keyed by both versions. The master table version is the one the message
/// names, not the one [`master_table_version_used`] reads it with.
///
/// The bundled tables are DWD's (center 78) and ECMWF's (center 98), from
/// eccodes' definitions. `None` for any other center, and for a version or
/// sub-center eccodes has no table for.
///
/// A message reads an element or sequence from its local table before the
/// master tables, as eccodes does, where the two differ: some local tables
/// define descriptors in the WMO's range too.
#[cfg(feature = "wmo-tables")]
pub fn local_table(
    master_table_version: u8,
    local_table_version: u8,
    centre: u16,
    sub_centre: u16,
) -> Option<&'static LocalTable> {
    let master = (master_table_version == 19).then_some(19);
    let key = (master, local_table_version, centre, sub_centre);
    let keys = tables_local::KEYS;
    keys.binary_search_by_key(&key, |&(m, v, c, s, _)| (m, v, c, s))
        .ok()
        .map(|i| &tables_local::TABLES[keys[i].4])
}

/// Table B and Table D entries that a file's own tables messages (data
/// category 11) define, which the messages after them read with.
#[cfg(feature = "wmo-tables")]
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct FileTables {
    pub(crate) elements: HashMap<Descriptor, Arc<Element>>,
    pub(crate) sequences: HashMap<Descriptor, Vec<Descriptor>>,
    /// The tables messages of the run: the first and last index.
    pub(crate) messages: (usize, usize),
    /// The first tables message of the run that couldn't be read, when one
    /// couldn't. The messages after the run are refused for it: their
    /// tables are incomplete.
    pub(crate) refused: Option<usize>,
}

/// Stands, in a refusal worked out once for every message that shares its
/// tables, for the local table the message names, and is replaced with it
/// per message: "local table version 8 of center 78, sub-center 0".
#[cfg(feature = "wmo-tables")]
pub(crate) const LOCAL_TABLE: &str = "\u{1}local table\u{1}";

/// What a refusal says of the local table a message names.
#[cfg(feature = "wmo-tables")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Origin {
    /// Nothing: a tables message, read with the master tables alone.
    Unnamed,
    /// [`LOCAL_TABLE`], for the caller to replace.
    Deferred,
    /// The center, sub-center and local table version.
    Named(u16, u16, u8),
}

#[cfg(feature = "wmo-tables")]
impl Origin {
    /// "local table version 8 of center 78, sub-center 0".
    pub(crate) fn text(centre: u16, sub_centre: u16, version: u8) -> String {
        format!("local table version {version} of center {centre}, sub-center {sub_centre}")
    }
}

/// Where a message's descriptors are looked up: the master tables of the
/// version used, under a bundled local table and a file's own tables when
/// either applies. A file's tables come first, then the local table, then
/// the master tables.
#[cfg(feature = "wmo-tables")]
#[derive(Debug, Clone, Copy)]
pub(crate) struct Lookup<'t> {
    /// The master table version used.
    pub(crate) version: u8,
    pub(crate) local: Option<&'static LocalTable>,
    pub(crate) file: Option<&'t FileTables>,
    /// The local table the message names, as a refusal names it.
    pub(crate) origin: Origin,
}

#[cfg(feature = "wmo-tables")]
impl<'t> Lookup<'t> {
    /// The master tables of `version` alone.
    pub(crate) fn master(version: u8) -> Self {
        Self {
            version,
            local: None,
            file: None,
            origin: Origin::Unnamed,
        }
    }

    /// Element `descriptor`. A local definition that reads a value exactly
    /// as the master's does gives way to the master's, so the element keeps
    /// the WMO's name and code table.
    pub(crate) fn element(&self, descriptor: Descriptor) -> Option<ElementRef> {
        let master = element(descriptor, self.version);
        let file = self.file.and_then(|file| file.elements.get(&descriptor));
        let local = self.local.and_then(|local| local.element(descriptor));
        let defined: Option<&Element> = file.map(|e| &**e).or(local);
        match (defined, master) {
            (Some(defined), Some(master)) if defined.same_coding(master) => {
                Some(ElementRef::Static(master))
            }
            (Some(_), _) => Some(match file {
                Some(element) => ElementRef::Shared(Arc::clone(element)),
                None => ElementRef::Static(local.expect("defined is the file's or the local's")),
            }),
            (None, master) => master.map(ElementRef::Static),
        }
    }

    /// Sequence `descriptor`'s members, and which table gave them.
    pub(crate) fn sequence(&self, descriptor: Descriptor) -> Option<(&'t [Descriptor], Source)> {
        self.file
            .and_then(|file| file.sequences.get(&descriptor))
            .map(|members| (members.as_slice(), Source::File))
            .or_else(|| {
                self.local
                    .and_then(|local| local.sequence(descriptor))
                    .map(|members| (members, Source::Local))
            })
            .or_else(|| sequence(descriptor, self.version).map(|m| (m, Source::Master)))
    }

    /// A table, as a refusal names it: "master table version 31".
    pub(crate) fn name(&self, source: Source) -> String {
        match (source, self.file, self.origin) {
            (Source::File, Some(file), _) => match file.messages {
                (first, last) if first == last => {
                    format!("the tables message {first} of this file")
                }
                (first, last) => format!("the tables messages {first} to {last} of this file"),
            },
            (Source::Local, _, Origin::Named(centre, sub_centre, version)) => {
                Origin::text(centre, sub_centre, version)
            }
            (Source::Local, _, _) => LOCAL_TABLE.to_owned(),
            _ => format!("master table version {}", self.version),
        }
    }

    /// The tables a refusal of a descriptor none of them defines names. For
    /// one in the WMO's part of its table, the master table version. For
    /// one in the part reserved for local use (`local`), the local tables
    /// read as well, "master table version 31 or local table version 8 of
    /// center 78, sub-center 0", or, with none to read, the local table
    /// version this reader doesn't have.
    pub(crate) fn names(&self, local: bool) -> String {
        let mut text = self.name(Source::Master);
        if local {
            if self.file.is_some() {
                text += &format!(" or {}", self.name(Source::File));
            }
            if self.local.is_some() {
                text += &format!(" or {}", self.name(Source::Local));
            }
            text += ": it is reserved for local use";
            if self.local.is_none() && self.file.is_none() {
                match self.origin {
                    Origin::Named(centre, sub_centre, version) => {
                        text += &format!(
                            ", and this reader has no {}",
                            Origin::text(centre, sub_centre, version)
                        );
                    }
                    Origin::Deferred => text += &format!(", and this reader has no {LOCAL_TABLE}"),
                    Origin::Unnamed => {}
                }
            }
        }
        text
    }
}

/// An element definition an entry keeps: one compiled in, or one a file's
/// tables message gave.
#[cfg(feature = "wmo-tables")]
#[derive(Debug, Clone)]
pub(crate) enum ElementRef {
    Static(&'static Element),
    Shared(Arc<Element>),
}

#[cfg(feature = "wmo-tables")]
impl std::ops::Deref for ElementRef {
    type Target = Element;

    fn deref(&self) -> &Element {
        match self {
            Self::Static(element) => element,
            Self::Shared(element) => element,
        }
    }
}

#[cfg(feature = "wmo-tables")]
impl PartialEq for ElementRef {
    fn eq(&self, other: &Self) -> bool {
        **self == **other
    }
}

/// Which table a definition came from.
#[cfg(feature = "wmo-tables")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Source {
    Master,
    Local,
    File,
}

/// One Table C operator.
#[cfg(feature = "wmo-tables")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct Operator {
    x: u8,
    y: Option<u16>,
    name: &'static str,
}

#[cfg(feature = "wmo-tables")]
impl Operator {
    /// The `XX` of `2 XX YYY`, which says what the operator does.
    pub fn x(&self) -> u8 {
        self.x
    }

    /// The `YYY` this entry is for, or `None` when Table C writes it as
    /// `YYY`: the operand, such as the bits 2 01 adds to a width.
    pub fn y(&self) -> Option<u16> {
        self.y
    }

    /// The operator's name, as Table C words it.
    pub fn name(&self) -> &'static str {
        self.name
    }
}

/// Shorthand for the generated Table C rows.
#[cfg(feature = "wmo-tables")]
const fn op(x: u8, y: Option<u16>, name: &'static str) -> Operator {
    Operator { x, y, name }
}

/// Every Table C operator, in table order.
#[cfg(feature = "wmo-tables")]
pub fn operators() -> &'static [Operator] {
    tables_wmo::OPERATORS
}

/// The Table C operator `descriptor` (`2 XX YYY`) is, if Table C has it.
///
/// An entry for this exact `YYY` (2 22 000) comes before one written `YYY`
/// (2 01 YYY). `None` for a descriptor that isn't `F` = 2, and for an
/// operator Table C doesn't list.
#[cfg(feature = "wmo-tables")]
pub fn operator(descriptor: Descriptor) -> Option<&'static Operator> {
    if descriptor.f() != 2 {
        return None;
    }
    find_operator(tables_wmo::OPERATORS, descriptor)
}

/// [`operator`] over any list, so the precedence can be tested on a list
/// that has both kinds of row for one `XX`. Table C at v47 has none (the
/// generator fails if a release does), so the shipped list can't show it.
#[cfg(feature = "wmo-tables")]
fn find_operator(all: &[Operator], descriptor: Descriptor) -> Option<&Operator> {
    let (x, y) = (descriptor.x(), u16::from(descriptor.y()));
    all.iter()
        .find(|op| op.x == x && op.y == Some(y))
        .or_else(|| all.iter().find(|op| op.x == x && op.y.is_none()))
}

/// Which values a code or flag table entry is for.
#[cfg(feature = "code-tables")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Figure {
    /// A code table entry for the code figures `first` to `last`, inclusive.
    /// Most are one figure; a range is usually reserved space.
    #[non_exhaustive]
    Code {
        /// The first code figure.
        first: u32,
        /// The last code figure, the same as `first` for one figure.
        last: u32,
    },
    /// A flag table entry for bits `first` to `last`, inclusive. Bit 1 is
    /// the most significant bit of the element's width.
    #[non_exhaustive]
    Bits {
        /// The first bit.
        first: u8,
        /// The last bit, the same as `first` for one bit.
        last: u8,
    },
    /// A flag table entry for when all of the element's bits are set, which
    /// the table writes as `All N` for an `N`-bit element. It is the missing
    /// value.
    AllBits(u8),
    /// A heading with no figure of its own, which groups the entries after
    /// it. 0 20 105's two headings say which of its two sets of meanings
    /// applies.
    Heading,
}

/// One entry of a code or flag table.
#[cfg(feature = "code-tables")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct CodeEntry {
    figure: Figure,
    name: &'static str,
    qualifiers: &'static [&'static str],
    states: FlagStates,
}

/// How a flag table entry's text reads its bits: whether it says what they
/// mean when set only, or when clear as well. The generator reads it from the
/// entry's text (`tools/gen_wmo_bufr_tables.py`), so a code table entry, a
/// heading and the missing value are [`FlagStates::Set`].
#[cfg(feature = "code-tables")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum FlagStates {
    /// The text says what the entry's bits mean when set, as 0 08 042's
    /// "Surface" does: a clear bit has no meaning of its own.
    Set,
    /// An entry of one bit whose text gives both states, as 0 40 023's
    /// "C band status (0 = On, 1 = Off)" and 0 25 096's "Channel 2 (0 if
    /// on, 1 if off)" do.
    Both,
    /// An entry of several bits whose text is a key to each of them, set or
    /// clear, as 0 33 052's "one per data block containing: 0 = valid
    /// measurement, 1 = invalid" and 0 25 045's "if bit position is set to
    /// 1, then channel is present, if bit position is set to 0, then
    /// channel is not present" are.
    Legend,
}

#[cfg(feature = "code-tables")]
impl CodeEntry {
    /// Which values the entry is for.
    pub fn figure(&self) -> Figure {
        self.figure
    }

    /// What the value means, as the table words it. Empty for an entry the
    /// table words only through its qualifiers.
    pub fn name(&self) -> &'static str {
        self.name
    }

    /// The table's further columns for this entry, when it has them: a
    /// grouping (0 02 004's "Evaporation" and "Evapotranspiration"), a second
    /// part of the meaning (0 11 037's peak beside its average), or a note.
    pub fn qualifiers(&self) -> &'static [&'static str] {
        self.qualifiers
    }

    /// Whether the text says what the entry's flags mean when clear as well
    /// as when set.
    pub fn states(&self) -> FlagStates {
        self.states
    }
}

/// Shorthand for the generated code and flag table rows.
#[cfg(feature = "code-tables")]
const fn c(figure: Figure, name: &'static str, qualifiers: &'static [&'static str]) -> CodeEntry {
    CodeEntry {
        figure,
        name,
        qualifiers,
        states: FlagStates::Set,
    }
}

/// A generated flag table row of one bit whose text gives both states.
#[cfg(feature = "code-tables")]
const fn both(
    figure: Figure,
    name: &'static str,
    qualifiers: &'static [&'static str],
) -> CodeEntry {
    CodeEntry {
        figure,
        name,
        qualifiers,
        states: FlagStates::Both,
    }
}

/// A generated flag table row of several bits whose text is a key to each.
#[cfg(feature = "code-tables")]
const fn legend(
    figure: Figure,
    name: &'static str,
    qualifiers: &'static [&'static str],
) -> CodeEntry {
    CodeEntry {
        figure,
        name,
        qualifiers,
        states: FlagStates::Legend,
    }
}

/// One element's code or flag table.
#[cfg(feature = "code-tables")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct CodeTable {
    descriptor: Descriptor,
    entries: &'static [CodeEntry],
}

#[cfg(feature = "code-tables")]
impl CodeTable {
    /// The element the table is for.
    pub fn descriptor(&self) -> Descriptor {
        self.descriptor
    }

    /// Every entry, in table order, headings included.
    pub fn entries(&self) -> &'static [CodeEntry] {
        self.entries
    }

    /// Every code table entry whose figures include `code`, in table order.
    ///
    /// Usually one or none. More than one when the table gives a code
    /// different meanings under different headings, as 0 20 105 does
    /// depending on 0 20 104. A flag table has no code figures, so this
    /// finds nothing in one.
    pub fn for_code(&self, code: u32) -> impl Iterator<Item = &'static CodeEntry> + use<> {
        self.entries.iter().filter(move |entry| {
            matches!(entry.figure, Figure::Code { first, last, .. } if (first..=last).contains(&code))
        })
    }
}

/// The code or flag table for the Table B element `descriptor`, at the latest
/// master table version.
///
/// `None` for an element that isn't a code or flag table, and for one whose
/// table the WMO publishes elsewhere rather than in BUFR's own code tables:
/// the originating centers (0 01 033, Common Code Table C-1), the satellites
/// (0 01 007), and the like.
#[cfg(feature = "code-tables")]
pub fn code_table(descriptor: Descriptor) -> Option<CodeTable> {
    let all = tables_code_flag::CODE_TABLES;
    all.binary_search_by_key(&descriptor.fxxyyy(), |(d, _)| *d)
        .ok()
        .map(|i| CodeTable {
            descriptor,
            entries: all[i].1,
        })
}

#[cfg(all(test, feature = "wmo-tables"))]
mod tests {
    use super::*;

    /// Every older definition's range, from both files.
    fn ranges() -> Vec<(u8, u8)> {
        let elements = [tables_eccodes::OLDER_ELEMENTS, tables_wmo::OLDER_ELEMENTS];
        let sequences = [tables_eccodes::OLDER_SEQUENCES, tables_wmo::OLDER_SEQUENCES];
        let mut out: Vec<(u8, u8)> = elements
            .iter()
            .flat_map(|o| o.iter().map(|(f, l, _)| (*f, *l)))
            .collect();
        out.extend(
            sequences
                .iter()
                .flat_map(|o| o.iter().map(|(f, l, _, _)| (*f, *l))),
        );
        out
    }

    /// The version used and the generated ranges agree: a range holds every
    /// version that reads as one of the versions inside it, and no other, so
    /// a lookup for a named version and for the version used answer alike.
    #[test]
    fn every_range_holds_whole_runs_of_the_version_used() {
        let ranges = ranges();
        assert!(ranges.len() > 100, "only {} ranges", ranges.len());
        for named in 0..=u8::MAX {
            let used = master_table_version_used(named);
            assert!(
                master_table_versions().contains(&used),
                "v{named} reads as v{used}"
            );
            for &(first, last) in &ranges {
                assert_eq!(
                    (first..=last).contains(&named),
                    (first..=last).contains(&used),
                    "v{named} reads as v{used}, and the range {first} to {last} holds one of them"
                );
            }
        }
    }

    /// An exact `YYY` row answers before a row written `YYY` for the same
    /// `XX`, whichever comes first in the list.
    #[test]
    fn an_exact_operator_row_comes_before_a_yyy_row() {
        let rows = [
            op(5, None, "any"),
            op(5, Some(7), "seven"),
            op(6, Some(1), "six one"),
        ];
        let name = |n| find_operator(&rows, d(n)).map(|o| o.name);
        assert_eq!(name(205_007), Some("seven"));
        assert_eq!(name(205_008), Some("any"));
        assert_eq!(name(206_001), Some("six one"));
        assert_eq!(name(206_002), None);
    }
}

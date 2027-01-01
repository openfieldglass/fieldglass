//! Reading section 4 of a message, compressed or not: [`Subset`] and its
//! [`Entry`]s.
//!
//! One walk of the descriptors serves both layouts. Only how a value is
//! read differs: in an uncompressed message it is the next bits, and in a
//! compressed one it is a local reference value, an increment width, and the
//! subset's increment (`Layout`).

use crate::Descriptor;
use crate::expand::{Expansion, Node, ReplicationCount};
use crate::message::Refusal;
use crate::operators::{self, Coding, Operators};
use crate::tables::{self, Element, ElementRef, Lookup};
use fieldglass_core::error::counted;

/// How many descriptors one subset's decode may visit: each element,
/// operator and replication counted each time it is read, each repetition
/// of data a delayed repetition (0 31 011, 0 31 012) repeats counted as if it
/// were read again, and each repetition of no descriptors at all (a
/// replication of an empty Table D sequence, which a file's own tables may
/// define) counted as one. A larger subset is refused as unsupported, and a
/// replication count that alone would take the subset past the limit is
/// refused before its first repetition.
///
/// Nested delayed replications multiply: two factors of 0 31 002 can ask
/// for 65535 x 65535 repetitions from four octets, and a repetition of
/// operators alone reads no bits at all. This bounds the work and the
/// memory a subset can take.
///
/// The limit may rise in a later release, never fall: a message read today
/// stays readable.
pub const MAX_SUBSET_DESCRIPTORS: u64 = 1 << 20;

/// How many descriptors a decode may visit over all of a message's subsets,
/// counted as [`MAX_SUBSET_DESCRIPTORS`] counts them: the subset count times
/// the descriptors in each. Finding where a subset starts walks every subset
/// before it, so this bounds that walk. A compressed message's subsets all
/// have the same descriptors, and each read walks them all, so it bounds
/// reading every subset in turn. A subset past the bound is refused as
/// unsupported.
///
/// The limit may rise in a later release, never fall: a message read today
/// stays readable.
pub const MAX_MESSAGE_DESCRIPTORS: u64 = 1 << 26;

/// How many descriptors reading a tables message (data category 11) may
/// visit, all its subsets together. The reader reads a file's tables
/// messages when it opens the file, so this is far below
/// [`MAX_MESSAGE_DESCRIPTORS`]: NCEP's DX tables messages visit a few
/// thousand. A tables message past it is refused as unsupported.
///
/// The limit may rise in a later release, never fall: a message read today
/// stays readable.
pub const MAX_TABLES_MESSAGE_DESCRIPTORS: u64 = 1 << 18;

/// One data subset, one report, as its entries in descriptor order.
///
/// Operators are applied, not listed: an element read under 2 01, 2 02 or
/// 2 07 carries the width, scale and reference it was read with.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct Subset {
    entries: Vec<Entry>,
}

impl Subset {
    /// The entries, in the order the descriptors give.
    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }
}

/// One entry of a [`Subset`].
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum Entry {
    /// A value: a Table B element's, or the characters 2 05 inserts.
    Element(ElementEntry),
    /// A replication and its repetitions.
    Replication(ReplicationEntry),
    /// A new reference value an element descriptor defines under 2 03. It
    /// is no value of its own: the element reads with it from 2 03 255 on.
    NewReference(NewReference),
}

/// An element's value, and how it was read.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct ElementEntry {
    descriptor: Descriptor,
    element: Option<ElementRef>,
    width: u32,
    scale: i32,
    reference: i64,
    value: Value,
}

impl ElementEntry {
    /// The element descriptor, or the 2 05 YYY operator for the characters
    /// it inserts, which have no descriptor of their own.
    pub fn descriptor(&self) -> Descriptor {
        self.descriptor
    }

    /// The element's Table B entry: the master table version's, or the
    /// local one the message reads with where that defines the element (see
    /// [`Element::is_local`]). `None` for 2 05's characters, and for an
    /// element the tables don't define, which only a 2 06 before it lets
    /// the reader step over.
    pub fn element(&self) -> Option<&Element> {
        self.element.as_deref()
    }

    /// The element's width in bits, with the operators in force applied:
    /// what the value takes in an uncompressed message. In a compressed one
    /// it is the width of the local reference value; the subset's increment
    /// has its own width.
    pub fn width(&self) -> u32 {
        self.width
    }

    /// The power of ten the stored value plus the reference was divided by:
    /// Table B's, with 2 02 and 2 07 applied. 0 for text.
    pub fn scale(&self) -> i32 {
        self.scale
    }

    /// The reference value added to the stored value: Table B's, or the one
    /// 2 03 defined, multiplied under 2 07. 0 for text.
    pub fn reference(&self) -> i64 {
        self.reference
    }

    /// The value.
    pub fn value(&self) -> &Value {
        &self.value
    }

    /// The code or flag table entries for the value: for a code table, the
    /// entry for the figure; for a flag table, the entry of each of
    /// [`flag_meanings`](Self::flag_meanings), in its order. Empty for an
    /// element that isn't a code or flag table, a missing value, a code
    /// figure its table doesn't list, a flag table value that sets no bit an
    /// entry names and has no entry that says what a clear bit means, an
    /// element whose table the WMO publishes elsewhere (see
    /// [`tables::code_table`]), and a local element, whose code tables
    /// aren't bundled.
    #[cfg(feature = "code-tables")]
    pub fn meanings(&self) -> Vec<&'static tables::CodeEntry> {
        let Some((kind, table, figure)) = self.coded() else {
            return Vec::new();
        };
        match kind {
            tables::ValueKind::CodeTable => table.for_code(figure).collect(),
            tables::ValueKind::FlagTable => self
                .flag_meanings()
                .iter()
                .filter_map(FlagMeaning::entry)
                .collect(),
            _ => Vec::new(),
        }
    }

    /// What a flag table value means, bit by bit, bit 1 being the most
    /// significant of the element's width. In table order, which is bit
    /// order, with a set bit no entry names at its place:
    ///
    /// - [`FlagMeaning::Set`] for each entry whose text says what its bits
    ///   mean when set ([`FlagStates::Set`](tables::FlagStates::Set)) and
    ///   that has a bit set;
    /// - [`FlagMeaning::State`] for each entry of one bit whose text gives
    ///   both states ([`FlagStates::Both`](tables::FlagStates::Both)), set or
    ///   clear, with which it is, so a flag reads the same whatever the
    ///   other bits are (#2754);
    /// - [`FlagMeaning::Legend`] for each entry of several bits whose text
    ///   is a key to each of them
    ///   ([`FlagStates::Legend`](tables::FlagStates::Legend)), at every
    ///   value;
    /// - [`FlagMeaning::Unlisted`] for each bit set that no entry covers.
    ///
    /// Only bits within the element's width count, so an element 2 06 reads
    /// at fewer bits than its table counts has no entries past its width.
    /// Empty for an element that isn't a flag table, a missing value, a
    /// value with no bit set and no entry that gives a clear bit a meaning,
    /// an element whose table isn't bundled, and a local element.
    #[cfg(feature = "code-tables")]
    pub fn flag_meanings(&self) -> Vec<FlagMeaning> {
        use tables::{Figure, FlagStates, ValueKind};
        let Some((ValueKind::FlagTable, table, figure)) = self.coded() else {
            return Vec::new();
        };
        let width = self.width;
        // Called only with a bit from 1 to the width.
        let set = |bit: u32| (u64::from(figure) >> (width - bit)) & 1 == 1;
        // (the bit it sits at, the meaning), sorted by bit at the end.
        let mut out: Vec<(u32, FlagMeaning)> = Vec::new();
        for entry in table.entries() {
            let Figure::Bits { first, last } = entry.figure() else {
                continue;
            };
            let bits = (u32::from(first)..=u32::from(last)).filter(|bit| (1..=width).contains(bit));
            let (mut any, mut any_set) = (false, false);
            for bit in bits {
                any = true;
                any_set |= set(bit);
            }
            let meaning = match entry.states() {
                FlagStates::Both if any => FlagMeaning::State {
                    entry,
                    set: any_set,
                },
                FlagStates::Legend if any => FlagMeaning::Legend(entry),
                _ if any_set => FlagMeaning::Set(entry),
                _ => continue,
            };
            out.push((u32::from(first), meaning));
        }
        for bit in 1..=width {
            let named = table.entries().iter().any(|entry| {
                matches!(entry.figure(), Figure::Bits { first, last }
                    if (u32::from(first)..=u32::from(last)).contains(&bit))
            });
            if set(bit) && !named {
                out.push((bit, FlagMeaning::Unlisted { bit }));
            }
        }
        out.sort_by_key(|(bit, _)| *bit);
        out.into_iter().map(|(_, meaning)| meaning).collect()
    }

    /// The element's kind, its bundled code or flag table and its figure,
    /// when it is a code or flag table element of the WMO's with a value
    /// that can be a figure.
    #[cfg(feature = "code-tables")]
    fn coded(&self) -> Option<(tables::ValueKind, tables::CodeTable, u32)> {
        let (Some(element), Value::Number(number)) = (self.element(), &self.value) else {
            return None;
        };
        if element.is_local() {
            return None;
        }
        let table = tables::code_table(self.descriptor)?;
        if *number < 0.0 || number.fract() != 0.0 || *number > f64::from(u32::MAX) {
            return None;
        }
        Some((element.kind(), table, *number as u32))
    }
}

/// What one entry or bit of a flag table value means; see
/// [`ElementEntry::flag_meanings`].
#[cfg(feature = "code-tables")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum FlagMeaning {
    /// An entry with a bit set, whose text says what its bits mean when set.
    Set(&'static tables::CodeEntry),
    /// An entry of one bit whose text gives both states, as "C band status
    /// (0 = On, 1 = Off)" does, and whether the bit is set.
    State {
        /// The entry.
        entry: &'static tables::CodeEntry,
        /// Whether its bit is set.
        set: bool,
    },
    /// An entry of several bits whose text is a key to each of them, set or
    /// clear, as 0 33 052's "0 = valid measurement, 1 = invalid" is.
    Legend(&'static tables::CodeEntry),
    /// A bit within the element's width that is set and that no entry of
    /// the table covers.
    Unlisted {
        /// The bit, 1 being the most significant of the element's width.
        bit: u32,
    },
}

#[cfg(feature = "code-tables")]
impl FlagMeaning {
    /// The table entry, or `None` for [`FlagMeaning::Unlisted`].
    pub fn entry(&self) -> Option<&'static tables::CodeEntry> {
        match *self {
            Self::Set(entry) | Self::State { entry, .. } | Self::Legend(entry) => Some(entry),
            Self::Unlisted { .. } => None,
        }
    }
}

/// An element's value.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum Value {
    /// Every bit set: no value was reported (WMO-No. 306, Regulation
    /// 94.1.5). A 1-bit element, 0 31 031 (data present indicator) among
    /// them, is never missing, since all ones is a value for it; the
    /// regulation excepts Class 31's operator qualifiers.
    ///
    /// In a compressed message that is every bit of the subset's increment
    /// set (Regulation 94.1.6), or every bit of the local reference value
    /// set, which is missing in every subset whatever increments follow it
    /// (Regulation 94.1.7). The 1-bit exception holds there too: an
    /// increment of 1 bit that is 1 is a value for a 1-bit element.
    ///
    /// Text whose every bit is clear reads as missing too. The specification
    /// says all ones, but eccodes writes a missing text as zero octets, and
    /// reads one back as missing, so files it wrote carry them; text of
    /// nothing but NUL characters is no text.
    Missing,
    /// A number, a code figure or a flag table's bits: the stored value
    /// plus the reference, over ten to the scale.
    Number(f64),
    /// Text, one character per octet (CCITT IA5), as the message holds it,
    /// trailing spaces included. An octet past 127, which IA5 doesn't have,
    /// reads as the Latin-1 character of that number. In a compressed
    /// message a subset's text is as many octets as its increment width
    /// says, which may differ from the element's width.
    Text(String),
    /// Bits 2 06 describes and the reader can't read: an element the tables
    /// don't define, or a character element of a width that isn't whole
    /// characters. The entry gives the descriptor and the width skipped.
    Skipped,
}

/// A replication, and what it read.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct ReplicationEntry {
    descriptor: Descriptor,
    factor: Option<ElementEntry>,
    repetitions: Vec<Vec<Entry>>,
}

impl ReplicationEntry {
    /// The replication descriptor, `1 XX YYY`.
    pub fn descriptor(&self) -> Descriptor {
        self.descriptor
    }

    /// The delayed replication or repetition factor, as read: 0 31 000,
    /// 001, 002, 011 or 012 and its count. `None` for a fixed replication.
    pub fn factor(&self) -> Option<&ElementEntry> {
        self.factor.as_ref()
    }

    /// The entries of each repetition, in order. Under a delayed repetition
    /// (0 31 011, 0 31 012) the data was read once and each repetition holds
    /// the same entries.
    pub fn repetitions(&self) -> &[Vec<Entry>] {
        &self.repetitions
    }
}

/// A reference value 2 03 defines for an element.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct NewReference {
    descriptor: Descriptor,
    width: u32,
    reference: i64,
}

impl NewReference {
    /// The element whose reference value this is.
    pub fn descriptor(&self) -> Descriptor {
        self.descriptor
    }

    /// The bits it took, the YYY of 2 03 YYY.
    pub fn width(&self) -> u32 {
        self.width
    }

    /// The reference value.
    pub fn reference(&self) -> i64 {
        self.reference
    }
}

/// Section 4's data after its four-octet header, read bit by bit, most
/// significant first.
pub(crate) struct Bits<'a> {
    bytes: &'a [u8],
    /// The next bit, from the first bit of `bytes`.
    at: u64,
}

impl<'a> Bits<'a> {
    pub(crate) fn new(bytes: &'a [u8], at: u64) -> Self {
        Self { bytes, at }
    }

    pub(crate) fn position(&self) -> u64 {
        self.at
    }

    fn left(&self) -> u64 {
        (self.bytes.len() as u64 * 8).saturating_sub(self.at)
    }

    fn take(&mut self, width: u64, descriptor: Descriptor) -> Result<u64, Refusal> {
        if width > self.left() {
            return Err(Refusal::malformed(format!(
                "section 4 ends {} into {descriptor}, which is {} wide",
                counted(self.left(), "bit"),
                counted(width, "bit")
            ))
            .naming(descriptor));
        }
        let start = self.at;
        self.at += width;
        Ok(start)
    }

    /// The next `width` bits, at most 64, as an unsigned number.
    fn read(&mut self, width: u32, descriptor: Descriptor) -> Result<u64, Refusal> {
        debug_assert!(width <= 64);
        let mut at = self.take(u64::from(width), descriptor)?;
        let mut left = width;
        let mut value = 0u64;
        while left > 0 {
            // In bounds: `take` checked the bits are there.
            let byte = u64::from(self.bytes[(at / 8) as usize]);
            let offset = (at % 8) as u32;
            let n = (8 - offset).min(left);
            let bits = (byte >> (8 - offset - n)) & ((1 << n) - 1);
            value = (value << n) | bits;
            at += u64::from(n);
            left -= n;
        }
        Ok(value)
    }

    fn skip(&mut self, width: u64, descriptor: Descriptor) -> Result<(), Refusal> {
        self.take(width, descriptor).map(|_| ())
    }

    /// Step over `count` increments of `width` bits each, and return the
    /// one at `index`, read by `read` from where it starts. The bits after
    /// the last increment come next.
    fn increment<T>(
        &mut self,
        width: u64,
        count: u64,
        index: u64,
        descriptor: Descriptor,
        read: impl FnOnce(&mut Self) -> Result<T, Refusal>,
    ) -> Result<T, Refusal> {
        // At most 63 octets for each of at most 65535 subsets.
        let start = self.take(width * count, descriptor)?;
        let end = self.at;
        self.at = start + width * index;
        let value = read(self);
        self.at = end;
        value
    }

    /// `width` bits, a multiple of 8, as text: missing when every bit is
    /// set, or every bit is clear (see [`Value::Missing`]).
    fn text(&mut self, width: u32, descriptor: Descriptor) -> Result<Value, Refusal> {
        self.take(u64::from(width), descriptor)?;
        self.at -= u64::from(width);
        let octets = (0..width / 8)
            .map(|_| self.read(8, descriptor).map(|b| b as u8))
            .collect::<Result<Vec<u8>, _>>()?;
        let all = |octet| !octets.is_empty() && octets.iter().all(|&b| b == octet);
        Ok(if all(0xFF) || all(0) {
            Value::Missing
        } else {
            Value::Text(octets.iter().map(|&b| char::from(b)).collect())
        })
    }
}

/// Every one of `width` bits set, `width` at most 64.
fn all_ones(width: u32) -> u64 {
    if width >= 64 {
        u64::MAX
    } else {
        (1u64 << width) - 1
    }
}

/// The value a stored value stands for, `None` being missing, with
/// `reference` added and scaled by ten to the `scale`.
fn number(stored: Option<u128>, scale: i32, reference: i64) -> Value {
    let Some(stored) = stored else {
        return Value::Missing;
    };
    // A stored value is at most 64 bits, plus a 63-bit increment when
    // compressed, so the sum fits.
    let sum = (stored as i128 + i128::from(reference)) as f64;
    Value::Number(match scale {
        0 => sum,
        s if s > 0 => sum / 10f64.powi(s),
        s => sum * 10f64.powi(-s),
    })
}

/// How section 4 holds a message's subsets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Layout {
    /// One subset after the other, each value at its width.
    Uncompressed,
    /// Element by element across all `subsets` (Regulation 94.6.3, note
    /// 2): the local reference value R0 at the element's width, a 6-bit
    /// increment width NBINC, then one increment of NBINC bits per subset,
    /// NBINC octets for characters. `subset` is the one read. With `check`,
    /// every subset's delayed replication count is read and checked to be
    /// the same; without it, only `subset`'s is read.
    Compressed {
        subsets: u64,
        subset: u64,
        check: bool,
    },
}

/// The width of a compressed element's increment width, NBINC.
const NBINC_WIDTH: u32 = 6;

/// A count of descriptors visited, against one subset's bound and the
/// message's.
#[derive(Clone, Copy)]
struct Budget {
    subset: u64,
    message: u64,
    /// A lower bound on `message`, and the refusal past it.
    cap: Option<(u64, fn() -> Refusal)>,
}

impl Budget {
    fn spend(&mut self, n: u64) -> Result<(), Refusal> {
        self.subset = self.subset.saturating_add(n);
        self.message = self.message.saturating_add(n);
        if let Some((cap, refusal)) = self.cap
            && self.message > cap
        {
            return Err(refusal());
        }
        if self.subset > MAX_SUBSET_DESCRIPTORS {
            return Err(Refusal::unsupported(format!(
                "the subset's replications resolve to more than {MAX_SUBSET_DESCRIPTORS} descriptors, this reader's limit"
            )));
        }
        if self.message > MAX_MESSAGE_DESCRIPTORS {
            return Err(Refusal::unsupported(format!(
                "the message's subsets resolve to more than {MAX_MESSAGE_DESCRIPTORS} descriptors in all, this reader's limit"
            )));
        }
        Ok(())
    }

    /// Refuse, as [`spend`](Self::spend) would, when `n` more visits don't
    /// fit, without spending them.
    fn afford(&self, n: u64) -> Result<(), Refusal> {
        let mut probe = *self;
        probe.spend(n)
    }
}

/// One walk of section 4: subset after subset when it is uncompressed, or
/// one subset through every element when it is compressed.
pub(crate) struct Decoder<'a> {
    bits: Bits<'a>,
    layout: Layout,
    lookup: Lookup<'a>,
    ops: Operators,
    budget: Budget,
}

impl<'a> Decoder<'a> {
    /// A decoder at bit `at` of `data`, section 4 after its header, laid out
    /// as `layout`, for a message whose descriptors `lookup` finds.
    /// `spent` is what the subsets before this one visited, counted against
    /// [`MAX_MESSAGE_DESCRIPTORS`].
    pub(crate) fn new(
        data: &'a [u8],
        at: u64,
        layout: Layout,
        lookup: Lookup<'a>,
        spent: u64,
    ) -> Self {
        Self {
            bits: Bits::new(data, at),
            layout,
            lookup,
            ops: Operators::default(),
            budget: Budget {
                subset: 0,
                message: spent,
                cap: None,
            },
        }
    }

    /// The decoder, refusing with `refusal` once the subsets visit more
    /// than `cap` descriptors in all, `spent` included.
    pub(crate) fn capped(mut self, cap: u64, refusal: fn() -> Refusal) -> Self {
        self.budget.cap = Some((cap, refusal));
        self
    }

    /// What one subset's walk visited, counted as [`MAX_SUBSET_DESCRIPTORS`]
    /// counts it.
    pub(crate) fn spent_on_subset(&self) -> u64 {
        self.budget.subset
    }

    /// Whether this is the walk that checks a compressed message's layout.
    fn checking(&self) -> bool {
        matches!(self.layout, Layout::Compressed { check: true, .. })
    }

    /// A number `width` bits wide: its stored value, before the reference
    /// is added, or `None` when it is missing, which all ones is when
    /// `can_be_missing`. Compressed, the stored value is R0 plus this
    /// subset's increment, and missing when the increment is all ones
    /// (Regulation 94.6.3, note 2), or in every subset when R0 is all ones,
    /// whatever increments follow it (Regulation 94.1.7).
    fn stored(
        &mut self,
        width: u32,
        can_be_missing: bool,
        descriptor: Descriptor,
    ) -> Result<Option<u128>, Refusal> {
        let missing = |raw: u64, width: u32| can_be_missing && raw == all_ones(width);
        let r0 = self.bits.read(width, descriptor)?;
        let Layout::Compressed {
            subsets, subset, ..
        } = self.layout
        else {
            return Ok((!missing(r0, width)).then_some(u128::from(r0)));
        };
        let nbinc = self.bits.read(NBINC_WIDTH, descriptor)? as u32;
        if missing(r0, width) {
            self.bits.skip(u64::from(nbinc) * subsets, descriptor)?;
            return Ok(None);
        }
        if nbinc == 0 {
            return Ok(Some(u128::from(r0)));
        }
        let increment =
            self.bits
                .increment(u64::from(nbinc), subsets, subset, descriptor, |bits| {
                    bits.read(nbinc, descriptor)
                })?;
        Ok((!missing(increment, nbinc)).then_some(u128::from(r0) + u128::from(increment)))
    }

    /// A delayed replication factor `width` bits wide, as stored. Compressed,
    /// every subset must have the same count (refused as malformed when they
    /// don't), so only the walk that checks reads them all.
    fn count(&mut self, width: u32, descriptor: Descriptor) -> Result<u128, Refusal> {
        let r0 = u128::from(self.bits.read(width, descriptor)?);
        let Layout::Compressed {
            subsets,
            subset,
            check,
        } = self.layout
        else {
            return Ok(r0);
        };
        let nbinc = self.bits.read(NBINC_WIDTH, descriptor)? as u32;
        if nbinc == 0 {
            return Ok(r0);
        }
        let increment = self.bits.increment(
            u64::from(nbinc),
            subsets,
            if check { 0 } else { subset },
            descriptor,
            |bits| {
                let first = bits.read(nbinc, descriptor)?;
                if check {
                    for other in 1..subsets {
                        let increment = bits.read(nbinc, descriptor)?;
                        if increment != first {
                            return Err(Refusal::malformed(format!(
                                "the subsets of a compressed message must share each delayed replication count, and delayed replication factor {descriptor} gives subset 0 {} and subset {other} {}",
                                r0 + u128::from(first),
                                r0 + u128::from(increment),
                            ))
                            .naming(descriptor));
                        }
                    }
                }
                Ok(first)
            },
        )?;
        Ok(r0 + u128::from(increment))
    }

    /// Text `width` bits wide, a whole number of octets. Compressed, R0 is
    /// the text every subset shares when NBINC is 0; otherwise each subset's
    /// text is its increment, NBINC octets long. R0 all ones is missing in
    /// every subset, whatever increments follow it (Regulation 94.1.7).
    fn text(&mut self, width: u32, descriptor: Descriptor) -> Result<Value, Refusal> {
        let Layout::Compressed {
            subsets, subset, ..
        } = self.layout
        else {
            return self.bits.text(width, descriptor);
        };
        let r0 = self.bits.position();
        // No bits (2 05 000, or 2 06 000 before a character element) are
        // not all ones.
        let mut r0_missing = width > 0;
        for _ in 0..width / 8 {
            r0_missing &= self.bits.read(8, descriptor)? == 0xff;
        }
        let nbinc = self.bits.read(NBINC_WIDTH, descriptor)? as u32;
        if r0_missing {
            self.bits.skip(u64::from(nbinc) * 8 * subsets, descriptor)?;
            return Ok(Value::Missing);
        }
        if nbinc == 0 {
            let end = self.bits.position();
            self.bits.at = r0;
            let value = self.bits.text(width, descriptor);
            self.bits.at = end;
            return value;
        }
        let width = nbinc * 8;
        self.bits
            .increment(u64::from(width), subsets, subset, descriptor, |bits| {
                bits.text(width, descriptor)
            })
    }

    /// Step over `width` bits 2 06 describes. Compressed, R0, NBINC and the
    /// increments, NBINC octets each when `octets`.
    fn skip(&mut self, width: u32, octets: bool, descriptor: Descriptor) -> Result<(), Refusal> {
        self.bits.skip(u64::from(width), descriptor)?;
        if let Layout::Compressed { subsets, .. } = self.layout {
            let nbinc = self.bits.read(NBINC_WIDTH, descriptor)?;
            let each = if octets { nbinc * 8 } else { nbinc };
            self.bits.skip(each * subsets, descriptor)?;
        }
        Ok(())
    }

    pub(crate) fn position(&self) -> u64 {
        self.bits.position()
    }

    pub(crate) fn spent(&self) -> u64 {
        self.budget.message
    }

    /// Read the next subset. With `BUILD` false the entries aren't kept,
    /// only the bits stepped over.
    pub(crate) fn subset<const BUILD: bool>(
        &mut self,
        expansion: &Expansion,
    ) -> Result<Subset, Refusal> {
        // Table C note 1: operators end with the subset.
        self.ops = Operators::default();
        self.budget.subset = 0;
        let mut entries = Vec::new();
        self.nodes::<BUILD>(expansion.nodes(), &mut entries)?;
        Ok(Subset { entries })
    }

    fn nodes<const BUILD: bool>(
        &mut self,
        nodes: &[Node],
        out: &mut Vec<Entry>,
    ) -> Result<(), Refusal> {
        for node in nodes {
            self.budget.spend(1)?;
            match node {
                Node::Element(descriptor) => self.element::<BUILD>(*descriptor, out)?,
                Node::Operator(descriptor) if descriptor.x() == 5 => {
                    let width = u32::from(descriptor.y()) * 8;
                    let value = self.text(width, *descriptor)?;
                    if BUILD {
                        out.push(Entry::Element(ElementEntry {
                            descriptor: *descriptor,
                            element: None,
                            width,
                            scale: 0,
                            reference: 0,
                            value,
                        }));
                    }
                }
                Node::Operator(descriptor) => self.ops.apply(*descriptor)?,
                Node::Replication(replication) => {
                    let (factor, count, data_repeats) = match replication.count() {
                        ReplicationCount::Fixed(n) => (None, u64::from(n), false),
                        ReplicationCount::Delayed(descriptor) => {
                            let factor = self.factor(descriptor)?;
                            let Value::Number(count) = factor.value else {
                                unreachable!("a factor is never missing or text");
                            };
                            (
                                Some(factor),
                                count as u64,
                                matches!(descriptor.y(), 11 | 12),
                            )
                        }
                    };
                    let members = replication.members();
                    // Each repetition visits every member at least once (a
                    // delayed repetition counts its copies as visits), so a
                    // count the budget can't pay is refused before the
                    // first. A repetition of no members counts as one.
                    self.budget
                        .afford(count.saturating_mul((members.len() as u64).max(1)))?;
                    let mut repetitions = Vec::new();
                    if members.is_empty() {
                        // A replication of an empty Table D sequence repeats
                        // nothing, and each repetition still counts as one
                        // visit, so a count from the data can't loop or
                        // allocate without bound.
                        self.budget.spend(count)?;
                        if BUILD {
                            repetitions = vec![Vec::new(); count as usize];
                        }
                    } else if data_repeats {
                        // Table B note 127: the data is read once, and
                        // repeated. The note speaks of a single element;
                        // several descriptors are read the same way.
                        if count > 0 {
                            let before = self.budget.subset;
                            let mut once = Vec::new();
                            self.nodes::<BUILD>(members, &mut once)?;
                            let each = self.budget.subset - before;
                            self.budget.spend(each.saturating_mul(count - 1))?;
                            if BUILD {
                                repetitions = vec![once; count as usize];
                            }
                        }
                    } else {
                        for _ in 0..count {
                            let mut once = Vec::new();
                            self.nodes::<BUILD>(members, &mut once)?;
                            if BUILD {
                                repetitions.push(once);
                            }
                        }
                    }
                    if BUILD {
                        out.push(Entry::Replication(ReplicationEntry {
                            descriptor: replication.descriptor(),
                            factor,
                            repetitions,
                        }));
                    }
                }
            }
        }
        Ok(())
    }

    /// A delayed replication or repetition factor, read with its Table B
    /// entry whatever operators are in force (Table C note 10), and never
    /// missing.
    fn factor(&mut self, descriptor: Descriptor) -> Result<ElementEntry, Refusal> {
        let Some(element) = self.lookup.element(descriptor) else {
            return Err(Refusal::unsupported(format!(
                "replication factor {descriptor} is not in Table B of {}",
                self.lookup.names(false)
            ))
            .naming(descriptor));
        };
        let width = operators::factor_width(descriptor, &element)?;
        let raw = self.count(width, descriptor)?;
        let reference = element.reference();
        // At most 64 bits of R0 (16 in the WMO's tables; a file's tables
        // may give more) and 63 of increment, which fits an i128.
        let count = raw as i128 + i128::from(reference);
        Ok(ElementEntry {
            descriptor,
            scale: element.scale(),
            element: Some(element),
            width,
            reference,
            value: Value::Number(count.max(0) as f64),
        })
    }

    fn element<const BUILD: bool>(
        &mut self,
        descriptor: Descriptor,
        out: &mut Vec<Entry>,
    ) -> Result<(), Refusal> {
        let element = self.lookup.element(descriptor);
        let entry = |width, scale, reference, value| {
            Entry::Element(ElementEntry {
                descriptor,
                element: element.clone(),
                width,
                scale,
                reference,
                value,
            })
        };
        match self.ops.coding(descriptor, element.as_deref())? {
            Coding::Number {
                width,
                scale,
                reference,
                can_be_missing,
            } => {
                let stored = self.stored(width, can_be_missing, descriptor)?;
                if BUILD {
                    let value = number(stored, scale, reference);
                    out.push(entry(width, scale, reference, value));
                }
            }
            Coding::Text { width } => {
                if BUILD {
                    let value = self.text(width, descriptor)?;
                    out.push(entry(width, 0, 0, value));
                } else if self.layout == Layout::Uncompressed {
                    self.bits.skip(u64::from(width), descriptor)?;
                } else {
                    self.text(width, descriptor)?;
                }
            }
            Coding::NewReference { width } => {
                // Compressed, R0 and NBINC as for any value: BUFRLIB
                // (NCEPLIBS-bufr `rdcmps`) and pybufrkit read it so. eccodes
                // reads the YYY bits alone (see the fixtures' NOTICE.md).
                let stored = self
                    .stored(width, false, descriptor)?
                    .expect("never missing");
                // A sum past the YYY bits is one subset's fault, so the walk
                // that checks the subsets' shared layout, which reads
                // subset 0's, leaves it to that subset's read.
                let fits = u64::try_from(stored)
                    .ok()
                    .filter(|&raw| width >= 64 || raw >> width == 0);
                let raw = match fits {
                    Some(raw) => raw,
                    None if self.checking() => 0,
                    None => return Err(too_wide_reference(descriptor, width)),
                };
                // The first bit is the sign (Table C, 2 03).
                let magnitude = if width >= 64 {
                    raw & (u64::MAX >> 1)
                } else {
                    raw & ((1u64 << (width - 1)) - 1)
                };
                let negative = width > 0 && (raw >> (width - 1)) & 1 == 1;
                let reference = if negative {
                    -(magnitude as i64)
                } else {
                    magnitude as i64
                };
                self.ops.define(descriptor, reference);
                if BUILD {
                    out.push(Entry::NewReference(NewReference {
                        descriptor,
                        width,
                        reference,
                    }));
                }
            }
            Coding::Skip { width } => {
                // A character element counts its increments in octets, as
                // when it is read.
                let octets = element
                    .as_ref()
                    .is_some_and(|e| e.kind() == tables::ValueKind::Character);
                self.skip(width, octets, descriptor)?;
                if BUILD {
                    out.push(Entry::Element(ElementEntry {
                        descriptor,
                        element: element.clone(),
                        width,
                        scale: 0,
                        reference: 0,
                        value: Value::Skipped,
                    }));
                }
            }
        }
        Ok(())
    }
}

/// A compressed new reference value whose R0 and increment add up past the
/// YYY bits 2 03 YYY gives it.
fn too_wide_reference(descriptor: Descriptor, width: u32) -> Refusal {
    Refusal::malformed(format!(
        "the new reference value for {descriptor}, its local reference plus its increment, is more than the {} 2 03 gives it",
        counted(width, "bit")
    ))
    .naming(descriptor)
}

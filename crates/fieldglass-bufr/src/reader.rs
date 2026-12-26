//! [`BufrReader`]: the message scan, sections 0 to 3, the descriptor
//! expansion, and section 4's subsets.

use fieldglass_core::error::counted;
use std::collections::{BTreeSet, HashMap};
use std::ops::ControlFlow;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use fieldglass_core::bytes::{FileCursor, find_forward, read_at, read_head};
use fieldglass_core::{ByteRange, ByteSource, FieldglassError, FieldglassErrorLocation};

use crate::Descriptor;
use crate::decode::{Decoder, Layout, MAX_TABLES_MESSAGE_DESCRIPTORS, Subset};
use crate::expand::{self, Expansion, MAX_SCAN_DESCRIPTORS};
use crate::file_tables::{self, Run};
use crate::message::{DataDescription, Identification, Message, Refusal, TypicalTime, Year};
use crate::tables::{self, FileTables, LOCAL_TABLE, Lookup, Origin};

/// Section 0's length: `BUFR`, the total length in three octets, the edition.
const SECTION_0_LEN: usize = 8;

/// Section 5, which ends every message.
const END_MARKER: &[u8; 4] = b"7777";

/// The shortest section 1 each edition has: octets 1 to 17 in edition 3, to
/// minute, and 1 to 22 in edition 4, to second.
const SECTION_1_MIN: [u64; 2] = [17, 22];

/// The shortest section 3: its length, a reserved octet, the subset count
/// and the flags.
const SECTION_3_MIN: u64 = 7;

/// How many nodes the expansions a reader keeps may hold in all: twice
/// what one list may expand to,
/// [`MAX_EXPANDED_DESCRIPTORS`](crate::MAX_EXPANDED_DESCRIPTORS). A kept
/// expansion holds no spare capacity, so at 32 bytes a node on a 64-bit
/// target (20 on wasm32) they hold at most 64 MiB (40 MiB).
const KEPT_NODES: u64 = 1 << 21;

/// The data category of a message that carries BUFR tables (Table A).
const TABLES_CATEGORY: u8 = 11;

/// Reads the messages of a BUFR file through a [`ByteSource`].
///
/// Opening it scans the source for `BUFR`, reads sections 0 to 3 of each
/// message found, and expands its descriptors to see whether anything stands
/// in the way of a decode. A data message's section 4 is read when a subset
/// is asked for. A DX tables message's (data category 11, with a zero
/// month, day and hour, as NCEP's BUFRLIB recognizes one) is read while
/// opening, for the Table B and D entries the messages after it read with
/// (see [`Message::file_tables`]). That work, and the expansions, are
/// bounded for the whole file (see [`MAX_SCAN_DESCRIPTORS`]).
#[derive(Debug)]
pub struct BufrReader<S = Vec<u8>> {
    source: S,
    messages: Vec<Message>,
    /// What the first read of one of each message's subsets found
    /// (ADR-0020 decision 5).
    walked: Vec<OnceLock<Walked>>,
    /// Each message's descriptor list, as an index into `lists`, when its
    /// tables can be looked up.
    list_of: Vec<Option<usize>>,
    /// Each distinct descriptor list, by the tables it is read with.
    lists: Vec<List>,
    /// What the scan left of [`MAX_SCAN_DESCRIPTORS`], for expanding the
    /// lists it didn't expand that read with a file's tables.
    left: Mutex<u64>,
    /// The nodes of the expansions kept.
    kept: Kept,
}

/// One distinct descriptor list, read with one set of tables, which the
/// messages naming it share.
#[derive(Debug)]
struct List {
    /// Whether it is expanded within a budget of its own: the scan
    /// expanded it, against the file's budget, or it reads with the bundled
    /// tables alone, which no file can make costly. Otherwise it spends
    /// what the scan left.
    own_budget: bool,
    /// What the first read that asked for its expansion found.
    expansion: OnceLock<Expanded>,
    /// Whether [`Kept`] had no room for its expansion, so it isn't offered
    /// again.
    turned_away: AtomicBool,
}

/// What expanding a list after the scan found.
#[derive(Debug)]
enum Expanded {
    /// It expands, in this many visits. The expansion is in [`Kept`] when
    /// it is kept, and is otherwise expanded again on each call, within the
    /// same visits.
    Done(u64),
    /// Refused, with [`LOCAL_TABLE`] standing for the local table each
    /// message names.
    Refused(Refusal),
    /// The budget ran out.
    Spent,
}

/// The expansions a reader keeps, at most [`KEPT_NODES`] nodes of them.
///
/// Each is kept by its worth: the visits its walk took, for each of its
/// nodes, which is what expanding it again would cost for the size of what
/// a read returns. When a new one doesn't fit, it takes the place of kept
/// ones worth less, if letting them go makes room. So a list that isn't
/// kept is worth no more than those that fill the shelf. The lists read
/// with a file's tables, the only tables a file can make costly, visit at
/// most [`MAX_SCAN_DESCRIPTORS`] in all; if such lists fill the shelf, one
/// that isn't kept is worth at most that over [`KEPT_NODES`], 8 visits a
/// node.
#[derive(Debug)]
struct Kept {
    shelf: Mutex<Shelf>,
    /// [`KEPT_NODES`], but in tests.
    capacity: u64,
}

impl Default for Kept {
    fn default() -> Self {
        Self {
            shelf: Mutex::default(),
            capacity: KEPT_NODES,
        }
    }
}

#[derive(Debug, Default)]
struct Shelf {
    /// The nodes kept.
    nodes: u64,
    /// Each kept list's worth, its nodes, and its expansion, by its index
    /// among the reader's lists.
    lists: HashMap<usize, (u64, u64, Arc<Expansion>)>,
    /// The kept lists by worth, least first.
    by_worth: BTreeSet<(u64, usize)>,
}

impl Kept {
    /// List `list`'s expansion, when it is kept.
    fn get(&self, list: usize) -> Option<Arc<Expansion>> {
        let shelf = self.shelf.lock().unwrap_or_else(PoisonError::into_inner);
        shelf.lists.get(&list).map(|(_, _, kept)| Arc::clone(kept))
    }

    /// Keep `expansion`, list `list`'s, which took `visits` to walk, if it
    /// fits once the kept lists worth less are let go: the expansion, and
    /// whether it is kept.
    fn offer(&self, list: usize, mut expansion: Expansion, visits: u64) -> (Arc<Expansion>, bool) {
        let nodes = expansion.node_count();
        let mut shelf = self.shelf.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((_, _, kept)) = shelf.lists.get(&list) {
            return (Arc::clone(kept), true);
        }
        // Visits a node, in sixteenths.
        let worth = visits.saturating_mul(16) / nodes.max(1);
        let mut room = self.capacity.saturating_sub(shelf.nodes);
        let mut out = Vec::new();
        for &(less, other) in &shelf.by_worth {
            if room >= nodes || less >= worth {
                break;
            }
            room += shelf.lists.get(&other).map_or(0, |&(_, held, _)| held);
            out.push((less, other));
        }
        if room < nodes {
            return (Arc::new(expansion), false);
        }
        for (less, other) in out {
            shelf.by_worth.remove(&(less, other));
            if let Some((_, held, _)) = shelf.lists.remove(&other) {
                shelf.nodes -= held;
            }
        }
        expansion.shrink();
        let kept = Arc::new(expansion);
        shelf.nodes += nodes;
        shelf.lists.insert(list, (worth, nodes, Arc::clone(&kept)));
        shelf.by_worth.insert((worth, list));
        (kept, true)
    }
}

/// What the first walk of a message's section 4 found.
#[derive(Debug)]
enum Walked {
    Uncompressed(Starts),
    Compressed(Shared),
}

/// What every subset of a compressed message shares: the same descriptors,
/// replication counts included, so one walk checks them all.
#[derive(Debug)]
struct Shared {
    /// What one subset's walk visits, counted as
    /// [`MAX_SUBSET_DESCRIPTORS`](crate::MAX_SUBSET_DESCRIPTORS) counts it.
    walk: u64,
    /// Why the subsets can't be read, when they can't: section 4 ends
    /// early, the subsets disagree on a delayed replication count, or a
    /// bound is passed.
    failure: Option<Refusal>,
}

/// Where an uncompressed message's subsets start in section 4, as far as
/// they could be read.
#[derive(Debug)]
struct Starts {
    /// Each subset's first bit, from the start of section 4's data, and
    /// what the subsets before it visited.
    at: Vec<(u64, u64)>,
    /// The first bit after the last subset, when every subset was read.
    end: Option<u64>,
    /// The first subset that couldn't be read, and why. `at` holds its
    /// start, and no later one.
    failure: Option<(usize, Refusal)>,
}

impl BufrReader<Vec<u8>> {
    /// [`from_source`](BufrReader::from_source) over bytes in memory.
    pub fn from_bytes(bytes: Vec<u8>) -> Result<Self, FieldglassError> {
        Self::from_source(bytes)
    }
}

impl<S: ByteSource> BufrReader<S> {
    /// Scan `source` for every BUFR message and read sections 0 to 3 of
    /// each.
    ///
    /// Bytes before, between and after messages, such as the WMO
    /// abbreviated headings of a GTS bulletin, are stepped over. A message
    /// is stepped over by the total length its section 0 states, when that
    /// length ends in `7777` inside the source and sections 1 to 4 fill it
    /// exactly. When it doesn't, the message
    /// is listed with a [`Refusal`](crate::Refusal) and the scan looks for
    /// the next `BUFR` from just after this one, so one broken message
    /// doesn't hide the rest. Edition 0 and 1 state no total length, so the
    /// scan does the same after one. So a whole message found inside a
    /// damaged one is listed as its own message, as eccodes lists it, while
    /// the damaged one is refused.
    ///
    /// Every `BUFR` found is listed, readable or not. A source with none
    /// opens with no messages. The only error is one the source returns.
    pub fn from_source(source: S) -> Result<Self, FieldglassError> {
        Self::from_source_starting_at(source, 0)
    }

    /// [`from_source`](Self::from_source), with the scan starting at byte
    /// `start`: the bytes before it are not looked at, so a `BUFR` among
    /// them is not listed. Message offsets are still the file's.
    ///
    /// For a host that knows where the first message starts from something
    /// other than the scan, such as
    /// [`Detection::message_start`](fieldglass_core::Detection::message_start)
    /// after the bytes before it were read past as a repair (#2265). A
    /// `start` at or past the end of the source finds no message.
    pub fn from_source_starting_at(source: S, start: u64) -> Result<Self, FieldglassError> {
        let Scanned {
            messages,
            list_of,
            own_budget,
            left,
        } = scan(&source, start)?;
        let walked = messages.iter().map(|_| OnceLock::new()).collect();
        let lists = own_budget
            .into_iter()
            .map(|own_budget| List {
                own_budget,
                expansion: OnceLock::new(),
                turned_away: AtomicBool::new(false),
            })
            .collect();
        Ok(Self {
            source,
            messages,
            walked,
            list_of,
            lists,
            left: Mutex::new(left),
            kept: Kept::default(),
        })
    }

    /// Where the reader's bytes come from.
    pub fn source(&self) -> &S {
        &self.source
    }

    /// How many messages the scan found. Indices run `0..this`.
    pub fn message_count(&self) -> usize {
        self.messages.len()
    }

    /// Every message the scan found, in file order.
    pub fn messages(&self) -> &[Message] {
        &self.messages
    }

    /// Message `index`, or [`FieldglassError::OutOfRange`].
    pub fn message(&self, index: usize) -> Result<&Message, FieldglassError> {
        self.messages.get(index).ok_or(FieldglassError::OutOfRange {
            index,
            bound: self.messages.len(),
        })
    }

    /// Message `index`'s descriptors after Table D expansion, read with the
    /// master table version the message names, as
    /// [`Identification::master_table_version_used`] resolves it, the
    /// bundled local table its center, sub-center and local table version
    /// name, when there is one (see [`tables::local_table`]), and the
    /// file's own tables it reads with (see [`Message::file_tables`]).
    ///
    /// An error when there is no list to expand, or it can't be expanded: a
    /// message whose section 3 wasn't read (see
    /// [`Message::description`]), a master table other than 0, a sequence
    /// the tables don't define or can't expand, a replication the list
    /// doesn't complete, or a size past [`MAX_NESTING`](crate::MAX_NESTING) or
    /// [`MAX_EXPANDED_DESCRIPTORS`](crate::MAX_EXPANDED_DESCRIPTORS). A
    /// data message the scan refused for its budget fails with that refusal,
    /// without being expanded again. Otherwise a list the scan expanded, or
    /// one read with the bundled tables alone, is expanded within
    /// [`MAX_SCAN_DESCRIPTORS`] visits of its own, Table D sequences
    /// included, which is no less than the scan gave it. That holds for a
    /// tables message of no subsets refused because the allowance for
    /// checking those ran out. A list read with a file's tables that the scan
    /// didn't expand, such as one of a message refused before the scan
    /// reached its descriptors, spends what the scan left of its budget,
    /// which every such list shares; past it, the call fails with the
    /// message's refusal, or the scan's when it has none.
    ///
    /// A message whose list expands may still be refused: an element its
    /// tables don't define, an element its tables or operators make wider
    /// than this reader reads, or an operator this reader doesn't apply. The
    /// expansion is returned, and [`Message::refusal`] says why it can't be
    /// decoded.
    ///
    /// The expansion is worked out on the first call for a message's list
    /// and tables, from this or from [`subset`](Self::subset) and
    /// [`each_subset`](Self::each_subset), and kept, so the messages that
    /// share a list expand it once. Each call returns a copy. The reader
    /// keeps a bounded number of expanded descriptors in all. When that is
    /// full, a list that costs more to expand for its size takes the place
    /// of kept ones that cost less, and one that doesn't is expanded again
    /// on each call. What a list the scan didn't expand
    /// finds is kept too, refusal included, so whether such a list is
    /// refused for the budget can depend on which lists were read before
    /// it.
    pub fn expanded_descriptors(&self, index: usize) -> Result<Expansion, FieldglassError> {
        let message = self.message(index)?;
        let located = |e: FieldglassError| {
            e.at(FieldglassErrorLocation::message(index).at_offset(message.offset))
        };
        let descriptors = message.description.as_ref().and_then(|d| d.descriptors());
        let (identification, descriptors) = match (&message.identification, descriptors) {
            (Some(i), Some(d)) => (i, d),
            _ => {
                return Err(located(match message.refusal_error() {
                    Some(e) => e,
                    None => FieldglassError::Parse("section 3 was not read".into()),
                }));
            }
        };
        let Some(lookup) = lookup(identification, message.file_tables.as_deref()) else {
            return Err(located(master_table_refusal(identification).to_error()));
        };
        self.expansion(index, identification, descriptors, lookup)
            .map(Arc::unwrap_or_clone)
            .map_err(|refusal| located(refusal.to_error()))
    }

    /// Subset `subset` of message `index`, counting both from 0: one
    /// report, as its entries.
    ///
    /// A compressed message's subset reads exactly as it would from the
    /// same message uncompressed. Each element is stored once for all the
    /// subsets, as a local reference value, an increment width, and one
    /// increment per subset (Regulation 94.6.3, note 2), and the subset's
    /// value is the reference plus its increment.
    ///
    /// The first call for an uncompressed message reads its section 4 once
    /// through, to find where each subset starts, and keeps those places,
    /// so a later call reads only its own subset's bits. The first call for
    /// a compressed message walks its section 4 once to check it, every
    /// subset's delayed replication counts included; each call then reads
    /// the whole section, stepping over the other subsets' increments.
    ///
    /// An error when the message has a [`refusal`](Message::refusal), when
    /// `subset` is not below its subset count
    /// ([`FieldglassError::OutOfRange`]), and when its data can't be read:
    /// section 4 ends inside a subset, an operator or a file's tables give
    /// an element a width the reader can't read, a compressed message's
    /// subsets disagree on a delayed replication count (malformed), or the
    /// replications resolve past
    /// [`MAX_SUBSET_DESCRIPTORS`](crate::MAX_SUBSET_DESCRIPTORS) or
    /// [`MAX_MESSAGE_DESCRIPTORS`](crate::MAX_MESSAGE_DESCRIPTORS). In an
    /// uncompressed message, a subset after one that can't be read can't be
    /// found, and fails with that subset's cause. In a compressed one, a
    /// fault found by the check fails every subset.
    pub fn subset(&self, index: usize, subset: usize) -> Result<Subset, FieldglassError> {
        let prepared = self.prepare(index)?;
        if subset >= prepared.count {
            return Err(FieldglassError::OutOfRange {
                index: subset,
                bound: prepared.count,
            });
        }
        let data = prepared.data;
        let walked = match self.walked[index].get() {
            Some(walked) => walked,
            None => {
                let bytes = read_at(&self.source, data.start, checked(data.len)?)?;
                self.walked[index].get_or_init(|| prepared.walk(&bytes))
            }
        };
        match walked {
            Walked::Compressed(shared) => {
                let bytes = read_at(&self.source, data.start, checked(data.len)?)?;
                prepared.compressed(&bytes, shared, subset)
            }
            Walked::Uncompressed(starts) => {
                let (start, end) = prepared.span(starts, subset)?;
                let first = start / 8;
                let bytes = read_at(
                    &self.source,
                    data.start + first,
                    checked(end.div_ceil(8) - first)?,
                )?;
                prepared.uncompressed(&bytes, start % 8, starts, subset)
            }
        }
    }

    /// Every subset of message `index`, in order, handed to `each` with its
    /// index: what [`subset`](Self::subset) answers for each, from one read
    /// of section 4.
    ///
    /// Reading a whole message with [`subset`](Self::subset) takes section
    /// 4 from the source once per subset, so a compressed message of many
    /// subsets costs the square of its size. This reads it once, then
    /// decodes each subset from those bytes. It still walks every
    /// descriptor once per subset, which
    /// [`MAX_MESSAGE_DESCRIPTORS`](crate::MAX_MESSAGE_DESCRIPTORS) bounds.
    ///
    /// Stops at the first subset that can't be read, with the error
    /// [`subset`](Self::subset) gives for it; the subsets before it have
    /// been handed to `each`. Fails before any subset for the errors
    /// [`subset`](Self::subset) gives a whole message: a
    /// [`refusal`](Message::refusal), and sections that weren't read. A
    /// message of no subsets hands over none. `each` stops the read early by
    /// answering [`ControlFlow::Break`], and the call then succeeds.
    pub fn each_subset(
        &self,
        index: usize,
        mut each: impl FnMut(usize, Subset) -> ControlFlow<()>,
    ) -> Result<(), FieldglassError> {
        let prepared = self.prepare(index)?;
        let data = prepared.data;
        let bytes = read_at(&self.source, data.start, checked(data.len)?)?;
        let walked = self.walked[index].get_or_init(|| prepared.walk(&bytes));
        for subset in 0..prepared.count {
            let read = match walked {
                Walked::Compressed(shared) => prepared.compressed(&bytes, shared, subset)?,
                Walked::Uncompressed(starts) => {
                    let (start, end) = prepared.span(starts, subset)?;
                    let first = checked(start / 8)?;
                    let last = checked(end.div_ceil(8))?.min(bytes.len());
                    prepared.uncompressed(&bytes[first..last], start % 8, starts, subset)?
                }
            };
            if each(subset, read).is_break() {
                break;
            }
        }
        Ok(())
    }

    /// What reading any of message `index`'s subsets needs: the checks
    /// [`subset`](Self::subset) makes of the whole message, its tables and
    /// expansion, and where section 4's data is.
    fn prepare(&self, index: usize) -> Result<Prepared<'_>, FieldglassError> {
        let message = self.message(index)?;
        let located = |e: FieldglassError| {
            e.at(FieldglassErrorLocation::message(index).at_offset(message.offset))
        };
        if let Some(error) = message.refusal_error() {
            return Err(error);
        }
        let (Some(identification), Some(description), Some(data)) = (
            &message.identification,
            &message.description,
            message.data_section,
        ) else {
            return Err(located(FieldglassError::Parse(
                "sections 1 to 4 were not read".into(),
            )));
        };
        // A message with no refusal names master table 0, and its
        // descriptors expand: `content_refusal` found nothing.
        let (Some(lookup), Some(descriptors)) = (
            lookup(identification, message.file_tables.as_deref()),
            description.descriptors(),
        ) else {
            return Err(located(FieldglassError::Parse(
                "section 3 was not read".into(),
            )));
        };
        let expansion = self
            .expansion(index, identification, descriptors, lookup)
            .map_err(|refusal| located(refusal.to_error()))?;
        Ok(Prepared {
            index,
            offset: message.offset,
            lookup,
            expansion,
            compressed: description.compressed,
            count: usize::from(description.subset_count),
            // Section 4's data, after its four-octet header.
            data: ByteRange::new(data.start + 4, data.len.saturating_sub(4)),
        })
    }

    /// Message `index`'s `descriptors` expanded with `lookup`, after the
    /// scan: worked out on the first call for its list and tables, and
    /// kept while [`Kept`] has room for it, so the messages that share a
    /// list share one expansion. One that isn't kept is expanded again on
    /// each call.
    ///
    /// A message the scan refused for its budget is refused so again at
    /// once, since its expansion may be one that takes far longer than a
    /// scan would spend on it. A list the scan expanded, or one read with
    /// the bundled tables alone, is expanded within a budget of its own,
    /// [`MAX_SCAN_DESCRIPTORS`] visits, which is no less than the scan gave
    /// it. Any other list spends what the scan left of that budget, which
    /// every such list shares. Past either, the message's refusal is
    /// returned, or the scan's refusal when it has none.
    fn expansion(
        &self,
        index: usize,
        identification: &Identification,
        descriptors: &[Descriptor],
        lookup: Lookup<'_>,
    ) -> Result<Arc<Expansion>, Refusal> {
        let message = &self.messages[index];
        let spent = expand::scan_budget_spent();
        if message.refusal.as_ref() == Some(&spent) {
            return Err(spent);
        }
        // Every message with an identification, descriptors and tables to
        // look them up in has a list.
        let Some((at, list)) = self.list_of[index].map(|at| (at, &self.lists[at])) else {
            return Err(Refusal::malformed("section 3 was not read"));
        };
        // A refusal is worked out once for the list, and names each
        // message's own local table.
        let mut lookup = lookup;
        lookup.origin = Origin::Deferred;
        let expanded = match list.expansion.get() {
            Some(expanded) => expanded,
            None => match self.first(at, list, descriptors, lookup) {
                (_, Some(expansion)) => return Ok(expansion),
                (expanded, None) => expanded,
            },
        };
        match expanded {
            Expanded::Done(visits) => {
                if let Some(kept) = self.kept.get(at) {
                    return Ok(kept);
                }
                let mut budget = *visits;
                let (expansion, _) = expand::expand(descriptors, lookup, &mut budget)
                    .map_err(|refusal| named(refusal, identification))?;
                Ok(self.offer(at, list, expansion, *visits))
            }
            Expanded::Refused(refusal) => Err(named(refusal.clone(), identification)),
            Expanded::Spent => Err(message.refusal.clone().unwrap_or(spent)),
        }
    }

    /// `expansion` of list `at`, `list`, offered to [`Kept`] unless it has
    /// turned it away before.
    fn offer(&self, at: usize, list: &List, expansion: Expansion, visits: u64) -> Arc<Expansion> {
        if list.turned_away.load(Ordering::Relaxed) {
            return Arc::new(expansion);
        }
        let (expansion, kept) = self.kept.offer(at, expansion, visits);
        if !kept {
            list.turned_away.store(true, Ordering::Relaxed);
        }
        expansion
    }

    /// The first expansion of list `at`, `list`: what is stored for it, and
    /// the expansion when it was worked out here.
    fn first<'s>(
        &'s self,
        at: usize,
        list: &'s List,
        descriptors: &[Descriptor],
        lookup: Lookup<'_>,
    ) -> (&'s Expanded, Option<Arc<Expansion>>) {
        // Held while the list is expanded, so two first reads don't both
        // spend from it.
        let mut left =
            (!list.own_budget).then(|| self.left.lock().unwrap_or_else(PoisonError::into_inner));
        if let Some(expanded) = list.expansion.get() {
            return (expanded, None);
        }
        let mut own = MAX_SCAN_DESCRIPTORS;
        let budget: &mut u64 = match left.as_mut() {
            Some(left) => left,
            None => &mut own,
        };
        let before = *budget;
        let expanded = expand::expand(descriptors, lookup, budget);
        let (outcome, done) = match expanded {
            Ok((expansion, _)) => {
                let visits = before - *budget;
                (Expanded::Done(visits), Some((expansion, visits)))
            }
            Err(_) if *budget == 0 => (Expanded::Spent, None),
            Err(refusal) => (Expanded::Refused(refusal), None),
        };
        let stored = list.expansion.get_or_init(|| outcome);
        drop(left);
        let fresh = done.map(|(expansion, visits)| self.offer(at, list, expansion, visits));
        (stored, fresh)
    }
}

/// `refusal`, worked out with [`Origin::Deferred`], naming the local table
/// `identification` names.
fn named(mut refusal: Refusal, identification: &Identification) -> Refusal {
    let named = Origin::text(
        identification.centre,
        identification.sub_centre,
        identification.local_table_version,
    );
    refusal.reason = refusal.reason.replace(LOCAL_TABLE, &named);
    refusal
}

/// What [`BufrReader::prepare`] found: a message whose subsets can be read.
struct Prepared<'t> {
    index: usize,
    offset: u64,
    lookup: Lookup<'t>,
    expansion: Arc<Expansion>,
    compressed: bool,
    count: usize,
    /// Section 4's data, after its header.
    data: ByteRange,
}

impl Prepared<'_> {
    /// `e`, located at the message.
    fn located(&self, e: FieldglassError) -> FieldglassError {
        e.at(FieldglassErrorLocation::message(self.index).at_offset(self.offset))
    }

    /// The first walk of section 4's data, `bytes`, which
    /// `BufrReader::walked` keeps.
    fn walk(&self, bytes: &[u8]) -> Walked {
        if self.compressed {
            Walked::Compressed(check_compressed(
                bytes,
                &self.expansion,
                self.lookup,
                self.count,
            ))
        } else {
            Walked::Uncompressed(find_starts(bytes, &self.expansion, self.lookup, self.count))
        }
    }

    /// Subset `subset` of a compressed message, from section 4's data,
    /// `bytes`, whole.
    fn compressed(
        &self,
        bytes: &[u8],
        shared: &Shared,
        subset: usize,
    ) -> Result<Subset, FieldglassError> {
        if let Some(refusal) = &shared.failure {
            return Err(self.located(subset_error(subset, &refusal.reason, refusal)));
        }
        let layout = Layout::Compressed {
            subsets: self.count as u64,
            subset: subset as u64,
            check: false,
        };
        // Each subset before this one walks as far.
        let spent = shared.walk.saturating_mul(subset as u64);
        Decoder::new(bytes, 0, layout, self.lookup, spent)
            .subset::<true>(&self.expansion)
            .map_err(|refusal| self.located(subset_error(subset, &refusal.reason, &refusal)))
    }

    /// Where subset `subset` of an uncompressed message starts and ends, in
    /// bits from the start of section 4's data, or why it can't be found.
    fn span(&self, starts: &Starts, subset: usize) -> Result<(u64, u64), FieldglassError> {
        let Some(&(start, _)) = starts.at.get(subset) else {
            let (failed, refusal) = starts
                .failure
                .as_ref()
                .expect("a subset is missing only after one that failed");
            return Err(self.located(subset_error(
                subset,
                &format!(
                    "it comes after subset {failed}, which can't be read: {}",
                    refusal.reason
                ),
                refusal,
            )));
        };
        // Only this subset's octets: up to where the next starts, or to the
        // end of the section for the last, or one that failed.
        let end = match (starts.at.get(subset + 1), starts.end) {
            (Some(&(next, _)), _) => next,
            (None, Some(end)) if starts.failure.is_none() => end,
            _ => self.data.len * 8,
        };
        Ok((start, end))
    }

    /// Subset `subset` of an uncompressed message, from `bytes`, the octets
    /// its [`span`](Self::span) covers, starting `at` bits into the first.
    fn uncompressed(
        &self,
        bytes: &[u8],
        at: u64,
        starts: &Starts,
        subset: usize,
    ) -> Result<Subset, FieldglassError> {
        let spent = starts.at.get(subset).map_or(0, |&(_, spent)| spent);
        Decoder::new(bytes, at, Layout::Uncompressed, self.lookup, spent)
            .subset::<true>(&self.expansion)
            .map_err(|refusal| self.located(subset_error(subset, &refusal.reason, &refusal)))
    }
}

/// Walk a compressed message of `count` subsets through `data`, section 4
/// after its header, once: every element's increments are stepped over, and
/// every delayed replication factor's are read to check the subsets agree.
/// The subsets share every count, so what this walk reads is what each
/// subset's does.
fn check_compressed(
    data: &[u8],
    expansion: &Expansion,
    lookup: Lookup<'_>,
    count: usize,
) -> Shared {
    let layout = Layout::Compressed {
        subsets: count as u64,
        subset: 0,
        check: true,
    };
    let mut decoder = Decoder::new(data, 0, layout, lookup, 0);
    let failure = decoder.subset::<false>(expansion).err();
    Shared {
        walk: decoder.spent_on_subset(),
        failure,
    }
}

/// Walk an uncompressed message's `count` subsets through `data`, section
/// 4 after its header, to find where each starts.
fn find_starts(data: &[u8], expansion: &Expansion, lookup: Lookup<'_>, count: usize) -> Starts {
    let mut at = Vec::new();
    let mut decoder = Decoder::new(data, 0, Layout::Uncompressed, lookup, 0);
    for subset in 0..count {
        at.push((decoder.position(), decoder.spent()));
        if let Err(refusal) = decoder.subset::<false>(expansion) {
            return Starts {
                at,
                end: None,
                failure: Some((subset, refusal)),
            };
        }
    }
    Starts {
        at,
        end: Some(decoder.position()),
        failure: None,
    }
}

/// A subset's refusal as the error its read fails with, `reason` prefixed
/// by the subset.
fn subset_error(subset: usize, reason: &str, refusal: &Refusal) -> FieldglassError {
    let mut refusal = refusal.clone();
    refusal.reason = format!("subset {subset}: {reason}");
    refusal.to_error()
}

/// What the scan found.
struct Scanned {
    /// Every message, in order.
    messages: Vec<Message>,
    /// Each message's descriptor list, as an index into `scanned`.
    list_of: Vec<Option<usize>>,
    /// Each distinct list: whether it is expanded within a budget of its
    /// own (see [`List::own_budget`]).
    own_budget: Vec<bool>,
    /// What the scan left of [`MAX_SCAN_DESCRIPTORS`].
    left: u64,
}

/// Every message in `source` from byte `start` on, in order, and the
/// distinct lists they name.
fn scan<S: ByteSource + ?Sized>(source: &S, start: u64) -> Result<Scanned, FieldglassError> {
    let mut messages = Vec::new();
    let mut list_of = Vec::new();
    let mut scan = Scan::default();
    let mut from = start;
    while let Some(offset) = find_forward(source, from, 4, |w| w == b"BUFR")? {
        let (mut message, next) = read_message(source, offset, messages.len())?;
        scan.content(source, &mut message)?;
        list_of.push(scan.list_of(&message));
        messages.push(message);
        from = next;
    }
    Ok(Scanned {
        messages,
        list_of,
        own_budget: scan
            .checked
            .iter()
            .zip(&scan.bundled)
            .map(|(checked, &bundled)| checked.is_some() || bundled)
            .collect(),
        left: scan.budget,
    })
}

/// What the scan carries from one message to the next.
struct Scan {
    /// Each distinct list, by its tables, as an index into `checked`.
    lists: Lists,
    /// What the scan's expansion of each distinct list found, when it
    /// expanded it: the refusal, if there is one.
    checked: Vec<Option<Option<Refusal>>>,
    /// What checking each distinct list of a DX tables message of no
    /// subsets found, by the tables it is read with. Apart from `checked`,
    /// so that what a data message's list found after `budget` ran out is
    /// never taken for one of these.
    empty_tables: EmptyTables,
    /// What those checks may still visit, apart from `budget`, so that the
    /// file's data messages can't leave a tables message of no subsets
    /// unchecked.
    empty_budget: u64,
    /// Whether each distinct list reads with the bundled tables alone.
    bundled: Vec<bool>,
    /// The run of DX tables messages being read, while the messages are
    /// DX tables messages.
    run: Option<Run>,
    /// The tables of the latest run that ended.
    tables: Option<Arc<FileTables>>,
    /// What the scan may still visit, of [`MAX_SCAN_DESCRIPTORS`].
    budget: u64,
}

impl Default for Scan {
    fn default() -> Self {
        Self {
            lists: Lists::default(),
            checked: Vec::new(),
            empty_tables: HashMap::new(),
            empty_budget: MAX_SCAN_DESCRIPTORS,
            bundled: Vec::new(),
            run: None,
            tables: None,
            budget: MAX_SCAN_DESCRIPTORS,
        }
    }
}

impl Scan {
    /// End the run being read: its tables replace the last run's, as
    /// BUFRLIB clears its tables when a run starts.
    fn close(&mut self) {
        if let Some(run) = self.run.take() {
            self.tables = Some(Arc::new(run.tables()));
        }
    }

    /// The index of `descriptors` read with `lookup`'s tables among the
    /// distinct lists, which is added when it is new.
    fn list(&mut self, lookup: &Lookup<'_>, descriptors: &[Descriptor]) -> usize {
        let key = (
            lookup.version,
            lookup.local.map(|local| std::ptr::from_ref(local) as usize),
            lookup.file.map(|file| std::ptr::from_ref(file) as usize),
        );
        let lists = self.lists.entry(key).or_default();
        if let Some(&list) = lists.get(descriptors) {
            return list;
        }
        let list = self.checked.len();
        self.checked.push(None);
        self.bundled.push(lookup.file.is_none());
        lists.insert(descriptors.to_vec(), list);
        list
    }

    /// The list `message` names, read with its tables, when they can be
    /// looked up: the one [`BufrReader::expansion`] expands.
    fn list_of(&mut self, message: &Message) -> Option<usize> {
        let identification = message.identification.as_ref()?;
        let descriptors = message.description.as_ref()?.descriptors()?;
        let lookup = lookup(identification, message.file_tables.as_deref())?;
        Some(self.list(&lookup, descriptors))
    }

    /// The refusal, if there is one, of a DX tables message of no subsets:
    /// it holds no entries to read, but its list is checked like any other,
    /// with the tables [`BufrReader::expanded_descriptors`] reads it with.
    fn check_empty_tables(
        &mut self,
        identification: &Identification,
        descriptors: &[Descriptor],
    ) -> Option<Refusal> {
        let Some(mut lookup) = lookup(identification, None) else {
            return Some(master_table_refusal(identification));
        };
        lookup.origin = Origin::Deferred;
        let key = (
            lookup.version,
            lookup.local.map(|local| std::ptr::from_ref(local) as usize),
        );
        let lists = self.empty_tables.entry(key).or_default();
        let refusal = match lists.get(descriptors) {
            Some(refusal) => refusal.clone(),
            None => {
                let mut refusal = expand::check(descriptors, lookup, &mut self.empty_budget);
                // These checks have their own limit, and a refusal that
                // says so: the list still expands when it is asked for.
                if refusal == Some(expand::scan_budget_spent()) {
                    refusal = Some(empty_tables_budget_spent());
                }
                lists.insert(descriptors.to_vec(), refusal.clone());
                refusal
            }
        };
        refusal.map(|refusal| named(refusal, identification))
    }

    /// What a message whose sections were read shows: whether anything in
    /// section 1 or the descriptors stands in the way of a decode, and, for
    /// a DX tables message, what it defines.
    fn content<S: ByteSource + ?Sized>(
        &mut self,
        source: &S,
        message: &mut Message,
    ) -> Result<(), FieldglassError> {
        let Some(identification) = message.identification.clone() else {
            // A message whose section 1 can't be read, inside a run, may be
            // one of its DX messages: the run is incomplete. NCEP ends
            // every run with a DX message of no subsets, so a file that
            // reads isn't touched.
            match self.run.as_mut() {
                Some(run) => run.refuse(message.index),
                None => self.close(),
            }
            return Ok(());
        };
        // BUFRLIB's `idxmsg`: data category 11 with month, day and hour
        // all 0. Any other message, category 11 or not, is data.
        let dx = identification.data_category == TABLES_CATEGORY
            && identification.typical_time.month == 0
            && identification.typical_time.day == 0
            && identification.typical_time.hour == 0;
        let version = identification.master_table_version_used();
        if dx && (message.refusal.is_some() || message.description.is_none() || version.is_none()) {
            // A DX message that can't be read for its structure or its
            // master table leaves the run it is in, or starts, incomplete,
            // as one whose entries can't be read does.
            let index = message.index;
            self.run
                .get_or_insert_with(|| Run::new(index))
                .refuse(index);
            if message.refusal.is_none() {
                message.refusal = Some(if version.is_none() {
                    master_table_refusal(&identification)
                } else {
                    Refusal::malformed("section 3 was not read")
                });
            }
            return Ok(());
        }
        let Some(description) = message.description.as_ref() else {
            self.close();
            return Ok(());
        };
        // A DX message of no subsets ends its run, as any other message
        // does.
        let adds = dx && description.subset_count > 0 && message.refusal.is_none();
        if !adds {
            self.close();
        }
        if message.refusal.is_some() {
            return Ok(());
        }
        let Some(descriptors) = description.descriptors() else {
            return Ok(());
        };
        let Some(version) = identification.master_table_version_used() else {
            message.refusal = Some(master_table_refusal(&identification));
            return Ok(());
        };
        if dx {
            if adds {
                let index = message.index;
                let read = read_tables(source, message, version, &mut self.budget)?;
                let run = self.run.get_or_insert_with(|| Run::new(index));
                let refusal = match read {
                    Ok(definitions) => run.add(index, definitions).err(),
                    Err(refusal) => Some(refusal),
                };
                if let Some(mut refusal) = refusal {
                    // The run goes on, and the messages after it are
                    // refused: their tables are incomplete.
                    run.refuse(index);
                    refusal.reason = format!(
                        "the message carries BUFR tables (data category 11) that can't be read: {}",
                        refusal.reason
                    );
                    message.refusal = Some(refusal);
                }
            } else {
                message.refusal = self.check_empty_tables(&identification, descriptors);
            }
            return Ok(());
        }
        let file = self.tables.as_ref();
        message.file_tables = file.map(Arc::clone);
        if let Some(tables) = file
            && let Some(refused) = tables.refused
        {
            let (first, last) = tables.messages;
            message.refusal = Some(Refusal::unsupported(format!(
                "it reads with the tables messages {first} to {last} of this file, which are incomplete: tables message {refused} can't be read"
            )));
            return Ok(());
        }
        let Some(mut lookup) = lookup(&identification, message.file_tables.as_deref()) else {
            message.refusal = Some(master_table_refusal(&identification));
            return Ok(());
        };
        // The refusal is worked out once for the tables, and names the
        // message's own local table.
        lookup.origin = Origin::Deferred;
        let list = self.list(&lookup, descriptors);
        let refusal = match &self.checked[list] {
            Some(refusal) => refusal.clone(),
            None => {
                let refusal = expand::check(descriptors, lookup, &mut self.budget);
                self.checked[list] = Some(refusal.clone());
                refusal
            }
        };
        message.refusal = refusal.map(|refusal| named(refusal, &identification));
        Ok(())
    }
}

/// Where a message's descriptors are looked up: the master table version
/// it uses, the bundled local table it names, and `file`, the file's own
/// tables it reads with. `None` for a master table other than 0.
fn lookup<'t>(identification: &Identification, file: Option<&'t FileTables>) -> Option<Lookup<'t>> {
    let version = identification.master_table_version_used()?;
    let (centre, sub_centre, local_version) = (
        identification.centre,
        identification.sub_centre,
        identification.local_table_version,
    );
    Some(Lookup {
        version,
        local: tables::local_table(
            identification.master_table_version,
            local_version,
            centre,
            sub_centre,
        ),
        file,
        origin: Origin::Named(centre, sub_centre, local_version),
    })
}

/// Decode every subset of tables message `message` with master table
/// version `version` alone, and read the entries they define, taking what
/// it visits from the scan's `budget`. The outer error is the source's; the
/// inner says why the message can't be read.
fn read_tables<S: ByteSource + ?Sized>(
    source: &S,
    message: &Message,
    version: u8,
    budget: &mut u64,
) -> Result<Result<file_tables::Definitions, Refusal>, FieldglassError> {
    let (Some(description), Some(data)) = (&message.description, message.data_section) else {
        return Ok(Err(Refusal::malformed("sections 1 to 4 were not read")));
    };
    let Some(descriptors) = description.descriptors() else {
        return Ok(Err(Refusal::malformed("section 3 was not read")));
    };
    let lookup = Lookup::master(version);
    let expansion = match expand::expand(descriptors, lookup, budget) {
        Ok((_, Some(refusal))) | Err(refusal) => return Ok(Err(refusal)),
        Ok((expansion, None)) => expansion,
    };
    // Section 4's data, after its four-octet header.
    let data = ByteRange::new(data.start + 4, data.len.saturating_sub(4));
    let bytes = read_at(source, data.start, checked(data.len)?)?;
    let count = usize::from(description.subset_count);
    let mut tables = Tables {
        bytes: &bytes,
        expansion: &expansion,
        lookup,
        count,
        spent: 0,
    };
    let read = tables.read(description.compressed, *budget);
    *budget = budget.saturating_sub(tables.spent);
    Ok(read)
}

/// A tables message's section 4 data being read.
struct Tables<'a> {
    bytes: &'a [u8],
    expansion: &'a Expansion,
    lookup: Lookup<'a>,
    count: usize,
    /// What the read visited.
    spent: u64,
}

impl Tables<'_> {
    /// The entries the subsets define, decoded one at a time, so only one
    /// is held at once, within [`MAX_TABLES_MESSAGE_DESCRIPTORS`] and what
    /// is left of the scan's budget, `left`.
    fn read(&mut self, compressed: bool, left: u64) -> Result<file_tables::Definitions, Refusal> {
        let (cap, refusal): (u64, fn() -> Refusal) = if left < MAX_TABLES_MESSAGE_DESCRIPTORS {
            (left, expand::scan_budget_spent)
        } else {
            (MAX_TABLES_MESSAGE_DESCRIPTORS, tables_message_too_large)
        };
        let count = self.count;
        let mut out = file_tables::Definitions::default();
        if compressed {
            // One walk checks the subsets, then each is read; each walk
            // visits the same.
            let layout = Layout::Compressed {
                subsets: count as u64,
                subset: 0,
                check: true,
            };
            let mut check =
                Decoder::new(self.bytes, 0, layout, self.lookup, 0).capped(cap, refusal);
            let checked = check.subset::<false>(self.expansion);
            let walk = check.spent_on_subset();
            self.spent = walk;
            checked?;
            for subset in 0..count {
                let layout = Layout::Compressed {
                    subsets: count as u64,
                    subset: subset as u64,
                    check: false,
                };
                let spent = walk.saturating_mul(subset as u64 + 1);
                let mut decoder =
                    Decoder::new(self.bytes, 0, layout, self.lookup, spent).capped(cap, refusal);
                let read = decoder.subset::<true>(self.expansion);
                self.spent = decoder.spent();
                out.read(&read?)?;
            }
        } else {
            let mut decoder = Decoder::new(self.bytes, 0, Layout::Uncompressed, self.lookup, 0)
                .capped(cap, refusal);
            for _ in 0..count {
                let read = decoder.subset::<true>(self.expansion);
                self.spent = decoder.spent();
                out.read(&read?)?;
            }
        }
        Ok(out)
    }
}

/// The refusal when the checks of tables messages of no subsets have spent
/// their limit.
fn empty_tables_budget_spent() -> Refusal {
    Refusal::unsupported(format!(
        "checking the descriptor lists of this file's tables messages of no subsets takes more than {MAX_SCAN_DESCRIPTORS} descriptor visits, this reader's limit"
    ))
}

/// The refusal of a tables message past [`MAX_TABLES_MESSAGE_DESCRIPTORS`].
fn tables_message_too_large() -> Refusal {
    Refusal::unsupported(format!(
        "its subsets visit more than {MAX_TABLES_MESSAGE_DESCRIPTORS} descriptors in all, this reader's limit for a tables message"
    ))
}

/// The message whose `BUFR` is at `offset`, and where the scan goes on.
fn read_message<S: ByteSource + ?Sized>(
    source: &S,
    offset: u64,
    index: usize,
) -> Result<(Message, u64), FieldglassError> {
    let size = source.size();
    let resync = offset + 4;
    let mut message = Message {
        index,
        offset,
        length: None,
        edition: None,
        identification: None,
        description: None,
        local_section: None,
        data_section: None,
        refusal: None,
        file_tables: None,
    };
    let head = read_head(source, offset, SECTION_0_LEN)?;
    if head.len() < SECTION_0_LEN {
        message.refusal = Some(Refusal::malformed(format!(
            "the source ends {counted_a} after `BUFR`, inside section 0",
            counted_a = counted(head.len() - 4, "byte")
        )));
        return Ok((message, resync));
    }
    let edition = head[7];
    message.edition = Some(edition);
    if edition < 2 {
        // Octets 5 to 7 are section 1's length here, not the message's.
        message.refusal = Some(Refusal::unsupported(format!(
            "edition {edition} is not read: this reader reads editions 3 and 4"
        )));
        return Ok((message, resync));
    }
    let length = u64::from(u24(&head[4..7]));
    message.length = Some(length);
    let end = offset.saturating_add(length);
    let ends_in_marker = length >= (SECTION_0_LEN + END_MARKER.len()) as u64
        && end <= size
        && &*read_at(source, end - 4, 4)? == END_MARKER;
    if !ends_in_marker {
        message.refusal = Some(Refusal::malformed(if end > size {
            // Counted from the message's start, which is the file's only
            // for its first message (#2389).
            format!(
                "section 0 says it is {length} bytes long, but only {} of it {} in the file",
                counted(size - offset, "byte"),
                if size - offset == 1 { "is" } else { "are" }
            )
        } else {
            format!(
                "the {counted_a} section 0 states {verb_a} in `7777`",
                counted_a = counted(length, "byte"),
                verb_a = if length == 1 {
                    "doesn't end"
                } else {
                    "don't end"
                }
            )
        }));
    }
    let next = if ends_in_marker { end } else { resync };
    if !matches!(edition, 3 | 4) {
        message.refusal.get_or_insert_with(|| {
            Refusal::unsupported(format!(
                "edition {edition} is not read: this reader reads editions 3 and 4"
            ))
        });
        return Ok((message, next));
    }
    // A message whose length is wrong is still read as far as its sections
    // allow, within the bytes there are.
    let sections_end = if ends_in_marker {
        end - 4
    } else {
        end.min(size)
    };
    let mut list = None;
    let problem = read_sections(source, &mut message, edition, sections_end, &mut list)?;
    if !ends_in_marker {
        return Ok((message, next));
    }
    if problem.is_some() {
        // The stated length may end on a later message's `7777`: trust it
        // only when the sections walk cleanly to it.
        message.refusal = problem;
        return Ok((message, resync));
    }
    // Only now is the descriptor list read: the message is whole, and the
    // scan steps past it, so each byte of the list is read once.
    if let (Some(list), Some(description)) = (list, message.description.as_mut()) {
        let bytes = read_at(source, list.start, checked(list.len)?)?;
        // A section of odd length past octet 7 ends in a pad octet, which
        // edition 3 asks for to make the length even.
        description.descriptors = Some(
            bytes
                .as_chunks::<2>()
                .0
                .iter()
                .map(|&pair| Descriptor::from_bits(u16::from_be_bytes(pair)))
                .collect(),
        );
    }
    Ok((message, next))
}

/// Read sections 1 to 4 of an edition `edition` message into `message`, up
/// to `end`, the first byte after section 4. A structure that doesn't fit is
/// returned as the refusal; the sections read before it stay read. Section
/// 3's descriptor list isn't read: its range goes in `descriptor_list`.
fn read_sections<S: ByteSource + ?Sized>(
    source: &S,
    message: &mut Message,
    edition: u8,
    end: u64,
    descriptor_list: &mut Option<ByteRange>,
) -> Result<Option<Refusal>, FieldglassError> {
    let start = message.offset + SECTION_0_LEN as u64;
    if start > end {
        return Ok(Some(Refusal::malformed(
            "the message is too short to hold section 1",
        )));
    }
    let mut cursor = FileCursor::within(source, start, end)?;

    let min = SECTION_1_MIN[usize::from(edition == 4)];
    let section_1 = match section(&mut cursor, 1, min)? {
        Ok((head, _)) => head,
        Err(refusal) => return Ok(Some(refusal)),
    };
    let identification = identification(&section_1, edition);
    let has_local_section = identification.has_local_section;
    message.identification = Some(identification);

    if has_local_section {
        let at = cursor.position();
        match section_length(&mut cursor, 2, 4)? {
            Ok(len) => {
                message.local_section = Some(ByteRange::new(at, len));
                cursor.skip(checked(len)?)?;
            }
            Err(refusal) => return Ok(Some(refusal)),
        }
    }

    let (section_3, list) = match section(&mut cursor, 3, SECTION_3_MIN)? {
        Ok(read) => read,
        Err(refusal) => return Ok(Some(refusal)),
    };
    *descriptor_list = Some(list);
    message.description = Some(DataDescription {
        subset_count: u16::from_be_bytes([section_3[4], section_3[5]]),
        observed: section_3[6] & 0x80 != 0,
        compressed: section_3[6] & 0x40 != 0,
        // Read once the message is known whole: see `read_message`.
        descriptors: None,
    });

    let at = cursor.position();
    match section_length(&mut cursor, 4, 4)? {
        Ok(len) => {
            message.data_section = Some(ByteRange::new(at, len));
            cursor.skip(checked(len)?)?;
        }
        Err(refusal) => return Ok(Some(refusal)),
    }
    if cursor.remaining() != 0 {
        return Ok(Some(Refusal::malformed(format!(
            "sections 0 to 5 add up to {counted_a} less than the length section 0 states",
            counted_a = counted(cursor.remaining(), "byte")
        ))));
    }
    Ok(None)
}

/// The length a section's first three octets state, when it is at least
/// `min` and fits in what is left of the message. Only an error from the
/// source is an `Err`.
fn section_length<S: ByteSource + ?Sized>(
    cursor: &mut FileCursor<'_, S>,
    number: u8,
    min: u64,
) -> Result<Result<u64, Refusal>, FieldglassError> {
    let left = cursor.remaining();
    if left < 3 {
        return Ok(Err(Refusal::malformed(format!(
            "the message ends before section {number}"
        ))));
    }
    let len = u64::from(u24(cursor.peek_up_to(3)?));
    Ok(if len < min {
        Err(Refusal::malformed(format!(
            "section {number} states a length of {counted_a}, shorter than its {min}",
            counted_a = counted(len, "byte")
        )))
    } else if len > left {
        Err(Refusal::malformed(format!(
            "section {number} states a length of {len} bytes, and only {left} {} left in the message",
            if left == 1 { "is" } else { "are" }
        )))
    } else {
        Ok(len)
    })
}

/// The first `min` bytes of a section, its fixed fields, with the cursor
/// moved past the rest, and the range of the rest. Reading only the fixed
/// fields keeps the scan's work per `BUFR` found independent of the lengths
/// it states, which a crafted file can make as long as the file.
fn section<S: ByteSource + ?Sized>(
    cursor: &mut FileCursor<'_, S>,
    number: u8,
    min: u64,
) -> Result<Result<(Vec<u8>, ByteRange), Refusal>, FieldglassError> {
    Ok(match section_length(cursor, number, min)? {
        Ok(len) => {
            let head = cursor.take(checked(min)?)?.to_vec();
            let rest = ByteRange::new(cursor.position(), len - min);
            cursor.skip(checked(len - min)?)?;
            Ok((head, rest))
        }
        Err(refusal) => Err(refusal),
    })
}

/// Section 1, already checked to be as long as its edition's shortest.
fn identification(s: &[u8], edition: u8) -> Identification {
    if edition == 3 {
        Identification {
            master_table: s[3],
            sub_centre: u16::from(s[4]),
            centre: u16::from(s[5]),
            update_sequence: s[6],
            has_local_section: s[7] & 0x80 != 0,
            data_category: s[8],
            international_subcategory: None,
            local_subcategory: s[9],
            master_table_version: s[10],
            local_table_version: s[11],
            typical_time: TypicalTime {
                year: Year::OfCentury(s[12]),
                month: s[13],
                day: s[14],
                hour: s[15],
                minute: s[16],
                second: None,
            },
        }
    } else {
        Identification {
            master_table: s[3],
            centre: u16::from_be_bytes([s[4], s[5]]),
            sub_centre: u16::from_be_bytes([s[6], s[7]]),
            update_sequence: s[8],
            has_local_section: s[9] & 0x80 != 0,
            data_category: s[10],
            international_subcategory: Some(s[11]),
            local_subcategory: s[12],
            master_table_version: s[13],
            local_table_version: s[14],
            typical_time: TypicalTime {
                year: Year::Full(u16::from_be_bytes([s[15], s[16]])),
                month: s[17],
                day: s[18],
                hour: s[19],
                minute: s[20],
                second: Some(s[21]),
            },
        }
    }
}

/// The distinct descriptor lists, by the tables they are read with (the
/// master table version used, the bundled local table and the file's
/// tables, by address) and then the list: a file's messages mostly share
/// one list, so it is walked once. Each file's tables are held by the
/// messages that read with them, which outlive the scan, so no address is
/// reused while this is kept.
type Lists = HashMap<(u8, Option<usize>, Option<usize>), HashMap<Vec<Descriptor>, usize>>;

/// What checking a list of a tables message of no subsets found, by the
/// master table version and bundled local table it was checked with.
type EmptyTables = HashMap<(u8, Option<usize>), HashMap<Vec<Descriptor>, Option<Refusal>>>;

fn master_table_refusal(identification: &Identification) -> Refusal {
    Refusal::unsupported(format!(
        "master table {} is not read: the tables here are master table 0's (meteorology)",
        identification.master_table
    ))
}

/// Three octets, most significant first.
fn u24(b: &[u8]) -> u32 {
    u32::from_be_bytes([0, b[0], b[1], b[2]])
}

/// A section length, at most three octets, as a `usize`.
fn checked(len: u64) -> Result<usize, FieldglassError> {
    fieldglass_core::bytes::checked_usize(len, "BUFR section length")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An expansion of `nodes` elements, 0 01 001 each.
    fn elements(nodes: usize) -> Expansion {
        let list = vec![Descriptor::from_fxxyyy(1001).expect("valid"); nodes];
        let mut budget = MAX_SCAN_DESCRIPTORS;
        expand::expand(&list, Lookup::master(38), &mut budget)
            .expect("expands")
            .0
    }

    /// What [`Kept`] lets go to make room: only lists worth less than the
    /// one offered, least first, and nothing when that isn't enough.
    #[test]
    fn a_kept_list_gives_way_only_to_one_worth_more() {
        let kept = Kept {
            shelf: Mutex::default(),
            capacity: 10,
        };
        // Worth 10 and 20 visits a node; the shelf is full.
        assert!(kept.offer(0, elements(5), 50).1);
        assert!(kept.offer(1, elements(5), 100).1);
        // Worth 5: nothing worth less to let go.
        assert!(!kept.offer(2, elements(3), 15).1);
        assert!(kept.get(0).is_some() && kept.get(1).is_some());
        // Worth 15: list 0, worth 10, makes room, and list 1 stays.
        assert!(kept.offer(3, elements(3), 45).1);
        assert!(kept.get(0).is_none());
        assert!(kept.get(1).is_some() && kept.get(3).is_some());
        // Worth 18: letting go of list 3, worth 15, leaves too little
        // room, and list 1 is worth more, so nothing is let go.
        assert!(!kept.offer(4, elements(10), 180).1);
        assert!(kept.get(1).is_some() && kept.get(3).is_some());
        // An offer of a kept list returns the kept one.
        let again = kept.offer(1, elements(5), 100);
        assert!(again.1 && Arc::ptr_eq(&again.0, &kept.get(1).expect("kept")));
    }

    /// Every committed fixture, by name.
    const FIXTURES: &[(&str, &[u8])] = &[
        (
            "compressed",
            include_bytes!("../tests/fixtures/compressed.bufr"),
        ),
        (
            "divergences",
            include_bytes!("../tests/fixtures/divergences.bufr"),
        ),
        (
            "dwd_local",
            include_bytes!("../tests/fixtures/dwd_local.bufr"),
        ),
        (
            "dwd_synop",
            include_bytes!("../tests/fixtures/dwd_synop.bufr"),
        ),
        (
            "dwd_temp",
            include_bytes!("../tests/fixtures/dwd_temp.bufr"),
        ),
        (
            "ecmwf_local",
            include_bytes!("../tests/fixtures/ecmwf_local.bufr"),
        ),
        (
            "ecmwf_tc_ensemble",
            include_bytes!("../tests/fixtures/ecmwf_tc_ensemble.bufr"),
        ),
        (
            "ecmwf_tc_tracks",
            include_bytes!("../tests/fixtures/ecmwf_tc_tracks.bufr"),
        ),
        (
            "edition3_structure",
            include_bytes!("../tests/fixtures/edition3_structure.bufr"),
        ),
        ("ncep_dx", include_bytes!("../tests/fixtures/ncep_dx.bufr")),
        (
            "operators",
            include_bytes!("../tests/fixtures/operators.bufr"),
        ),
        (
            "replications",
            include_bytes!("../tests/fixtures/replications.bufr"),
        ),
        (
            "synop_compressed",
            include_bytes!("../tests/fixtures/synop_compressed.bufr"),
        ),
    ];

    /// What `subset` answers for each subset of message `index`, in order,
    /// up to and including the first error.
    fn one_by_one(reader: &BufrReader, index: usize) -> (Vec<Subset>, Option<String>) {
        let count = reader.messages()[index]
            .description()
            .map_or(0, |d| usize::from(d.subset_count()));
        let mut read = Vec::new();
        for subset in 0..count.max(1) {
            match reader.subset(index, subset) {
                Ok(s) => read.push(s),
                Err(FieldglassError::OutOfRange { .. }) if count == 0 => break,
                Err(e) => return (read, Some(e.to_string())),
            }
        }
        (read, None)
    }

    /// `each_subset` hands over exactly what `subset` answers for every
    /// subset of every message, and fails where `subset` first fails, with
    /// its error, over every committed fixture: compressed and not, local
    /// tables, DX tables messages and refused messages.
    #[test]
    fn each_subset_reads_what_subset_reads_in_every_fixture() {
        let mut subsets = 0;
        for (name, bytes) in FIXTURES {
            // Fresh readers, so neither call finds the other's first walk.
            let one = BufrReader::from_bytes(bytes.to_vec()).unwrap();
            let all = BufrReader::from_bytes(bytes.to_vec()).unwrap();
            for index in 0..one.message_count() {
                let (expected, failed) = one_by_one(&one, index);
                let mut got = Vec::new();
                let result = all.each_subset(index, |at, s| {
                    assert_eq!(at, got.len(), "{name} message {index}: in order");
                    got.push(s);
                    ControlFlow::Continue(())
                });
                assert_eq!(got, expected, "{name} message {index}");
                assert_eq!(
                    result.err().map(|e| e.to_string()),
                    failed,
                    "{name} message {index}"
                );
                subsets += got.len();
            }
        }
        // The fixtures hold this many readable subsets; a reader that read
        // none would pass the comparison above.
        assert!(subsets > 100, "only {subsets} subsets read");
    }

    /// `Break` stops the read after the subset it answered for, and the
    /// call succeeds.
    #[test]
    fn each_subset_stops_where_it_is_told_to() {
        // The compressed SYNOP holds several subsets in one message.
        let reader = BufrReader::from_bytes(FIXTURES[12].1.to_vec()).unwrap();
        let count = reader.messages()[0].description().unwrap().subset_count();
        assert!(count > 2, "{count}");
        let mut seen = Vec::new();
        reader
            .each_subset(0, |at, _| {
                seen.push(at);
                if at == 1 {
                    ControlFlow::Break(())
                } else {
                    ControlFlow::Continue(())
                }
            })
            .unwrap();
        assert_eq!(seen, [0, 1]);
    }

    /// A message past the end is `OutOfRange`, as `subset` says.
    #[test]
    fn each_subset_of_a_message_past_the_end_is_out_of_range() {
        let reader = BufrReader::from_bytes(FIXTURES[3].1.to_vec()).unwrap();
        let past = reader.message_count();
        let e = reader
            .each_subset(past, |_, _| panic!("no subset"))
            .unwrap_err();
        assert!(matches!(e, FieldglassError::OutOfRange { .. }), "{e}");
    }
}

//! Expanding section 3's descriptors through Table D into a tree that keeps
//! the replication structure: [`Expansion`].

use crate::Descriptor;
use crate::message::{Refusal, RefusalKind};
use crate::operators::{self, Operators};
use crate::tables::{Lookup, Source};
use fieldglass_core::error::counted;

/// How deep Table D sequences and replications may nest inside each other,
/// counted together. Real messages nest under ten deep; a deeper list is
/// refused as unsupported.
///
/// The limit may rise in a later release, never fall: a message read today
/// stays readable.
pub const MAX_NESTING: usize = 32;

/// How many descriptors an expansion may hold once every fixed replication
/// is written out and each delayed replication's descriptors are counted
/// once, as eccodes counts its `expandedDescriptors`. A longer one is refused
/// as unsupported.
///
/// The limit may rise in a later release, never fall: a message read today
/// stays readable.
pub const MAX_EXPANDED_DESCRIPTORS: u64 = 1 << 20;

/// How many descriptors opening a file may visit to expand its messages'
/// descriptor lists and read its tables messages (data category 11). Each
/// distinct list is expanded once for the tables it is read with. A file's
/// own tables can define sequences that expand to far more than their size,
/// so the work is bounded for the whole file; a data message or a tables
/// message with subsets that the scan reaches after this budget is spent is
/// refused as unsupported. What the scan leaves of it is what expanding the
/// lists read with a file's tables that the scan didn't expand may spend
/// later, in all (see
/// [`BufrReader::expanded_descriptors`](crate::BufrReader::expanded_descriptors)).
///
/// The lists of DX tables messages of no subsets, which hold nothing to
/// read, are checked within a second allowance of this size, which they
/// share, so data messages and tables messages with subsets can't use up
/// what these checks need.
///
/// The limit may rise in a later release, never fall: a file read today
/// stays readable.
pub const MAX_SCAN_DESCRIPTORS: u64 = 1 << 24;

/// A message's descriptors after Table D expansion.
///
/// Every Table D sequence is replaced by its members, recursively, with the
/// members the message's master table version gives. A replication stays a
/// node that holds the descriptors it repeats, so the structure a decoder
/// walks, and a report shows, is kept: a fixed replication isn't written out
/// and a delayed one isn't resolved, since its count is in the data.
/// Operators stay in the list where they are, for the decoder to apply.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Expansion {
    nodes: Vec<Node>,
}

impl Expansion {
    /// The expanded descriptors, in order.
    pub fn nodes(&self) -> &[Node] {
        &self.nodes
    }

    /// How many nodes it holds, a replication's members included.
    pub(crate) fn node_count(&self) -> u64 {
        fn count(nodes: &[Node]) -> u64 {
            nodes
                .iter()
                .map(|node| match node {
                    Node::Replication(replication) => 1 + count(&replication.members),
                    _ => 1,
                })
                .sum()
        }
        count(&self.nodes)
    }

    /// Let go of every list's spare capacity, before it is kept.
    pub(crate) fn shrink(&mut self) {
        fn shrink(nodes: &mut Vec<Node>) {
            nodes.shrink_to_fit();
            for node in nodes {
                if let Node::Replication(replication) = node {
                    shrink(&mut replication.members);
                }
            }
        }
        shrink(&mut self.nodes);
    }
}

/// One descriptor of an [`Expansion`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Node {
    /// A Table B element, `F` = 0. Its definition may be missing from the
    /// tables when an operator 2 06 comes before it.
    Element(Descriptor),
    /// A Table C operator, `F` = 2.
    Operator(Descriptor),
    /// A replication, `F` = 1, and what it repeats.
    Replication(Replication),
}

/// A replication and the descriptors it repeats.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Replication {
    descriptor: Descriptor,
    factor: Option<Descriptor>,
    members: Vec<Node>,
}

impl Replication {
    /// The replication descriptor itself, `1 XX YYY`. `XX` counts the
    /// descriptors it repeats as the message wrote them, before any of them
    /// was expanded.
    pub fn descriptor(&self) -> Descriptor {
        self.descriptor
    }

    /// How many times the members repeat.
    pub fn count(&self) -> ReplicationCount {
        match self.factor {
            Some(factor) => ReplicationCount::Delayed(factor),
            None => ReplicationCount::Fixed(self.descriptor.y()),
        }
    }

    /// The descriptors repeated, expanded.
    pub fn members(&self) -> &[Node] {
        &self.members
    }
}

/// How many times a [`Replication`] repeats.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ReplicationCount {
    /// A fixed number, `YYY` of the replication descriptor, 1 to 255.
    Fixed(u8),
    /// A number read from the data, as the element this names: 0 31 000,
    /// 0 31 001 or 0 31 002 for a delayed replication, or 0 31 011 or
    /// 0 31 012 for a delayed repetition, which reads the data once and
    /// repeats it.
    Delayed(Descriptor),
}

/// The delayed replication and repetition factors, 0 31 000, 001, 002, 011
/// and 012, which are what may follow `1 XX 000`.
fn is_delayed_factor(descriptor: Descriptor) -> bool {
    descriptor.f() == 0 && descriptor.x() == 31 && matches!(descriptor.y(), 0 | 1 | 2 | 11 | 12)
}

/// What a walk makes of the descriptors it accepts: the tree, or nothing,
/// when only the refusal and the count are wanted.
trait Build {
    type List: Default;
    fn element(list: &mut Self::List, descriptor: Descriptor);
    fn operator(list: &mut Self::List, descriptor: Descriptor);
    fn replication(
        list: &mut Self::List,
        descriptor: Descriptor,
        factor: Option<Descriptor>,
        members: Self::List,
    );
}

/// Builds the [`Expansion`] tree.
struct Tree;

impl Build for Tree {
    type List = Vec<Node>;
    fn element(list: &mut Vec<Node>, descriptor: Descriptor) {
        list.push(Node::Element(descriptor));
    }
    fn operator(list: &mut Vec<Node>, descriptor: Descriptor) {
        list.push(Node::Operator(descriptor));
    }
    fn replication(
        list: &mut Vec<Node>,
        descriptor: Descriptor,
        factor: Option<Descriptor>,
        members: Vec<Node>,
    ) {
        list.push(Node::Replication(Replication {
            descriptor,
            factor,
            members,
        }));
    }
}

/// Builds nothing: the walk only checks and counts.
struct Check;

impl Build for Check {
    type List = ();
    fn element((): &mut (), _: Descriptor) {}
    fn operator((): &mut (), _: Descriptor) {}
    fn replication((): &mut (), _: Descriptor, _: Option<Descriptor>, (): ()) {}
}

/// What a walk carries from one descriptor to the next, in walk order.
struct Walk<'t> {
    lookup: Lookup<'t>,
    /// Descriptors so far, counted as [`MAX_EXPANDED_DESCRIPTORS`] counts.
    count: u64,
    /// The operators in force, walking the list once as the first subset
    /// reads it. Its 2 06 is the one the next descriptor, an element,
    /// answers to.
    ops: Operators,
    /// The first cause found that stops a decode but not the expansion.
    refusal: Option<Refusal>,
    /// The steps the walk may still take, of the scan's budget
    /// ([`MAX_SCAN_DESCRIPTORS`]).
    budget: u64,
}

impl Walk<'_> {
    /// One step of the walk, against the scan's budget.
    fn visit(&mut self) -> Result<(), Refusal> {
        self.budget = self.budget.checked_sub(1).ok_or_else(scan_budget_spent)?;
        Ok(())
    }

    fn add(&mut self, times: u64) -> Result<(), Refusal> {
        self.count = self.count.saturating_add(times);
        if self.count > MAX_EXPANDED_DESCRIPTORS {
            return Err(Refusal::unsupported(format!(
                "the descriptors expand to more than {MAX_EXPANDED_DESCRIPTORS}, this reader's limit"
            )));
        }
        Ok(())
    }

    fn note(&mut self, refusal: Refusal) {
        self.refusal.get_or_insert(refusal);
    }
}

/// Expand `descriptors` with the tables `lookup` reads.
///
/// `Err` when the list can't be expanded: a sequence the tables don't
/// define or can't expand, a replication or a 2 06 that the list doesn't
/// complete, or a size past [`MAX_NESTING`] or [`MAX_EXPANDED_DESCRIPTORS`].
/// A fault inside a sequence's members is the table's, and refused as
/// unsupported, naming the sequence and its table. Otherwise the
/// expansion, and the first cause it found that stops a decode without
/// stopping the expansion: an element the tables don't define with no 2 06
/// before it, or an operator this reader doesn't apply.
///
/// Each descriptor the walk visits, a sequence's included, takes one from
/// `budget`, and the walk is refused as unsupported when it runs out.
pub(crate) fn expand(
    descriptors: &[Descriptor],
    lookup: Lookup<'_>,
    budget: &mut u64,
) -> Result<(Expansion, Option<Refusal>), Refusal> {
    walk::<Tree>(descriptors, lookup, budget).map(|(nodes, refusal)| (Expansion { nodes }, refusal))
}

/// What [`expand`] would refuse, without building the expansion: the
/// refusal, fatal or not, if there is one.
pub(crate) fn check(
    descriptors: &[Descriptor],
    lookup: Lookup<'_>,
    budget: &mut u64,
) -> Option<Refusal> {
    match walk::<Check>(descriptors, lookup, budget) {
        Ok(((), refusal)) => refusal,
        Err(refusal) => Some(refusal),
    }
}

/// The refusal when the scan's budget is spent.
pub(crate) fn scan_budget_spent() -> Refusal {
    Refusal::unsupported(format!(
        "opening the file takes more than {MAX_SCAN_DESCRIPTORS} descriptor visits to expand its descriptor lists and read its tables messages, this reader's limit"
    ))
}

fn walk<B: Build>(
    descriptors: &[Descriptor],
    lookup: Lookup<'_>,
    budget: &mut u64,
) -> Result<(B::List, Option<Refusal>), Refusal> {
    let mut walk = Walk {
        lookup,
        count: 0,
        ops: Operators::default(),
        refusal: None,
        budget: *budget,
    };
    let nodes = expand_list::<B>(descriptors, 0, 1, None, &mut walk);
    *budget = walk.budget;
    let nodes = nodes?;
    if let Some(operator) = walk.ops.local_width {
        return Err(Refusal::malformed(format!(
            "operator {operator} ends the descriptors, with no element after it to describe"
        ))
        .naming(operator));
    }
    Ok((nodes, walk.refusal))
}

/// A list being walked: the list a call was given, or the members of a
/// Table D sequence inside it, which are walked in its place.
struct Frame<'a> {
    list: &'a [Descriptor],
    at: usize,
    /// The sequence and its table, for a sequence's members.
    sequence: Option<(Descriptor, Source)>,
    depth: usize,
}

/// The descriptors of one list, with each Table D sequence in it written
/// out in its place as it is reached.
struct Stream<'a> {
    /// The list's own frame first, then the sequences being walked, the
    /// innermost last.
    frames: Vec<Frame<'a>>,
}

impl<'a> Stream<'a> {
    fn top(&self) -> &Frame<'a> {
        self.frames
            .last()
            .expect("the list's own frame is never popped")
    }

    /// Whether the frame being walked is a sequence with nothing left.
    fn sequence_ended(&self) -> bool {
        let top = self.top();
        top.sequence.is_some() && top.at == top.list.len()
    }

    /// The next descriptor of the frame being walked, if it has one.
    fn next_here(&mut self) -> Option<Descriptor> {
        let top = self
            .frames
            .last_mut()
            .expect("the list's own frame is never popped");
        let next = top.list.get(top.at).copied();
        if next.is_some() {
            top.at += 1;
        }
        next
    }

    /// The next descriptor of the list, leaving every sequence whose
    /// members are all walked first.
    fn next(&mut self) -> Option<Descriptor> {
        while self.frames.len() > 1 && self.sequence_ended() {
            self.frames.pop();
        }
        self.next_here()
    }

    /// The innermost sequence being walked.
    fn within(&self) -> Option<(Descriptor, Source)> {
        self.frames.iter().rev().find_map(|f| f.sequence)
    }
}

/// One list of descriptors, `depth` sequences or replications deep, each of
/// whose descriptors stands for `times` once fixed replications are written
/// out. `within` is the innermost sequence the list was taken from.
///
/// A Table D sequence stands for its members, walked in its place. A
/// replication repeats the next `XX` descriptors of the list it is in,
/// counting a sequence as one. The one exception is NCEP's: its tables
/// define 3 60 001 to 3 60 004 as a delayed replication and its factor
/// alone, and BUFRLIB reads such a sequence as repeating the `XX`
/// descriptors that follow it in the list it is used in, one level up. Any
/// other replication a sequence holds some but not all of the descriptors
/// for stays a fault of the table.
fn expand_list<'s, 't: 's, B: Build>(
    list: &'s [Descriptor],
    depth: usize,
    times: u64,
    within: Option<(Descriptor, Source)>,
    walk: &mut Walk<'t>,
) -> Result<B::List, Refusal> {
    let mut nodes = B::List::default();
    let mut stream = Stream {
        frames: vec![Frame {
            list,
            at: 0,
            sequence: None,
            depth,
        }],
    };
    while let Some(descriptor) = stream.next() {
        let within = stream.within().or(within);
        step::<B>(descriptor, &mut stream, times, within, &mut nodes, walk).map_err(|refusal| {
            match within {
                Some((sequence, source)) => table_fault(refusal, sequence, source, &walk.lookup),
                None => refusal,
            }
        })?;
    }
    Ok(nodes)
}

/// Walk `descriptor`, just taken from `stream`.
fn step<'s, 't: 's, B: Build>(
    descriptor: Descriptor,
    stream: &mut Stream<'s>,
    times: u64,
    within: Option<(Descriptor, Source)>,
    nodes: &mut B::List,
    walk: &mut Walk<'t>,
) -> Result<(), Refusal> {
    if let Some(operator) = walk.ops.local_width
        && descriptor.f() != 0
    {
        return Err(Refusal::malformed(format!(
            "operator {operator} is followed by {descriptor}, not by the element it describes"
        ))
        .naming(operator));
    }
    walk.visit()?;
    let depth = stream.top().depth;
    match descriptor.f() {
        0 => {
            walk.add(times)?;
            let element = walk.lookup.element(descriptor);
            if walk.ops.local_width.is_none() && element.is_none() {
                walk.note(undefined_element(descriptor, within, &walk.lookup));
            } else if let Err(refusal) = walk.ops.coding(descriptor, element.as_deref()) {
                // A width the operators make impossible, which every
                // subset meets here.
                walk.note(refusal);
            }
            B::element(nodes, descriptor);
        }
        1 => {
            walk.add(times)?;
            let x = usize::from(descriptor.x());
            if x == 0 {
                return Err(Refusal::malformed(format!(
                    "replication {descriptor} repeats no descriptors"
                ))
                .naming(descriptor));
            }
            let factor = if descriptor.y() == 0 {
                match stream.next_here() {
                    Some(factor) if is_delayed_factor(factor) => {
                        walk.add(times)?;
                        // A factor wider than the reader reads, which every
                        // subset meets here.
                        if let Some(element) = walk.lookup.element(factor)
                            && let Err(refusal) = operators::factor_width(factor, &element)
                        {
                            walk.note(refusal);
                        }
                        Some(factor)
                    }
                    _ => {
                        return Err(Refusal::malformed(format!(
                            "delayed replication {descriptor} is not followed by a delayed replication factor (0 31 000, 001, 002, 011 or 012)"
                        ))
                        .naming(descriptor));
                    }
                }
            } else {
                None
            };
            // NCEP's replication sequences, 3 60 001 to 3 60 004, are a
            // delayed replication and its factor alone (BUFRLIB `numtab`):
            // they repeat what follows them in the list the sequence is used
            // in, one level up. Any other replication repeats only what its
            // own list holds.
            let open = factor.is_some()
                && stream.sequence_ended()
                && stream
                    .top()
                    .sequence
                    .is_some_and(|(sequence, _)| is_ncep_replication(sequence));
            if open {
                stream.frames.pop();
            }
            let mut members = Vec::with_capacity(x);
            while members.len() < x {
                let Some(member) = stream.next_here() else {
                    return Err(Refusal::malformed(format!(
                        "replication {descriptor} repeats the next {}, and only {} {} it",
                        counted(x, "descriptor"),
                        members.len(),
                        if members.len() == 1 {
                            "follows"
                        } else {
                            "follow"
                        }
                    ))
                    .naming(descriptor));
                };
                members.push(member);
            }
            let repeat =
                times.saturating_mul(u64::from(if factor.is_some() { 1 } else { descriptor.y() }));
            deeper(depth, descriptor)?;
            let inner = expand_list::<B>(&members, depth + 1, repeat, within, walk)?;
            if let Some(operator) = walk.ops.local_width {
                return Err(Refusal::malformed(format!(
                    "operator {operator} ends the descriptors replication {descriptor} repeats, with no element after it to describe"
                ))
                .naming(operator));
            }
            B::replication(nodes, descriptor, factor, inner);
        }
        2 => {
            walk.add(times)?;
            // An operator out of scope, or one Table C's nesting rule
            // forbids here.
            if let Err(refusal) = walk.ops.apply(descriptor) {
                walk.note(refusal);
            }
            B::operator(nodes, descriptor);
        }
        _ => {
            let Some((members, source)) = walk.lookup.sequence(descriptor) else {
                return Err(Refusal::unsupported(format!(
                    "sequence {descriptor} is not in Table D of {}",
                    walk.lookup.names(is_local(descriptor))
                ))
                .naming(descriptor));
            };
            deeper(depth, descriptor)?;
            // The sequence descriptor itself isn't kept, so only its
            // members count; they are walked in its place.
            stream.frames.push(Frame {
                list: members,
                at: 0,
                sequence: Some((descriptor, source)),
                depth: depth + 1,
            });
        }
    }
    Ok(())
}

/// Whether `sequence` is one of NCEP's replication sequences, 3 60 001 to
/// 3 60 004, which BUFRLIB's DX tables use for its four delayed
/// replications (`numtab` in NCEPLIBS-bufr's `fxy.F90`).
fn is_ncep_replication(sequence: Descriptor) -> bool {
    sequence.x() == 60 && (1..=4).contains(&sequence.y())
}

/// Refuse going one level deeper than `depth` past [`MAX_NESTING`].
fn deeper(depth: usize, descriptor: Descriptor) -> Result<(), Refusal> {
    if depth >= MAX_NESTING {
        return Err(Refusal::unsupported(format!(
            "{descriptor} nests sequences and replications more than {MAX_NESTING} deep, this reader's limit"
        ))
        .naming(descriptor));
    }
    Ok(())
}

/// Whether a descriptor is in the part of its table reserved for local use:
/// class 48 to 63, or entry 192 to 255 (Table B notes 5 and 6, and the same
/// for Table D).
fn is_local(descriptor: Descriptor) -> bool {
    descriptor.x() >= 48 || descriptor.y() >= 192
}

/// How a refusal names Table D entry `sequence` of `source`.
fn entry(sequence: Descriptor, source: Source, lookup: &Lookup<'_>) -> String {
    let bundled = if source == Source::File {
        ""
    } else {
        ", as bundled here,"
    };
    format!(
        "Table D entry {sequence} of {}{bundled}",
        lookup.name(source)
    )
}

fn undefined_element(
    descriptor: Descriptor,
    within: Option<(Descriptor, Source)>,
    lookup: &Lookup<'_>,
) -> Refusal {
    let tables = lookup.names(is_local(descriptor));
    let reason = match within {
        Some((sequence, source)) => format!(
            "{} names element {descriptor}, which is not in Table B of {tables}",
            entry(sequence, source, lookup)
        ),
        None => format!("element {descriptor} is not in Table B of {tables}"),
    };
    Refusal::unsupported(reason).naming(descriptor)
}

/// A structural fault found inside the members of Table D entry `sequence`
/// is the table's, not the message's: the message only named the
/// sequence. It is refused as unsupported, naming the entry and its table.
fn table_fault(
    refusal: Refusal,
    sequence: Descriptor,
    source: Source,
    lookup: &Lookup<'_>,
) -> Refusal {
    if refusal.kind != RefusalKind::Malformed {
        return refusal;
    }
    Refusal::unsupported(format!(
        "{} can't be expanded: {}",
        entry(sequence, source, lookup).trim_end_matches(','),
        refusal.reason
    ))
    .naming(sequence)
}

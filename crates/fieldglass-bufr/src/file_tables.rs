//! A file's own tables: the Table B and Table D entries a tables message,
//! data category 11, carries for the messages after it.
//!
//! WMO Table A names category 11 "BUFR tables, complete replacement or
//! update", and Table B class 00 and Table D 3 00 003 and 3 00 004 hold the
//! fields such a message spells an entry out with, all as text:
//!
//! - 0 00 010, 0 00 011 and 0 00 012 (3 00 003): the entry's `F`, `XX` and
//!   `YYY`;
//! - for a Table B entry (3 00 004 after them), 0 00 013 and 0 00 014 its
//!   name, 0 00 015 its unit, 0 00 016 and 0 00 017 the sign and digits of
//!   its scale, 0 00 018 and 0 00 019 those of its reference value, and
//!   0 00 020 its width in bits;
//! - for a Table D entry, 0 00 030 once per member, each a six-digit
//!   `FXXYYY`.
//!
//! NCEP's BUFRLIB writes its DX tables this way (`dxmini` and `wrdxtb` in
//! NCEPLIBS-bufr's `dxtable.F90`): a delayed replication of Table A entries
//! (0 00 001 to 0 00 003), one of 3 00 004, and one of 3 00 003, 2 05 064
//! (the sequence's name) and a delayed replication of 0 00 030. This module
//! reads the entries by those descriptors wherever they stand in the
//! subsets, not by BUFRLIB's byte offsets, so a tables message laid out
//! another way reads too. Table A entries are not needed: section 3 names a
//! message's descriptors itself.

use fieldglass_core::error::counted;
use std::collections::HashMap;
use std::sync::Arc;

use crate::Descriptor;
use crate::decode::{Entry, Subset, Value};
use crate::message::Refusal;
use crate::tables::{Element, FileTables, ValueKind};

/// The Table B and Table D entries one tables message defines, each once:
/// an entry the message defines again the same way is kept once, so what a
/// message holds is bounded by the descriptors there are, not by how many
/// times its subsets repeat them.
#[derive(Debug, Default)]
pub(crate) struct Definitions {
    elements: HashMap<Descriptor, Element>,
    sequences: HashMap<Descriptor, Vec<Descriptor>>,
}

/// Put `value` under `descriptor`, refusing a different one already there.
fn put<T: PartialEq>(
    map: &mut HashMap<Descriptor, T>,
    descriptor: Descriptor,
    value: T,
) -> Result<(), Refusal> {
    match map.get(&descriptor) {
        Some(earlier) if *earlier != value => Err(redefined(descriptor, None)),
        Some(_) => Ok(()),
        None => {
            map.insert(descriptor, value);
            Ok(())
        }
    }
}

impl Definitions {
    /// Add the entries one decoded subset of a tables message defines. The
    /// subsets are read one at a time, so only one is held at once.
    ///
    /// A refusal when an entry is malformed: an `F`, `XX` or `YYY` that
    /// isn't a descriptor, an `F` other than 0 or 3, a Table B entry without
    /// one of its fields or with a field that isn't a number, a width of 0,
    /// a character element whose width isn't whole characters, or a sequence
    /// member that isn't a descriptor. A sequence with no members expands to
    /// nothing, as BUFRLIB reads it. A scale outside -128 to 127 is refused
    /// as unsupported: the reader holds a scale in one octet.
    pub(crate) fn read(&mut self, subset: &Subset) -> Result<(), Refusal> {
        walk(subset.entries(), self)
    }
}

/// Read the entries in `entries`, and in every repetition of a replication
/// among them.
fn walk(entries: &[Entry], out: &mut Definitions) -> Result<(), Refusal> {
    let starts: Vec<usize> = entries
        .iter()
        .enumerate()
        .filter(|(_, entry)| is(entry, 10))
        .map(|(i, _)| i)
        .collect();
    if let Some(&first) = starts.first() {
        // Whatever comes before the first entry, a Table A list for one.
        nested(&entries[..first], out)?;
        for (n, &start) in starts.iter().enumerate() {
            let end = starts.get(n + 1).copied().unwrap_or(entries.len());
            record(&entries[start..end], out)?;
        }
    } else {
        nested(entries, out)?;
    }
    Ok(())
}

fn nested(entries: &[Entry], out: &mut Definitions) -> Result<(), Refusal> {
    for entry in entries {
        if let Entry::Replication(replication) = entry {
            for repetition in replication.repetitions() {
                walk(repetition, out)?;
            }
        }
    }
    Ok(())
}

/// Whether `entry` is element 0 00 `y`.
fn is(entry: &Entry, y: u8) -> bool {
    matches!(entry, Entry::Element(e) if {
        let d = e.descriptor();
        (d.f(), d.x(), d.y()) == (0, 0, y)
    })
}

/// The text of the first 0 00 `y` directly in `record`: `None` when it isn't
/// there, and empty when it is missing.
fn field(record: &[Entry], y: u8) -> Option<String> {
    record
        .iter()
        .find(|entry| is(entry, y))
        .map(|entry| match entry {
            Entry::Element(e) => match e.value() {
                Value::Text(text) => text.trim().to_owned(),
                _ => String::new(),
            },
            _ => unreachable!("`is` matched an element"),
        })
}

/// Every 0 00 030 in `record`, its replications' included, in order.
fn members(record: &[Entry], out: &mut Vec<String>) {
    for entry in record {
        match entry {
            Entry::Element(e) if is(entry, 30) => out.push(match e.value() {
                Value::Text(text) => text.trim().to_owned(),
                _ => String::new(),
            }),
            Entry::Replication(replication) => {
                for repetition in replication.repetitions() {
                    members(repetition, out);
                }
            }
            _ => {}
        }
    }
}

fn number(text: &str, what: &str, of: &str) -> Result<i64, Refusal> {
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) || text.len() > 18 {
        return Err(Refusal::malformed(format!(
            "the tables message defines {of} with {what} {text:?}, which is not a number"
        )));
    }
    // Eighteen digits fit an `i64`.
    Ok(text.parse().expect("at most eighteen digits"))
}

fn sign(text: &str, what: &str, of: &str) -> Result<i64, Refusal> {
    match text {
        "" | "+" => Ok(1),
        "-" => Ok(-1),
        _ => Err(Refusal::malformed(format!(
            "the tables message defines {of} with the {what} sign {text:?}, which is neither + nor -"
        ))),
    }
}

/// A descriptor written `F`, `XX`, `YYY` apart, or as one `FXXYYY`.
fn descriptor(f: &str, x: &str, y: &str) -> Option<Descriptor> {
    let digits = |s: &str, n: usize| {
        (s.len() == n && s.bytes().all(|b| b.is_ascii_digit()))
            .then(|| s.parse::<u8>().ok())
            .flatten()
    };
    Descriptor::new(digits(f, 1)?, digits(x, 2)?, digits(y, 3)?)
}

/// One entry, from its 0 00 010 up to the next.
fn record(record: &[Entry], out: &mut Definitions) -> Result<(), Refusal> {
    let text = |y| field(record, y).unwrap_or_default();
    let (f, x, y) = (text(10), text(11), text(12));
    let Some(defined) = descriptor(&f, &x, &y) else {
        return Err(Refusal::malformed(format!(
            "the tables message defines an entry {f:?} {x:?} {y:?}, which is not a descriptor"
        )));
    };
    match defined.f() {
        0 => {
            let of = format!("element {defined}");
            let missing = (13..=20).find(|&n| n != 14 && field(record, n).is_none());
            if let Some(n) = missing {
                return Err(Refusal::malformed(format!(
                    "the tables message defines {of} without 0 00 0{n}"
                ))
                .naming(defined));
            }
            let name = [text(13), text(14)].join(" ").trim().to_owned();
            let unit = text(15);
            let scale = sign(&text(16), "scale", &of)? * number(&text(17), "the scale", &of)?;
            let reference =
                sign(&text(18), "reference", &of)? * number(&text(19), "the reference value", &of)?;
            let width = number(&text(20), "the width", &of)?;
            let kind = kind(&unit);
            let Ok(scale) = i8::try_from(scale) else {
                return Err(Refusal::unsupported(format!(
                    "the tables message defines {of} with scale {scale}, outside the -128 to 127 this reader holds"
                ))
                .naming(defined));
            };
            let width = match u16::try_from(width) {
                Ok(w) if w > 0 && (kind != ValueKind::Character || w % 8 == 0) => w,
                _ => {
                    return Err(Refusal::malformed(format!(
                        "the tables message defines {of} as {} wide{}",
                        counted(width, "bit"),
                        if kind == ValueKind::Character {
                            ", which is not a whole number of characters"
                        } else {
                            ""
                        }
                    ))
                    .naming(defined));
                }
            };
            let element = Element::from_file(
                defined,
                kind,
                scale,
                reference,
                width,
                Arc::from(name),
                Arc::from(unit),
            );
            put(&mut out.elements, defined, element)?;
        }
        3 => {
            let mut texts = Vec::new();
            members(record, &mut texts);
            // NCEP's tables list some sequences (3 03 051, 3 03 054) with
            // no members. As BUFRLIB stores them, such a sequence expands to
            // nothing, in place of the master table's.
            let mut list = Vec::with_capacity(texts.len());
            for member in texts {
                let parsed = member
                    .get(..1)
                    .zip(member.get(1..3))
                    .zip(member.get(3..))
                    .and_then(|((f, x), y)| descriptor(f, x, y));
                let Some(parsed) = parsed else {
                    return Err(Refusal::malformed(format!(
                        "the tables message gives sequence {defined} the member {member:?}, which is not a descriptor"
                    ))
                    .naming(defined));
                };
                list.push(parsed);
            }
            put(&mut out.sequences, defined, list)?;
        }
        _ => {
            return Err(Refusal::malformed(format!(
                "the tables message defines {defined}, which is neither a Table B nor a Table D entry"
            ))
            .naming(defined));
        }
    }
    Ok(())
}

/// What a unit says an element holds, as BUFRLIB and the WMO tables spell
/// it.
fn kind(unit: &str) -> ValueKind {
    let unit = unit.to_ascii_uppercase();
    if unit == "CCITT IA5" {
        ValueKind::Character
    } else if unit.contains("CODE TABLE") {
        ValueKind::CodeTable
    } else if unit.contains("FLAG TABLE") {
        ValueKind::FlagTable
    } else {
        ValueKind::Numeric
    }
}

/// The tables a run of consecutive tables messages builds, entry by entry.
#[derive(Debug)]
pub(crate) struct Run {
    elements: HashMap<Descriptor, (Element, usize)>,
    sequences: HashMap<Descriptor, (Vec<Descriptor>, usize)>,
    /// The first and last message of the run.
    messages: (usize, usize),
    /// The first message of the run that couldn't be read.
    refused: Option<usize>,
}

impl Run {
    /// A run that starts at tables message `index`.
    pub(crate) fn new(index: usize) -> Self {
        Self {
            elements: HashMap::new(),
            sequences: HashMap::new(),
            messages: (index, index),
            refused: None,
        }
    }

    /// Note that tables message `index` of the run couldn't be read, so the
    /// run's tables are incomplete.
    pub(crate) fn refuse(&mut self, index: usize) {
        self.messages.1 = index;
        self.refused.get_or_insert(index);
    }

    /// The tables the run built, for the messages after it.
    pub(crate) fn tables(&self) -> FileTables {
        FileTables {
            elements: self
                .elements
                .iter()
                .map(|(&d, (element, _))| (d, Arc::new(element.clone())))
                .collect(),
            sequences: self
                .sequences
                .iter()
                .map(|(&d, (list, _))| (d, list.clone()))
                .collect(),
            messages: self.messages,
            refused: self.refused,
        }
    }

    /// Add message `index`'s definitions. A refusal, adding nothing, when it
    /// redefines an entry an earlier message of the run defined
    /// differently.
    pub(crate) fn add(&mut self, index: usize, definitions: Definitions) -> Result<(), Refusal> {
        for (descriptor, element) in &definitions.elements {
            if let Some((earlier, at)) = self.elements.get(descriptor)
                && earlier != element
            {
                return Err(redefined(*descriptor, Some(*at)));
            }
        }
        for (descriptor, list) in &definitions.sequences {
            if let Some((earlier, at)) = self.sequences.get(descriptor)
                && earlier != list
            {
                return Err(redefined(*descriptor, Some(*at)));
            }
        }
        for (descriptor, element) in definitions.elements {
            self.elements.entry(descriptor).or_insert((element, index));
        }
        for (descriptor, list) in definitions.sequences {
            self.sequences.entry(descriptor).or_insert((list, index));
        }
        self.messages.1 = index;
        Ok(())
    }
}

/// `descriptor` defined again differently from its definition in tables
/// message `at`, or earlier in the same message.
fn redefined(descriptor: Descriptor, at: Option<usize>) -> Refusal {
    let place = match at {
        Some(at) => format!("in tables message {at}"),
        None => "earlier in the same message".to_owned(),
    };
    Refusal::malformed(format!(
        "the tables message defines {descriptor} again, differently from {place}"
    ))
    .naming(descriptor)
}

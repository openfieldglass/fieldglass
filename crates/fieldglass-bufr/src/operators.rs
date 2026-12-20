//! The Table C operators the reader applies, and how each element is read
//! under them: [`Operators`] and [`Coding`].
//!
//! The expansion walks a message's descriptors once with this state to find
//! what the list alone shows is wrong, and the decoder walks them again,
//! subset by subset, to read each element. Both go through here, so the
//! listing and the decode refuse a message for the same reasons, in the same
//! words.

use std::collections::HashMap;

use crate::Descriptor;
use crate::message::Refusal;
use crate::tables::{self, Element, ValueKind};

/// The widest element the reader reads as a number: a value is held in 64
/// bits.
const MAX_NUMERIC_WIDTH: i64 = 64;

/// The operators in force at one point of a subset (Table C note 1: each
/// stays defined until it is cancelled or the subset ends).
#[derive(Debug, Default, Clone)]
pub(crate) struct Operators {
    /// 2 01 YYY: bits added to a numeric element's width, YYY - 128.
    width: i64,
    /// 2 02 YYY: added to a numeric element's scale, YYY - 128.
    scale: i64,
    /// The last 2 01, 2 02 or 2 03 YYY with YYY not 0, while it is in force,
    /// for the nesting rule of Table C note 4.
    changed_by: [Option<Descriptor>; 3],
    /// 2 07 YYY, while in force.
    increase: Option<Descriptor>,
    /// 2 08 YYY: a character element's width in bits, YYY x 8.
    character_width: Option<u32>,
    /// 2 03 YYY: the width of each new reference value, while element
    /// descriptors define them.
    defining: Option<u8>,
    /// The reference values 2 03 defined, by element.
    references: HashMap<Descriptor, i64>,
    /// 2 06 YYY, which describes the next element.
    pub(crate) local_width: Option<Descriptor>,
}

/// How one element descriptor is read, with the operators in force applied.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Coding {
    /// A number, a code figure or flags: `width` bits, plus `reference`,
    /// over ten to the `scale`. All ones is missing when `can_be_missing`.
    Number {
        width: u32,
        scale: i32,
        reference: i64,
        can_be_missing: bool,
    },
    /// Text of `width` bits, eight to a character.
    Text { width: u32 },
    /// A new reference value for the element, `width` bits with the sign
    /// in the first (2 03 YYY).
    NewReference { width: u32 },
    /// Bits a 2 06 describes that the reader can't read: an element the
    /// tables don't define, or a character element of a width that isn't
    /// whole characters.
    Skip { width: u32 },
}

impl Operators {
    /// Apply the operator `descriptor`. 2 05 is left to the caller, which
    /// reads its characters.
    pub(crate) fn apply(&mut self, descriptor: Descriptor) -> Result<(), Refusal> {
        let y = descriptor.y();
        match descriptor.x() {
            1..=3 if y != 0 && !(descriptor.x() == 3 && y == 255) => {
                if let Some(increase) = self.increase {
                    return Err(nested(descriptor, increase));
                }
            }
            7 if y != 0 => {
                if let Some(changed) = self.changed_by.iter().flatten().next() {
                    return Err(nested(descriptor, *changed));
                }
            }
            _ => {}
        }
        let slot = usize::from(descriptor.x().wrapping_sub(1));
        match descriptor.x() {
            // YYY = 0 cancels: the Table B value again (Table C note 3).
            1 => {
                self.width = if y == 0 { 0 } else { i64::from(y) - 128 };
                self.changed_by[slot] = (y != 0).then_some(descriptor);
            }
            2 => {
                self.scale = if y == 0 { 0 } else { i64::from(y) - 128 };
                self.changed_by[slot] = (y != 0).then_some(descriptor);
            }
            3 => match y {
                0 => {
                    self.defining = None;
                    self.references.clear();
                    self.changed_by[slot] = None;
                }
                255 => self.defining = None,
                _ if u32::from(y) > 64 => {
                    return Err(Refusal::unsupported(format!(
                        "operator {descriptor} defines reference values {y} bits wide, and this reader holds them in at most 64"
                    ))
                    .naming(descriptor));
                }
                _ => {
                    // A new definition replaces the last, as eccodes reads it:
                    // the specification doesn't say.
                    self.references.clear();
                    self.defining = Some(y);
                    self.changed_by[slot] = Some(descriptor);
                }
            },
            5 => {}
            6 => self.local_width = Some(descriptor),
            7 => self.increase = (y != 0).then_some(descriptor),
            8 => self.character_width = (y != 0).then(|| u32::from(y) * 8),
            _ => return Err(out_of_scope(descriptor)),
        }
        Ok(())
    }

    /// Record the reference value a 2 03 definition gave `descriptor`.
    pub(crate) fn define(&mut self, descriptor: Descriptor, reference: i64) {
        self.references.insert(descriptor, reference);
    }

    /// How the element `descriptor` is read now, whose Table B entry is
    /// `element` (`None` when the tables don't define it), and the 2 06
    /// before it used up.
    ///
    /// Table C note 10: operators aren't applied to class 31, so a
    /// replication factor or a data present indicator always reads as
    /// Table B gives it. eccodes 2.34.1 applies 2 01, 2 02 and 2 07 to them
    /// (ADR-0020 decision 9); 2.48.0 no longer does.
    pub(crate) fn coding(
        &mut self,
        descriptor: Descriptor,
        element: Option<&Element>,
    ) -> Result<Coding, Refusal> {
        if let Some(local) = self.local_width.take() {
            let width = u32::from(local.y());
            return Ok(match element.map(Element::kind) {
                None => Coding::Skip { width },
                Some(ValueKind::Character) if width % 8 == 0 => Coding::Text { width },
                Some(ValueKind::Character) => Coding::Skip { width },
                // Read at the 2 06 width, with reference 0 and scale 0, as
                // eccodes reads a numeric element it knows (ADR-0020
                // decision 6).
                Some(_) => {
                    let width = checked_width(descriptor, i64::from(width), Some(local))?;
                    Coding::Number {
                        width,
                        scale: 0,
                        reference: 0,
                        can_be_missing: can_be_missing(width),
                    }
                }
            });
        }
        let class_31 = descriptor.x() == 31;
        if let Some(width) = self.defining
            && !class_31
        {
            return Ok(Coding::NewReference {
                width: u32::from(width),
            });
        }
        let Some(element) = element else {
            return Err(undefined(descriptor));
        };
        let table_width = i64::from(element.width());
        // Neither class 31 nor a code or flag table is widened by an
        // operator (Table C note 10, and 2 01's own wording), but a file's
        // tables may make one wider than the reader reads.
        if class_31 {
            return Ok(number(
                checked_width(descriptor, table_width, None)?,
                element.scale(),
                element.reference(),
            ));
        }
        Ok(match element.kind() {
            ValueKind::Character => Coding::Text {
                width: self.character_width.unwrap_or(element.width()),
            },
            ValueKind::CodeTable | ValueKind::FlagTable => {
                let reference = self.reference(descriptor, element.reference());
                number(
                    checked_width(descriptor, table_width, None)?,
                    element.scale(),
                    reference,
                )
            }
            ValueKind::Numeric => {
                let increase = self.increase.map_or(0, |d| u32::from(d.y()));
                // ((10 x YYY) + 2) / 3, the fraction dropped.
                let extra = (10 * i64::from(increase) + 2) / 3;
                let by = self.changed_by[0].or(self.increase);
                let width = checked_width(descriptor, table_width + self.width + extra, by)?;
                let scale = i64::from(element.scale()) + self.scale + i64::from(increase);
                let reference = match self.references.get(&descriptor) {
                    Some(&reference) => reference,
                    None => 10i64
                        .checked_pow(increase)
                        .and_then(|power| element.reference().checked_mul(power))
                        .ok_or_else(|| {
                            Refusal::unsupported(format!(
                                "element {descriptor}'s reference value, multiplied by 10 to the {increase} under {}, doesn't fit in 64 bits",
                                self.increase.map_or_else(String::new, |d| d.to_string())
                            ))
                            .naming(descriptor)
                        })?,
                };
                Coding::Number {
                    width,
                    // The scale is at most 127 + 255 plus Table B's, which
                    // fits.
                    scale: i32::try_from(scale).unwrap_or(i32::MAX),
                    reference,
                    can_be_missing: can_be_missing(width),
                }
            }
        })
    }

    fn reference(&self, descriptor: Descriptor, table: i64) -> i64 {
        self.references.get(&descriptor).copied().unwrap_or(table)
    }
}

fn number(width: u32, scale: i32, reference: i64) -> Coding {
    Coding::Number {
        width,
        scale,
        reference,
        can_be_missing: can_be_missing(width),
    }
}

/// Whether all ones means missing: not for a 1-bit element, for which all
/// ones is a value (eccodes `grib_bufr_descriptor_can_be_missing`, which
/// names 0 31 031 as well: it is 1 bit, and operators don't widen class 31).
fn can_be_missing(width: u32) -> bool {
    width > 1
}

/// The width a delayed replication factor `descriptor`, whose Table B
/// entry is `element`, is read at: Table B's, whatever operators are in
/// force (Table C note 10), refused as for any number when the reader can't
/// read it.
pub(crate) fn factor_width(descriptor: Descriptor, element: &Element) -> Result<u32, Refusal> {
    checked_width(descriptor, i64::from(element.width()), None)
}

/// A numeric width, refused when it is 0 or less (malformed) or more than
/// 64 (beyond the reader), naming the operator that changed it.
fn checked_width(
    descriptor: Descriptor,
    width: i64,
    by: Option<Descriptor>,
) -> Result<u32, Refusal> {
    let after = by.map_or_else(String::new, |by| format!(" after {by}"));
    if width <= 0 {
        return Err(Refusal::malformed(format!(
            "element {descriptor} is {width} bits wide{after}: a width must be at least 1"
        ))
        .naming(descriptor));
    }
    if width > MAX_NUMERIC_WIDTH {
        return Err(Refusal::unsupported(format!(
            "element {descriptor} is {width} bits wide{after}, and this reader reads numbers of at most {MAX_NUMERIC_WIDTH}"
        ))
        .naming(descriptor));
    }
    Ok(width as u32)
}

/// 2 07 nested with 2 01, 2 02 or 2 03 (Table C note 4).
fn nested(operator: Descriptor, in_force: Descriptor) -> Refusal {
    Refusal::malformed(format!(
        "operator {operator} comes while {in_force} is in force, and Table C note 4 forbids nesting 2 07 with 2 01, 2 02 or 2 03"
    ))
    .naming(operator)
}

fn undefined(descriptor: Descriptor) -> Refusal {
    Refusal::unsupported(format!(
        "element {descriptor} is not in Table B, and no 2 06 gives its width"
    ))
    .naming(descriptor)
}

/// An operator the reader doesn't apply.
pub(crate) fn out_of_scope(descriptor: Descriptor) -> Refusal {
    let reason = match tables::operator(descriptor) {
        Some(op) => format!(
            "operator {descriptor} ({}) is not one this reader applies",
            op.name()
        ),
        None => format!("operator {descriptor} is not in Table C"),
    };
    Refusal::unsupported(reason).naming(descriptor)
}

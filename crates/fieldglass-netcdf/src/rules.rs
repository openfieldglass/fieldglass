//! The rules of HDF5 this reader repairs, each declared once, and the
//! findings it makes for them (ADR-0022, #2413).
//!
//! A NetCDF-4 / HDF5 file's findings are the floating-point datatypes of its
//! listed variables, and of the attributes on them and on its groups, that
//! break a rule of the datatype message while the value's place stays
//! unambiguous, so the value is read: a bit offset
//! and precision that run past the element, and byte-order bit 6 set before
//! datatype message version 3 defines it. A classic file has none.
//!
//! The rules cite the HDF5 file format specification, version 4.0.

use fieldglass_core::{FieldglassErrorLocation, Finding, ReaderAction, Reference, Rule, quoted};

use crate::hdf5::datatype::{ByteOrder, Datatype, FloatRepairs};

/// The edition of the HDF5 file format specification the rules cite.
const SPEC: &str = "HDF5 file format specification version 4.0";

const DATATYPE_FLOAT: Reference = Reference::new(
    "HDF5 file format specification 4.0, IV.A.3.d The Datatype Message: the Floating-Point \
     Bit Field and Property Descriptions",
    SPEC,
    "https://support.hdfgroup.org/documentation/hdf5/latest/_f_m_t4.html\
     #subsubsec_fmt4_dataobject_hdr_msg_dtmessage",
);

/// A floating-point value's bit offset and precision place it "within the
/// datatype", so together they are at most the element's bits.
///
/// Repaired when they run past it: the sign, exponent and mantissa
/// locations, which must lie inside the element, still say where the value
/// is, so it is read through them, at offset 0 with the element's full
/// width. libhdf5 2.0.0 does not check the two fields and reads the same
/// values.
pub(crate) static FLOAT_BITS: Rule = Rule::new(
    "hdf5.datatype.float-bits",
    "A floating-point value's bit offset and precision place it within its element",
    &[DATATYPE_FLOAT],
);

/// Bit 6 of a floating-point byte order is defined from datatype message
/// version 3, which is "used when a VAX byte-ordered type needs to be
/// encoded".
///
/// Repaired in an older message: the bit is ignored and the byte order is
/// bit 0's, as libhdf5 2.0.0 reads it. In version 3 and later, bit 6
/// without bit 0 is a combination the format reserves, and damage.
pub(crate) static FLOAT_BYTE_ORDER: Rule = Rule::new(
    "hdf5.datatype.float-byte-order",
    "Byte-order bit 6 of a floating-point datatype is defined from datatype message version 3",
    &[DATATYPE_FLOAT],
);

/// Every rule this crate's findings can cite, each once.
pub static RULES: &[&Rule] = &[&FLOAT_BITS, &FLOAT_BYTE_ORDER];

/// What a repaired datatype belongs to.
pub(crate) enum Owner {
    /// A listed variable, by its name in the view: `v`, or `/group/v` when
    /// nested.
    Variable(String),
    /// A group, by its HDF5 path: `/` for the root, `/group` for another.
    Group(String),
}

/// One repair of a datatype: whose it is, the attribute when it is an
/// attribute's, and what was read past.
pub(crate) struct Repair {
    owner: OwnerName,
    attribute: Option<String>,
    kind: RepairKind,
}

/// [`Owner`], as a finding names it: a variable by the location's
/// variable, a group by its HDF5 path.
struct OwnerName {
    variable: Option<String>,
    /// A group's HDF5 path, `/` or `/g`, which its attribute's finding names
    /// it by in the object and the message, a group having no variable.
    /// Empty for a variable, which the location's variable names.
    path: String,
}

/// What one [`Repair`] read past.
enum RepairKind {
    /// The bit offset and precision the message states, and the element's
    /// width in bits.
    BitsPast {
        offset: u16,
        precision: u16,
        width: u32,
    },
    /// The message's version, and the byte order bit 0 gives.
    StrayBit6 { version: u8, order: ByteOrder },
}

impl Repair {
    /// Each repair `repairs` holds for the datatype of `owner`, or of its
    /// attribute `attribute`, read as `datatype`: one per rule.
    pub(crate) fn each(
        owner: &Owner,
        attribute: Option<&str>,
        datatype: &Datatype,
        repairs: FloatRepairs,
    ) -> Vec<Self> {
        let width = datatype.size * 8;
        let bits = repairs
            .bits_past
            .map(|(offset, precision)| RepairKind::BitsPast {
                offset,
                precision,
                width,
            });
        let bit_6 = repairs.stray_bit_6.map(|version| RepairKind::StrayBit6 {
            version,
            order: datatype.byte_order.unwrap_or(ByteOrder::LittleEndian),
        });
        let name = || match owner {
            Owner::Variable(name) => {
                let presented = crate::presented_name(name);
                OwnerName {
                    variable: Some(presented.to_string()),
                    // Not read: the variable names it.
                    path: String::new(),
                }
            }
            Owner::Group(path) => OwnerName {
                variable: None,
                path: path.clone(),
            },
        };
        bits.into_iter()
            .chain(bit_6)
            .map(|kind| Self {
                owner: name(),
                attribute: attribute.map(str::to_string),
                kind,
            })
            .collect()
    }

    /// The rule this repair is about.
    pub(crate) fn rule(&self) -> &'static Rule {
        match self.kind {
            RepairKind::BitsPast { .. } => &FLOAT_BITS,
            RepairKind::StrayBit6 { .. } => &FLOAT_BYTE_ORDER,
        }
    }

    /// The finding: located at the variable for a variable's type or its
    /// attribute's, and at no variable for a group's attribute. Its object
    /// is what within that location was repaired (#2476): `datatype` for a
    /// variable's own type, `attribute "name"` for its attribute's, and the
    /// group's HDF5 path before that for a group's attribute (`/ attribute
    /// "title"` at the root, `/g attribute "units"` below it). The message
    /// names the same.
    pub(crate) fn finding(&self) -> Finding {
        let location = match &self.owner.variable {
            Some(name) => FieldglassErrorLocation::variable(name.clone()),
            None => FieldglassErrorLocation::default(),
        };
        // The subject of the message: the datatype, and whose it is.
        let whose = match (&self.owner.variable, &self.attribute) {
            (Some(v), None) => format!("{}'s floating-point datatype", quoted(v)),
            (Some(v), Some(a)) => format!(
                "the floating-point datatype of {}'s attribute {}",
                quoted(v),
                quoted(a)
            ),
            (None, Some(a)) if self.owner.path == "/" => format!(
                "the floating-point datatype of the global attribute {}",
                quoted(a)
            ),
            (None, Some(a)) => format!(
                "the floating-point datatype of group {}'s attribute {}",
                quoted(&self.owner.path),
                quoted(a)
            ),
            // A group has no datatype of its own; not made.
            (None, None) => format!("{}'s floating-point datatype", quoted(&self.owner.path)),
        };
        let finding = match self.kind {
            RepairKind::BitsPast {
                offset,
                precision,
                width,
            } => Finding::new(
                &FLOAT_BITS,
                ReaderAction::Repaired,
                location,
                format!(
                    "{whose} states bit offset {offset} and precision \
                     {precision}, which run past its {width}-bit element; read at offset 0 \
                     with precision {width}, where its sign, exponent and mantissa are"
                ),
            )
            .with_found(format!("offset {offset}, precision {precision}"))
            .with_expected(format!("offset + precision at most {width}"))
            .with_used(format!("offset 0, precision {width}")),
            RepairKind::StrayBit6 { version, order } => {
                let order = match order {
                    ByteOrder::BigEndian => "big-endian",
                    ByteOrder::LittleEndian => "little-endian",
                };
                Finding::new(
                    &FLOAT_BYTE_ORDER,
                    ReaderAction::Repaired,
                    location,
                    format!(
                        "{whose} sets byte-order bit 6 in a version \
                         {version} message, before version 3 defines it; the bit is ignored, \
                         and the byte order is {order}, as bit 0 says"
                    ),
                )
                .with_found(format!("bit 6 set, version {version}"))
                .with_expected("bit 6 clear before version 3")
                .with_used(order)
            }
        };
        finding.with_object(self.object())
    }

    /// What [`finding`](Self::finding) is about within its location.
    fn object(&self) -> String {
        match (&self.owner.variable, &self.attribute) {
            (_, None) => "datatype".to_string(),
            (Some(_), Some(a)) => format!("attribute {}", quoted(a)),
            (None, Some(a)) => format!("{} attribute {}", self.owner.path, quoted(a)),
        }
    }
}

//! The rules this reader repairs, each declared once, and the findings it
//! makes for them (ADR-0022, #2413).
//!
//! A NetCDF-4 / HDF5 file's findings are the floating-point datatypes of its
//! listed variables, and of the attributes on them and on its groups, that
//! break a rule of the datatype message while the value's place stays
//! unambiguous, so the value is read: a bit offset
//! and precision that run past the element, and byte-order bit 6 set before
//! datatype message version 3 defines it. Those rules cite the HDF5 file
//! format specification, version 4.0.
//!
//! Either kind of file also has a finding for each `_FillValue` or
//! `missing_value` entry of an `_Unsigned` variable, or of a byte read as
//! unsigned by its valid range, that is stated as the unsigned value rather
//! than in the variable's own type, and is read as the stored value it
//! stands for (#2550, #2596). That rule cites the netCDF attribute
//! conventions.
//!
//! And one for each `_FillValue`, `missing_value`, `valid_min`, `valid_max`
//! or `valid_range` entry that is no value of the variable's stored type,
//! which is not used (#2570). That rule is core's, since it is CF's, and a
//! Zarr store's findings cite it too.

use fieldglass_core::array::{
    AttributeValue, CfUnpacking, OutOfTypeEntry, attribute, states_unsigned,
};
use fieldglass_core::{FieldglassErrorLocation, Finding, ReaderAction, Reference, Rule, quoted};

use crate::VarView;
use crate::classic::{UnsignedRead, repaired_sentinel, unsigned_width};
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

const ATTRIBUTE_CONVENTIONS: Reference = Reference::new(
    "NetCDF Users Guide, Appendix A: Attribute Conventions, _FillValue and missing_value",
    "netCDF-C 4.9.3 documentation",
    "https://docs.unidata.ucar.edu/netcdf-c/4.9.3/attribute_conventions.html",
);

const UNSIGNED_DATA: Reference = Reference::new(
    "NetCDF Users Guide, Writing NetCDF Files: Best Practices, Unsigned Data",
    "NetCDF Users Guide, current as of 2026-12-26",
    "https://docs.unidata.ucar.edu/nug/current/best_practices.html#bp_Unsigned-Data",
);

/// A variable's `_FillValue` and `missing_value` are values of its own
/// type: the conventions give the `_FillValue` "the same type as the
/// variable", and a `missing_value` of packed data the packed type.
///
/// Repaired, for a signed integer variable of up to 32 bits that states
/// `_Unsigned = "true"`, when an entry is past the signed range but a value
/// of the unsigned type, such as 65535 on a `short` (#2550): it is read as
/// the stored value whose bits are that unsigned value, -1, and masked.
/// netCDF4-python 1.7.4 does not use such an entry ("cannot be safely
/// cast").
///
/// Repaired the same way on a `byte` with no `_Unsigned` that is read as
/// unsigned because its valid range is one of unsigned bytes, such as 0 to
/// 255 (#2570): a `_FillValue` or `missing_value` from 128 to 255 is the
/// stored byte whose bits it is, so 255 is -1 (#2596). netCDF4-python
/// 1.7.4 reads such a byte as signed and uses neither.
pub(crate) static UNSIGNED_SENTINEL: Rule = Rule::new(
    "netcdf.attribute.unsigned-sentinel",
    "An _Unsigned variable's _FillValue and missing_value are stated in its stored type",
    &[ATTRIBUTE_CONVENTIONS, UNSIGNED_DATA],
);

/// Every rule this crate's findings can cite, each once: its own, and
/// core's [`VALUE_OF_TYPE`](fieldglass_core::array::VALUE_OF_TYPE), which
/// another reader may cite too.
pub static RULES: &[&Rule] = &[
    &FLOAT_BITS,
    &FLOAT_BYTE_ORDER,
    &UNSIGNED_SENTINEL,
    &fieldglass_core::array::VALUE_OF_TYPE,
];

/// One [`UNSIGNED_SENTINEL`] repair: the variable, the attribute, the value
/// as stated and the stored value it was read as.
pub(crate) struct UnsignedSentinel {
    variable: String,
    attribute: &'static str,
    type_name: &'static str,
    /// Why the variable is read as unsigned.
    read: UnsignedRead,
    stated: f64,
    stored: f64,
}

impl UnsignedSentinel {
    /// Every repair the variables of `vars` call for, in the view's order,
    /// the `_FillValue`'s entries before the `missing_value`'s. Read from the
    /// view alone, so it reads nothing from the file.
    pub(crate) fn each(vars: &[VarView]) -> Vec<Self> {
        let mut repairs = Vec::new();
        for var in vars {
            let Some(nc_type) = var.nc_type() else {
                continue;
            };
            let attributes = &var.array.attributes;
            let Some(read) = crate::geometry::unsigned_read(nc_type, attributes) else {
                continue;
            };
            for name in ["_FillValue", "missing_value"] {
                let Some(value) = attribute(attributes, name) else {
                    continue;
                };
                for &stated in value.numbers() {
                    if let Some(stored) = repaired_sentinel(read.width(), stated) {
                        repairs.push(Self {
                            variable: crate::presented_name(var.name()).to_string(),
                            attribute: name,
                            type_name: nc_type.name(),
                            read,
                            stated,
                            stored,
                        });
                    }
                }
            }
        }
        repairs
    }

    /// The finding, located at the variable, with the attribute as its
    /// object.
    pub(crate) fn finding(&self) -> Finding {
        let (stated, stored) = (self.stated, self.stored);
        let var = quoted(&self.variable);
        let on = match self.read {
            UnsignedRead::Flag(_) => format!("the _Unsigned {} {var},", self.type_name),
            UnsignedRead::ByteRange => {
                format!(
                    "the {} {var}, read as unsigned by its valid range,",
                    self.type_name
                )
            }
        };
        Finding::new(
            &UNSIGNED_SENTINEL,
            ReaderAction::Repaired,
            FieldglassErrorLocation::variable(self.variable.clone()),
            format!(
                "{attribute} {stated} is stated as an unsigned value on {on} which is no value of \
                 its stored type; read as the stored value {stored}",
                attribute = self.attribute,
            ),
        )
        .with_found(format!("{stated}"))
        .with_expected(format!("a value of {}", self.type_name))
        .with_used(format!("{stored}"))
        .with_object(format!("attribute {}", quoted(self.attribute)))
    }
}

/// One `_FillValue`, `missing_value`, `valid_min`, `valid_max` or
/// `valid_range` entry of a variable that is no value of its stored type,
/// as [`fieldglass_core::array::VALUE_OF_TYPE`] says (#2570). Read after
/// the [`UNSIGNED_SENTINEL`] repair, so an entry that is repaired is not one.
pub(crate) struct OutOfType {
    variable: String,
    type_name: &'static str,
    entry: OutOfTypeEntry,
    /// The default fill the decode masks in the entry's place: for the
    /// first `_FillValue` entry, which is the one the decode reads, of a
    /// type with an assumed fill, unless `_Unsigned` turns that off
    /// ([`crate::classic::Masked::of_variable`]).
    in_place: Option<String>,
}

impl OutOfType {
    /// Every such entry of the variables of `vars`, in the view's order, as
    /// [`CfUnpacking::out_of_type_nug`] lists a variable's. Read from the view
    /// alone, so it reads nothing from the file.
    pub(crate) fn each(vars: &[VarView]) -> Vec<Self> {
        let mut out = Vec::new();
        for var in vars {
            let Some(nc_type) = var.nc_type() else {
                continue;
            };
            let stated = &var.array.attributes;
            let repaired = crate::geometry::repaired_sentinels(nc_type, stated);
            let attributes = repaired.as_deref().unwrap_or(stated);
            let entries = CfUnpacking::out_of_type_nug(&var.array.element_type, attributes);
            if entries.is_empty() {
                continue;
            }
            let unsigned = unsigned_width(nc_type).is_some()
                && matches!(
                    attribute(stated, "_Unsigned"),
                    Some(AttributeValue::Text(text)) if states_unsigned(text)
                );
            // The decode reads the first `_FillValue` entry alone, so only
            // the first listed can be it, when it is that entry.
            let mut first = attribute(attributes, "_FillValue")
                .and_then(|v| v.numbers().first())
                .map(|v| v.to_bits());
            for entry in entries {
                let is_first = entry.attribute() == "_FillValue"
                    && first.take() == Some(entry.stated().to_bits());
                out.push(Self {
                    variable: crate::presented_name(var.name()).to_string(),
                    type_name: nc_type.name(),
                    in_place: is_first
                        .then(|| crate::classic::assumed_shown(nc_type))
                        .flatten()
                        .filter(|_| !unsigned),
                    entry,
                });
            }
        }
        out
    }

    /// The finding, located at the variable, with the attribute as its
    /// object.
    pub(crate) fn finding(&self) -> Finding {
        self.entry
            .finding(&self.variable, self.type_name, self.in_place.as_deref())
    }
}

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

#[cfg(test)]
mod unsigned_tests {
    use fieldglass_core::array::{ArrayDescription, Attribute, ElementType};

    use super::UnsignedSentinel;
    use crate::VarView;

    fn var(name: &str, element_type: ElementType, attributes: Vec<Attribute>) -> VarView {
        VarView::new(
            0,
            ArrayDescription {
                name: name.to_string(),
                element_type,
                dimensions: vec!["x".to_string()],
                attributes,
                chunk_grid: None,
            },
        )
    }

    /// A sentinel stated past the signed range is repaired, and reported,
    /// only on a signed integer of up to 32 bits whose `_Unsigned` turns the
    /// view on; the CF rule masks what the decode masks (#2550).
    #[test]
    fn only_an_unsigned_sentinel_past_the_signed_range_is_repaired() {
        let flag = |text: &str| Attribute::text("_Unsigned", text);
        let fill = |v: f64| Attribute::number("_FillValue", v);
        let vars = [
            var(
                "on",
                ElementType::Int(16),
                vec![flag("true"), fill(65535.0)],
            ),
            var(
                "off",
                ElementType::Int(16),
                vec![flag("false"), fill(65535.0)],
            ),
            var("none", ElementType::Int(16), vec![fill(65535.0)]),
            var(
                "in_range",
                ElementType::Int(16),
                vec![flag("true"), fill(-1.0)],
            ),
            var(
                "byte",
                ElementType::Int(8),
                vec![
                    flag("True"),
                    Attribute::numbers("missing_value", vec![1.0, 200.0]),
                ],
            ),
            var(
                "long",
                ElementType::Int(64),
                vec![flag("true"), fill(18_446_744_073_709_551_615.0)],
            ),
            var(
                "ushort",
                ElementType::Uint(16),
                vec![flag("true"), fill(65535.0)],
            ),
        ];
        let found: Vec<_> = UnsignedSentinel::each(&vars)
            .iter()
            .map(|r| (r.variable.clone(), r.attribute, r.stated, r.stored))
            .collect();
        assert_eq!(
            found,
            [
                ("on".to_string(), "_FillValue", 65535.0, -1.0),
                ("byte".to_string(), "missing_value", 200.0, -56.0),
            ]
        );
        // The CF rule masks what the decode masks: the repaired value, and
        // for a variable read as signed the attribute as it is stated.
        let rule = |i: usize| crate::geometry::cf_rule(&vars[i].array);
        assert_eq!(rule(0).fill_values(), [-1.0]);
        assert_eq!(rule(0).value(-1.0), None);
        assert_eq!(rule(1).fill_values(), [65535.0]);
        assert_eq!(rule(4).fill_values(), [1.0, -56.0]);
        assert_eq!(rule(5).fill_values(), Vec::<f64>::new());
    }

    /// A byte read as unsigned by its valid range has a sentinel from 128 to
    /// 255 repaired as under `_Unsigned`, and reported so; one whose range
    /// does not make it unsigned, or that states `_Unsigned` at all, keeps
    /// it as stated (#2596).
    #[test]
    fn a_byte_read_as_unsigned_by_its_range_has_its_sentinel_repaired() {
        let range = |low: f64, high: f64| Attribute::numbers("valid_range", vec![low, high]);
        let missing = |v: Vec<f64>| Attribute::numbers("missing_value", v);
        let vars = [
            var(
                "nug",
                ElementType::Int(8),
                vec![
                    range(0.0, 255.0),
                    missing(vec![255.0, 300.0, 5.0, 128.0]),
                    Attribute::number("_FillValue", 200.0),
                ],
            ),
            var(
                "minmax",
                ElementType::Int(8),
                vec![
                    Attribute::number("valid_min", 0.0),
                    Attribute::number("valid_max", 200.0),
                    missing(vec![200.0]),
                ],
            ),
            var(
                "signed_range",
                ElementType::Int(8),
                vec![range(0.0, 127.0), missing(vec![200.0])],
            ),
            var(
                "flag_false",
                ElementType::Int(8),
                vec![
                    Attribute::text("_Unsigned", "false"),
                    range(0.0, 255.0),
                    missing(vec![200.0]),
                ],
            ),
            var(
                "flag_numeric",
                ElementType::Int(8),
                vec![
                    Attribute::number("_Unsigned", 1.0),
                    range(0.0, 255.0),
                    missing(vec![200.0]),
                ],
            ),
            // Only a byte: 200 is a short's own value.
            var(
                "short",
                ElementType::Int(16),
                vec![range(0.0, 255.0), missing(vec![200.0])],
            ),
        ];
        let repairs = UnsignedSentinel::each(&vars);
        let found: Vec<_> = repairs
            .iter()
            .map(|r| (r.variable.clone(), r.attribute, r.stated, r.stored))
            .collect();
        assert_eq!(
            found,
            [
                ("nug".to_string(), "_FillValue", 200.0, -56.0),
                ("nug".to_string(), "missing_value", 255.0, -1.0),
                ("nug".to_string(), "missing_value", 128.0, -128.0),
                ("minmax".to_string(), "missing_value", 200.0, -56.0),
            ]
        );
        assert_eq!(
            repairs[1].finding().message(),
            "missing_value 255 is stated as an unsigned value on the byte \"nug\", read as \
             unsigned by its valid range, which is no value of its stored type; read as the \
             stored value -1"
        );
        // The rule masks the repaired values, and reads the stored -1 as
        // missing rather than as 255.
        let rule = |i: usize| crate::geometry::cf_rule(&vars[i].array);
        assert_eq!(rule(0).fill_values(), [-56.0, -1.0, 300.0, 5.0, -128.0]);
        assert_eq!(rule(0).value(-1.0), None);
        assert_eq!(rule(0).value(-2.0), Some(254.0));
        assert_eq!(rule(1).value(-56.0), None);
        assert_eq!(rule(2).fill_values(), [200.0]);
        assert_eq!(rule(3).fill_values(), [200.0]);
        assert_eq!(rule(4).fill_values(), [200.0]);
        assert_eq!(rule(5).fill_values(), [200.0]);
    }
}

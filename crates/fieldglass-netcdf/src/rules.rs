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
//! A NetCDF-4 / HDF5 file also has a finding for each group that tracks
//! the creation order of its links when some link states none, whose links
//! are read by name (#2752). That rule cites the same specification.
//!
//! Either kind of file also has a finding for each `_FillValue` or
//! `missing_value` entry of an `_Unsigned` variable, or of a byte read as
//! unsigned by its valid range, that is stated as the unsigned value rather
//! than in the variable's own type, and is read as the stored value it
//! stands for (#2550, #2596). That rule,
//! [`UNSIGNED_SENTINEL`](fieldglass_core::array::UNSIGNED_SENTINEL), cites
//! the netCDF attribute conventions, and is core's since a Zarr store reads
//! `_Unsigned` too (#2718).
//!
//! And one for each `_FillValue`, `missing_value`, `valid_min`, `valid_max`
//! or `valid_range` entry that is no value of the variable's stored type,
//! which is not used (#2570), or on a `float` is read as the nearest
//! `float` (#2700). That rule is core's, since it is CF's, and a Zarr
//! store's findings cite it too.

use fieldglass_core::array::{
    CfUnpacking, OutOfTypeEntry, TextStatedEntry, UnsignedSentinelEntry, attribute,
};
use fieldglass_core::{FieldglassErrorLocation, Finding, ReaderAction, Reference, Rule, quoted};

use crate::VarView;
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

const LINK_INFO: Reference = Reference::new(
    "HDF5 file format specification 4.0, IV.A.3.c The Link Info Message: Flags bit 0",
    SPEC,
    "https://support.hdfgroup.org/documentation/hdf5/latest/_f_m_t4.html\
     #subsubsec_fmt4_dataobject_hdr_msg_linkinfo",
);

const LINK: Reference = Reference::new(
    "HDF5 file format specification 4.0, IV.A.3.g The Link Message: Flags bit 2 and Creation \
     Order",
    SPEC,
    "https://support.hdfgroup.org/documentation/hdf5/latest/_f_m_t4.html\
     #subsubsec_fmt4_dataobject_hdr_msg_link",
);

/// A group whose Link Info message says "creation order for the links is
/// tracked" states it on each of its links: a Link message without the
/// field means "creation order information is not stored for links in
/// this group".
///
/// Repaired when some link states none: the group's links are read in
/// name order, as in a group that does not track creation order. netCDF-C
/// reads a tracked group in creation order, which such a group does not
/// give, so no axis of a dataset there without dimension scales is put on
/// one of the group's dimensions, which that order would choose (#2752).
/// libhdf5 does not write such a group.
pub(crate) static LINK_CREATION_ORDER: Rule = Rule::new(
    "hdf5.link.creation-order",
    "A group that tracks the creation order of its links states it on every link",
    &[LINK_INFO, LINK],
);

/// A group of [`LINK_CREATION_ORDER`] that is read by name: its HDF5 path,
/// or the end of a long one after `…`.
pub(crate) struct UnorderedGroup(pub(crate) String);

impl UnorderedGroup {
    /// The finding, at no variable, with the group's HDF5 path as its
    /// object.
    pub(crate) fn finding(&self) -> Finding {
        let group = if self.0 == "/" {
            "the root group".to_string()
        } else {
            format!("group {}", quoted(&self.0))
        };
        // Also when no link states one: the group says they are tracked.
        Finding::new(
            &LINK_CREATION_ORDER,
            ReaderAction::Repaired,
            FieldglassErrorLocation::default(),
            format!(
                "not every link in {group} states its creation order, which the group says it \
                 tracks, so its links are read by name, and an axis of a dataset in it with no \
                 dimension scale joins none of its dimensions"
            ),
        )
        .with_object(self.0.clone())
        .with_found("a link with no creation order")
        .with_expected("a creation order on every link")
        .with_used("name order")
    }
}

/// Every rule this crate's findings can cite, each once: its own, and
/// core's [`UNSIGNED_SENTINEL`](fieldglass_core::array::UNSIGNED_SENTINEL),
/// [`VALUE_OF_TYPE`](fieldglass_core::array::VALUE_OF_TYPE) and
/// [`PACKING_TYPE`](fieldglass_core::array::PACKING_TYPE), which another
/// reader may cite too.
pub static RULES: &[&Rule] = &[
    &FLOAT_BITS,
    &FLOAT_BYTE_ORDER,
    &LINK_CREATION_ORDER,
    &fieldglass_core::array::UNSIGNED_SENTINEL,
    &fieldglass_core::array::VALUE_OF_TYPE,
    &fieldglass_core::array::PACKING_TYPE,
];

/// One [`UNSIGNED_SENTINEL`](fieldglass_core::array::UNSIGNED_SENTINEL)
/// repair: the variable, its type's name and the entry core's rule repairs.
pub(crate) struct UnsignedSentinel<'a> {
    /// Borrowed from the view, so an entry costs no copy of the name.
    variable: &'a str,
    type_name: &'static str,
    entry: UnsignedSentinelEntry,
}

impl<'a> UnsignedSentinel<'a> {
    /// Every repair the variables of `vars` call for, in the view's order,
    /// the `_FillValue`'s entries before the `missing_value`'s, as
    /// [`CfUnpacking::unsigned_sentinels_nug`] lists a variable's. Read from
    /// the view alone, so it reads nothing from the file.
    pub(crate) fn each(vars: &'a [VarView]) -> Vec<Self> {
        let mut repairs = Vec::new();
        for var in vars {
            let Some(nc_type) = var.nc_type() else {
                continue;
            };
            for entry in
                CfUnpacking::unsigned_sentinels_nug(&var.array.element_type, &var.array.attributes)
            {
                repairs.push(Self {
                    variable: crate::presented_name(var.name()),
                    type_name: nc_type.name(),
                    entry,
                });
            }
        }
        repairs
    }

    /// The finding, located at the variable, with the attribute as its
    /// object.
    pub(crate) fn finding(&self) -> Finding {
        self.entry.finding(self.variable, self.type_name)
    }
}

/// One `_FillValue`, `missing_value`, `valid_min`, `valid_max` or
/// `valid_range` entry of a variable that is no value of its stored type,
/// as [`fieldglass_core::array::VALUE_OF_TYPE`] says (#2570), or a
/// `scale_factor` or `add_offset` that is no number, as
/// [`fieldglass_core::array::PACKING_TYPE`] says (#2783). An entry the
/// [`UNSIGNED_SENTINEL`](fieldglass_core::array::UNSIGNED_SENTINEL) repair
/// reads as a stored value is not one.
pub(crate) struct OutOfType<'a> {
    /// Borrowed from the view, so an entry costs no copy of the name.
    variable: &'a str,
    type_name: &'static str,
    entry: Entry,
    /// The default fill the decode masks in the entry's place: for the
    /// first `_FillValue` entry, which is the one the decode reads, of a
    /// type with an assumed fill ([`crate::classic::Masked::of_variable`]).
    /// The finding of an entry read as the nearest `float` names that
    /// instead (#2700).
    /// An `_Unsigned` variable's is its stored type's, as stored (#2612).
    in_place: Option<String>,
}

/// What an [`OutOfType`] is about: a sentinel or bound stated as text
/// (#2719) or as several strings (#2783), a `scale_factor` or `add_offset`
/// stated as text or as several strings (#2783), or an entry that is no
/// value of the type.
enum Entry {
    Text(TextStatedEntry),
    Value(OutOfTypeEntry),
}

impl<'a> OutOfType<'a> {
    /// Every such entry of the variables of `vars`, in the view's order, as
    /// [`CfUnpacking::out_of_type_nug`] lists a variable's, after the
    /// attributes it states as text, as [`CfUnpacking::stated_as_text_nug`]
    /// lists them (#2719). Read from the view alone, so it reads nothing
    /// from the file.
    pub(crate) fn each(vars: &'a [VarView]) -> Vec<Self> {
        let mut out = Vec::new();
        for var in vars {
            let Some(nc_type) = var.nc_type() else {
                continue;
            };
            let attributes = &var.array.attributes;
            let variable = crate::presented_name(var.name());
            // The decode reads a text `_FillValue` as the rule does, so when
            // the rule does not use it, the decode masks the default fill in
            // its place, when the type has one; the finding names it then.
            for entry in CfUnpacking::stated_as_text_nug(&var.array.element_type, attributes) {
                out.push(Self {
                    variable,
                    type_name: nc_type.name(),
                    in_place: (entry.attribute() == "_FillValue")
                        .then(|| crate::classic::assumed_shown(nc_type))
                        .flatten(),
                    entry: Entry::Text(entry),
                });
            }
            let entries = CfUnpacking::out_of_type_nug(&var.array.element_type, attributes);
            if entries.is_empty() {
                continue;
            }
            // The decode reads the first `_FillValue` entry alone, so only
            // the first listed can be it, when it is that entry.
            let mut first = attribute(attributes, "_FillValue")
                .and_then(|v| v.numbers().first())
                .map(|v| v.to_bits());
            for entry in entries {
                let is_first = entry.attribute() == "_FillValue"
                    && first.take() == Some(entry.stated().to_bits());
                out.push(Self {
                    variable,
                    type_name: nc_type.name(),
                    in_place: is_first
                        .then(|| crate::classic::assumed_shown(nc_type))
                        .flatten(),
                    entry: Entry::Value(entry),
                });
            }
        }
        out
    }

    /// The rule the finding cites.
    pub(crate) fn rule(&self) -> &'static Rule {
        match &self.entry {
            Entry::Text(entry) => entry.rule(),
            Entry::Value(_) => &fieldglass_core::array::VALUE_OF_TYPE,
        }
    }

    /// The finding, located at the variable, with the attribute as its
    /// object.
    pub(crate) fn finding(&self) -> Finding {
        let in_place = self.in_place.as_deref();
        match &self.entry {
            Entry::Text(entry) => entry.finding(self.variable, self.type_name, in_place),
            Entry::Value(entry) => entry.finding(self.variable, self.type_name, in_place),
        }
    }
}

/// What a repaired datatype belongs to.
pub(crate) enum Owner<'v, 'g> {
    /// A listed variable, by its name in the view: `v`, or `/group/v` when
    /// nested.
    Variable(&'v str),
    /// A group, by its HDF5 path: `/` for the root, `/group` for another.
    /// Borrowed from the walk, which holds one path at a time; a repair
    /// keeps the path as a finding shows it, at most its last 256 bytes.
    Group(&'g str),
}

/// One repair of a datatype: whose it is, the attribute when it is an
/// attribute's, and what was read past.
pub(crate) struct Repair<'v> {
    owner: OwnerName<'v>,
    attribute: Option<String>,
    kind: RepairKind,
}

/// [`Owner`], as a finding names it: a variable by the location's
/// variable, a group by its HDF5 path.
struct OwnerName<'v> {
    /// Borrowed from the view, so a repair costs no copy of the name.
    variable: Option<&'v str>,
    /// A group's HDF5 path, `/` or `/g`, which its attribute's finding names
    /// it by in the object and the message, a group having no variable, as
    /// [`shown_path_of`](crate::hdf5::group::shown_path_of) cuts it: at
    /// most its last 256 bytes, so a deep chain of repaired groups holds no
    /// copy of each path above them (#2752). Empty for a variable, which
    /// the location's variable names.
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

impl<'v> Repair<'v> {
    /// Each repair `repairs` holds for the datatype of `owner`, or of its
    /// attribute `attribute`, read as `datatype`: one per rule.
    pub(crate) fn each(
        owner: &Owner<'v, '_>,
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
                    variable: Some(presented),
                    // Not read: the variable names it.
                    path: String::new(),
                }
            }
            Owner::Group(path) => OwnerName {
                variable: None,
                path: crate::hdf5::group::shown_path_of(path),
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
            Some(name) => FieldglassErrorLocation::variable(name.to_string()),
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
            .map(|r| {
                let e = &r.entry;
                (
                    r.variable.to_string(),
                    e.attribute(),
                    e.stated(),
                    e.stored(),
                )
            })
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
            .map(|r| {
                let e = &r.entry;
                (
                    r.variable.to_string(),
                    e.attribute(),
                    e.stated(),
                    e.stored(),
                )
            })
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

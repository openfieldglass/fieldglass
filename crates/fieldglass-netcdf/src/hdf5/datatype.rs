//! HDF5 datatype message (`0x0003`) decoder (issue #39, under #33). Decodes the
//! element-type metadata of a dataset or attribute, mapping it to the classic
//! [`NcType`] used elsewhere in the crate.
//!
//! Only the datatype classes NetCDF-4 climate data actually uses are decoded:
//! fixed-point integers, IEEE floating point, and fixed-length strings. The
//! compound / enum / array / opaque / reference / variable-length classes are
//! out of scope (#39 non-goals) and rejected with
//! [`FieldglassError::UnsupportedSection`] naming the class — not `Parse`,
//! because a caller acts on the two differently: the dimension-scale layer
//! skips a dataset whose type it cannot decode and reports it, where a parse
//! failure still fails the file (#550).
//!
//! The on-disk message begins with a "class and version" byte whose **low
//! nibble is the class** and **high nibble is the version**, followed by a
//! 24-bit class bit field, a 4-byte element size, and class-specific
//! properties.
//!
//! A numeric element need not fill its container. A fixed-point type carries a
//! bit offset and a bit precision: the value is the `precision` bits starting
//! `offset` bits above the least significant bit, and the bits either side are
//! padding (#795). [`Datatype::element_bits`] is the one place those are
//! applied, and every numeric read (dataset values, the fill value they fall
//! back to, attribute values) goes through it. A floating-point type describes
//! its sign, exponent and mantissa fields the same way; only the IEEE 754
//! binary16 / binary32 / binary64 layouts are decoded (binary16 as
//! [`NcType::Float16`], #2064), and any other layout is refused
//! with [`FieldglassError::UnsupportedSection`] rather than read as IEEE.
//! [`decode_repairing`], which a dataset or attribute is read through, also reads an IEEE
//! float whose bit offset and precision run past its element, or whose
//! byte-order bit 6 is set before version 3, and says which it read past
//! (#2413).
//!
//! A numeric message whose fields break the format's own rules (bits outside
//! the element, overlapping fields, a value the format reserves) is
//! [`FieldglassError::Parse`] instead: damage, not a type this build lacks
//! (#2399). `fixed_point_bits` and `check_float_fields` draw that line, and
//! run before the width is mapped to an `NcType`.
//!
//! Reference: HDF5 file format specification version 4.0, IV.A.3.d "The
//! Datatype Message", the Fixed-Point and Floating-Point bit field and
//! property tables.

use super::object_header::read_uint_le;
use crate::classic::NcType;
use fieldglass_core::FieldglassError;
use fieldglass_core::array::LeftOutCause;
use fieldglass_core::bits::half_to_f64;
use fieldglass_core::error::counted;
use std::collections::HashSet;

/// Byte order of a numeric datatype.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ByteOrder {
    /// Least significant byte first.
    LittleEndian,
    /// Most significant byte first.
    BigEndian,
}

/// The datatype classes this decoder supports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub(crate) enum DatatypeClass {
    /// Class 0 — integer.
    FixedPoint,
    /// Class 1 — IEEE float.
    FloatingPoint,
    /// Class 3 — fixed-length string. Also how an attribute of a
    /// variable-length string type (class 9, netCDF-4's `NC_STRING`) is
    /// presented once its text is read: there is no text class beside this
    /// one to give it. [`Datatype::variable_length`] tells the two apart.
    FixedLengthString,
}

/// Decoded element type of a dataset or attribute.
///
/// The datatype message has more properties than these (#795 added the bit
/// offset and precision), so one comes from [`decode`] rather than being built
/// field by field.
///
/// Two are equal when they describe the same datatype: the private mark an
/// attribute read as its first element only carries (#1689) is not part of
/// it, so such an attribute's datatype equals [`decode`] of the same bytes.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub(crate) struct Datatype {
    /// Which of the three supported classes this is.
    pub class: DatatypeClass,
    /// Element size in bytes.
    pub size: u32,
    /// Whether a fixed-point type is signed (always `false` for float/string).
    pub signed: bool,
    /// Byte order for numeric types; `None` for strings.
    pub byte_order: Option<ByteOrder>,
    /// The equivalent classic NetCDF type.
    pub nc_type: NcType,
    /// Bit offset of the value within the element: the number of padding bits
    /// below it. Read from a fixed-point message; `0` for floating-point (only
    /// full-width IEEE layouts decode) and for strings.
    pub bit_offset: u16,
    /// Number of significant bits in the value. Read from a fixed-point
    /// message; the full container width for floating-point; `0` for strings.
    /// A signed value's sign bit is the top one of these, not of the container.
    pub bit_precision: u16,
    /// Whether this is a variable-length string (class 9, type 1), netCDF-4's
    /// `NC_STRING`, presented as text: [`Self::class`] is then
    /// [`DatatypeClass::FixedLengthString`] and [`Self::nc_type`]
    /// [`NcType::Char`], the text class and type the enums have. An attribute
    /// of this type is `string` in
    /// [`Hdf5Attribute::type_name`](crate::hdf5::attribute::Hdf5Attribute::type_name),
    /// as netCDF-C reports it (#1570). `false` for every other datatype.
    pub variable_length: bool,
    /// Not a property of the file's datatype: set on an attribute's copy
    /// when its fixed-length string array could not be read whole, so only
    /// its first element was kept, as 0.6.0 read every such array (#1689).
    /// The attribute is then text, not the CDL of several strings, and the
    /// listing names it as read in part. `false` everywhere else.
    pub(crate) first_element_only: bool,
}

impl PartialEq for Datatype {
    /// Every property of the datatype; not `first_element_only`, which
    /// says how one attribute was read.
    fn eq(&self, other: &Self) -> bool {
        let Self {
            class,
            size,
            signed,
            byte_order,
            nc_type,
            bit_offset,
            bit_precision,
            variable_length,
            first_element_only: _,
        } = self;
        *class == other.class
            && *size == other.size
            && *signed == other.signed
            && *byte_order == other.byte_order
            && *nc_type == other.nc_type
            && *bit_offset == other.bit_offset
            && *bit_precision == other.bit_precision
            && *variable_length == other.variable_length
    }
}

impl Eq for Datatype {}

// HDF5 datatype class codes (low nibble of the class-and-version byte).
const CLASS_FIXED_POINT: u8 = 0;
const CLASS_FLOATING_POINT: u8 = 1;
const CLASS_STRING: u8 = 3;
const CLASS_REFERENCE: u8 = 7;
const CLASS_VARIABLE_LENGTH: u8 = 9;

/// The datatype class in the low nibble of a message's class-and-version byte,
/// without decoding the rest. Lets the dimension-scale layer dispatch on the
/// structural classes (reference, variable-length) that [`decode`] rejects.
///
/// This is also the one place a datatype message's version is checked, so every
/// way into a datatype ([`decode`], [`decode_reference`], [`decode_vlen`],
/// [`vlen_string_as_text`]) refuses a version the same way. The version is the
/// high nibble of the first byte. HDF5 file format specification 4.0,
/// IV.A.3.d "The Datatype Message": version 0 is "Never used" and 1 to 5 are
/// defined, so 0 is damage. A version above 5 may be defined by a newer
/// edition: valid, and not readable by this build (orchestrator decision,
/// #1061).
pub(crate) fn class_of(body: &[u8]) -> Result<u8, FieldglassError> {
    let first = *body
        .first()
        .ok_or_else(|| FieldglassError::Parse("empty datatype message".into()))?;
    match version_error(body) {
        Some(err) => Err(err),
        None => Ok(first & 0x0f),
    }
}

/// The error for a datatype message whose version is not one this build
/// reads (1 to 5), or `None` when the version is fine or there is no first
/// byte. [`class_of`] returns it; the attribute listing names the attribute
/// it left out for it, rather than leave it out unsaid (#1569).
pub(crate) fn version_error(body: &[u8]) -> Option<FieldglassError> {
    let version = body.first()? >> 4;
    (!(1..=5).contains(&version))
        .then(|| super::version_out_of_range("datatype message", version, 1, 5))
}

/// What an HDF5 **reference** (class 7) datatype points at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub(crate) enum ReferenceKind {
    /// An object reference — the referenced object's header address.
    Object,
    /// A dataset-region reference (object address + a selection). Not decoded.
    DatasetRegion,
}

/// A decoded reference (class 7) datatype. `size` is the address width in bytes
/// (the superblock's offset size); an object reference value is that many bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ReferenceDatatype {
    /// What the reference points at.
    pub kind: ReferenceKind,
    /// The address width in bytes — the size of one reference value.
    pub size: u32,
}

/// Decode a reference (class 7) datatype message body. The low nibble of the bit
/// field selects object vs. dataset-region reference.
pub(crate) fn decode_reference(body: &[u8]) -> Result<ReferenceDatatype, FieldglassError> {
    if body.len() < 8 {
        return Err(FieldglassError::Parse(
            "reference datatype message too small".into(),
        ));
    }
    if class_of(body)? != CLASS_REFERENCE {
        return Err(FieldglassError::Parse(
            "datatype is not a reference (class 7)".into(),
        ));
    }
    let kind = match read_uint_le(body, 1, 3)? & 0x0f {
        0 => ReferenceKind::Object,
        1 => ReferenceKind::DatasetRegion,
        // The revised references of HDF5 1.12 (object, dataset region and
        // attribute): valid, and not read here (#1061). The specification's
        // own table for datatype version 4 lists only type 2, but its text on
        // the version field, and libhdf5's `H5R_type_t`, define 2, 3 and 4;
        // all three are taken as defined.
        kind @ 2..=4 => {
            return Err(FieldglassError::UnsupportedSection(format!(
                "HDF5 reference type {kind} (a revised reference, HDF5 1.12) is not read"
            )));
        }
        other => {
            return Err(FieldglassError::Parse(format!(
                "HDF5 reference type {other} is not one the format defines (0 to 4)"
            )));
        }
    };
    let size = read_uint_le(body, 4, 4)? as u32;
    Ok(ReferenceDatatype { kind, size })
}

/// The base element of a variable-length datatype, as far as the dimension-scale
/// layer needs it: a reference base is decoded; any other class is reported by
/// its class code so callers can reject it with a clear message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum VlenBase {
    /// A reference base, decoded — what `DIMENSION_LIST` carries.
    Reference(ReferenceDatatype),
    /// Any other base, reported by its class code so the caller can reject it
    /// by name rather than as "unsupported".
    Other(u8),
}

/// A decoded variable-length (class 9) datatype. `is_sequence` distinguishes a
/// vlen sequence (`H5T_VLEN_SEQUENCE`, e.g. `DIMENSION_LIST`) from a vlen string.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct VlenDatatype {
    /// `true` for `H5T_VLEN_SEQUENCE`, `false` for a vlen string.
    pub is_sequence: bool,
    /// The sequence's element type.
    pub base: VlenBase,
}

/// Decode a variable-length (class 9) datatype message body. The low nibble of
/// the bit field is the vlen type (0 = sequence, 1 = string); the base datatype
/// message follows the 8-byte fixed head.
pub(crate) fn decode_vlen(body: &[u8]) -> Result<VlenDatatype, FieldglassError> {
    if body.len() < 8 {
        return Err(FieldglassError::Parse(
            "variable-length datatype message too small".into(),
        ));
    }
    if class_of(body)? != CLASS_VARIABLE_LENGTH {
        return Err(FieldglassError::Parse(
            "datatype is not variable-length (class 9)".into(),
        ));
    }
    let vlen_type = read_uint_le(body, 1, 3)? & 0x0f;
    let is_sequence = vlen_type == 0;
    let base_bytes = &body[8..];
    let base = match class_of(base_bytes)? {
        CLASS_REFERENCE => VlenBase::Reference(decode_reference(base_bytes)?),
        other => VlenBase::Other(other),
    };
    Ok(VlenDatatype { is_sequence, base })
}

/// The variable-length type nibble of a vlen **string** (`H5T_VLEN_STRING`);
/// 0 is a sequence, and 2 to 15 are reserved.
const VLEN_TYPE_STRING: u64 = 1;

/// How an attribute whose datatype is a variable-length string (class 9,
/// type 1: netCDF-4's `NC_STRING`) is presented once its text has been read
/// from the global heap, or `None` for any other datatype.
///
/// As text: [`DatatypeClass::FixedLengthString`] and [`NcType::Char`], the one
/// text class and type this crate's public enums have, so the attribute
/// reaches a caller the way an `NC_CHAR` one does, with
/// [`Datatype::variable_length`] set so its type is still reported as
/// `string` ([`Datatype::type_name`], #1570). `size` keeps the message's
/// own element size, the width of one on-disk global-heap reference. Only an
/// attribute is read this way; a dataset of this type is still declined
/// ([`unsupported_cause`] reports it as text).
///
/// Reference: HDF5 file format specification version 4.0, IV.A.3.d,
/// "Variable-Length Bit Field Description".
pub(crate) fn vlen_string_as_text(body: &[u8]) -> Option<Datatype> {
    if class_of(body).ok()? != CLASS_VARIABLE_LENGTH || body.len() < 8 {
        return None;
    }
    if read_uint_le(body, 1, 3).ok()? & 0x0f != VLEN_TYPE_STRING {
        return None;
    }
    Some(Datatype {
        class: DatatypeClass::FixedLengthString,
        size: read_uint_le(body, 4, 4).ok()? as u32,
        signed: false,
        byte_order: None,
        nc_type: NcType::Char,
        bit_offset: 0,
        bit_precision: 0,
        variable_length: true,
        first_element_only: false,
    })
}

/// Decode a datatype message body.
///
/// A floating-point message that breaks one of the rules
/// [`decode_repairing`] reads past is declined here, as a non-IEEE layout.
/// Every read goes through [`decode_repairing`], which says what it read
/// past; this is the classification [`unsupported_cause`] makes of a type
/// that one declined, and the two decline in the same words.
pub(crate) fn decode(body: &[u8]) -> Result<Datatype, FieldglassError> {
    decode_with(body, false).map(|(datatype, _)| datatype)
}

/// [`decode`], reading past two faults of a floating-point message whose
/// value's place is still unambiguous, and saying which it read past
/// (#2413). The caller reports each one: a dataset's and an attribute's are
/// the file's findings.
///
/// - A bit offset and precision that run past the element. The format
///   places the value "within the datatype" (HDF5 file format specification
///   4.0, IV.A.3.d, "Floating-Point Property Description"), so these two
///   fields are wrong, but the sign, exponent and mantissa locations are
///   checked to lie inside the element and still say where every bit of
///   the value is. libhdf5 2.0.0 does not check the two fields, and reads
///   the value through those locations.
/// - Byte-order bit 6 set in a message before version 3, which first
///   defines it ("Used when a VAX byte-ordered type needs to be encoded").
///   libhdf5 2.0.0 ignores bit 6 there and takes the order from bit 0
///   alone, and so does this.
///
/// Every other result is [`decode`]'s, errors included, word for word: a
/// float that is non-IEEE in another way as well is declined in the same
/// words, so a caller that asks [`unsupported_cause`] of a type this
/// declined gets its cause.
pub(crate) fn decode_repairing(body: &[u8]) -> Result<(Datatype, FloatRepairs), FieldglassError> {
    decode_with(body, true)
}

/// What [`decode_repairing`] read past in a floating-point message (#2413).
/// Both `None` for a message it read as written, and for every other class.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct FloatRepairs {
    /// The bit offset and precision the message states, when together they
    /// run past the element. The value is read at offset 0 with the
    /// element's full width, where its sign, exponent and mantissa are.
    pub bits_past: Option<(u16, u16)>,
    /// The message's version, when byte-order bit 6 is set before version 3
    /// defines it. The bit is ignored, and the order is bit 0's.
    pub stray_bit_6: Option<u8>,
}

/// [`decode`] or, with `repair`, [`decode_repairing`].
fn decode_with(body: &[u8], repair: bool) -> Result<(Datatype, FloatRepairs), FieldglassError> {
    // class-and-version (1) + class bit field (3) + size (4) = 8-byte fixed head.
    if body.len() < 8 {
        return Err(FieldglassError::Parse("datatype message too small".into()));
    }
    let class = class_of(body)?;
    let bit_field = read_uint_le(body, 1, 3)? as u32;
    let size = read_uint_le(body, 4, 4)? as u32;

    match class {
        CLASS_FIXED_POINT => {
            let byte_order = numeric_byte_order(bit_field);
            let signed = bit_field & 0x08 != 0; // bit 3
            // Damage first: an element too small for its bits is malformed
            // whatever its width, where a width with no `NcType` is a valid
            // type this build does not read (#2399).
            let (bit_offset, bit_precision) = fixed_point_bits(body, size)?;
            let nc_type = fixed_point_nc_type(size, signed)?;
            let datatype = Datatype {
                class: DatatypeClass::FixedPoint,
                size,
                signed,
                byte_order: Some(byte_order),
                nc_type,
                bit_offset,
                bit_precision,
                variable_length: false,
                first_element_only: false,
            };
            Ok((datatype, FloatRepairs::default()))
        }
        CLASS_FLOATING_POINT => {
            let byte_order = numeric_byte_order(bit_field);
            // Damage first, as for a fixed-point type (#2399).
            check_float_fields(body, bit_field, size)?;
            let nc_type = match size {
                // IEEE half precision, NumPy's `f2` (#2064).
                2 => NcType::Float16,
                4 => NcType::Float,
                8 => NcType::Double,
                other => {
                    return Err(FieldglassError::UnsupportedSection(format!(
                        "HDF5 floating-point datatype of {counted_a}",
                        counted_a = counted(other, "byte")
                    )));
                }
            };
            let repairs = check_ieee_layout(body, bit_field, size, repair)?;
            let datatype = Datatype {
                class: DatatypeClass::FloatingPoint,
                size,
                signed: false,
                byte_order: Some(byte_order),
                nc_type,
                bit_offset: 0,
                // `size` is 2, 4 or 8 here, so this cannot truncate.
                bit_precision: (size * 8) as u16,
                variable_length: false,
                first_element_only: false,
            };
            Ok((datatype, repairs))
        }
        CLASS_STRING => Ok((
            Datatype {
                class: DatatypeClass::FixedLengthString,
                size,
                signed: false,
                byte_order: None,
                nc_type: NcType::Char,
                bit_offset: 0,
                bit_precision: 0,
                variable_length: false,
                first_element_only: false,
            },
            FloatRepairs::default(),
        )),
        // The format specification (version 4.0, HDF5 2.0, which added the
        // complex class 11) defines classes 0 to 11 in a four-bit field. One
        // of those this reader does not decode is a valid type it leaves
        // alone; 12 to 15 name no datatype in the edition this build knows,
        // so the message is damaged (#1061).
        other @ 0..=11 => Err(unsupported_class(other)),
        other => Err(FieldglassError::Parse(format!(
            "HDF5 datatype class {other} is reserved: the format specification \
             (version 4.0) defines classes 0 to 11"
        ))),
    }
}

/// The fixed-point properties: a 2-byte bit offset then a 2-byte bit precision,
/// right after the 8-byte head. The value occupies bits `offset ..
/// offset + precision` of the element, so both must fit inside it and the
/// precision cannot be zero; a message that says otherwise is malformed, and
/// libhdf5 rejects the same cases when it reads one ("integer offset out of
/// bounds", "precision is zero", "integer offset+precision out of bounds";
/// an element of no bytes is "invalid datatype size").
///
/// This is the line between damage and a valid width this build does not
/// read (#2399): it is checked before the size is mapped to an `NcType`, so
/// a 3-byte element holding 16 bits is declined, and one holding 32 bits, or
/// a zero-byte element, is damage. libhdf5 also refuses a numeric type whose
/// unused bits are more than half the element ("unusually large # of unused
/// bits"), but that is a relaxable integrity heuristic of the library
/// (`H5Pset_relax_file_integrity_checks`), not a rule of the format, so it
/// is not one here (NOTICE.md).
///
/// Reference: HDF5 file format specification version 4.0, IV.A.3.d "The
/// Datatype Message", "Fixed-Point Property Descriptions": the bit offset is
/// "the number of bits 'to the right of' the value", and the precision with
/// the element's size and the offset "specifies the number of bits 'to the
/// left of' the value", so the value lies inside the element.
fn fixed_point_bits(body: &[u8], size: u32) -> Result<(u16, u16), FieldglassError> {
    if body.len() < 12 {
        return Err(FieldglassError::Parse(
            "fixed-point datatype message has no bit offset or precision".into(),
        ));
    }
    let offset = read_uint_le(body, 8, 2)? as u16;
    let precision = read_uint_le(body, 10, 2)? as u16;
    let width = u64::from(size) * 8;
    if precision == 0 || u64::from(offset) + u64::from(precision) > width {
        return Err(FieldglassError::Parse(format!(
            "fixed-point datatype: {} at offset {offset} {} not fit a {width}-bit element",
            counted(precision, "bit"),
            if precision == 1 { "does" } else { "do" }
        )));
    }
    Ok((offset, precision))
}

/// Refuse, as damage, a floating-point message whose fields break the
/// format's own rules (#2399). This is the line between a float that is
/// malformed and one that is valid but not read: whatever passes here and is
/// not IEEE binary16/32/64 is declined by [`check_ieee_layout`] instead.
///
/// HDF5 file format specification 4.0, IV.A.3.d "The Datatype Message",
/// "Floating-Point Bit Field Description" and "Floating-Point Property
/// Description":
///
/// - Mantissa normalization (bits 4-5) value 3 is "Reserved".
/// - Byte order bits 6 and 0 as `1 0` is "Reserved". Bit 6 is a byte-order
///   bit from version 3 ("Used when a VAX byte-ordered type needs to be
///   encoded"); before that libhdf5 ignores it, so an older message with it
///   set is not refused: [`decode_repairing`] ignores the bit too, and says
///   so, and [`decode`] declines the type.
/// - The sign location, exponent location and mantissa location are each "the
///   bit position" of a field in the element, numbered from its least
///   significant bit, so each field lies inside the element's `size * 8`
///   bits.
/// - An exponent or mantissa of no bits. The format sets no lower bound on
///   either size; where it is silent this follows libhdf5, which refuses
///   both ("exponent size can't be zero", "mantissa size can't be zero").
/// - The padding description names the sign bit, exponent and mantissa as
///   separate fields with bits "between" them, so no two overlap.
///
/// libhdf5 2.0.0 refuses every one of these when it decodes the message
/// (`H5O__dtype_decode_helper`), and h5py 3.16.0 then refuses the dataset.
///
/// Two of the format's statements are not checked here. The bit offset and
/// precision place the value "within the datatype", but a float whose
/// offset or precision runs past its element is not damage: the sign,
/// exponent and mantissa locations checked above still place the value
/// unambiguously, and libhdf5 reads it to the right values.
/// [`decode_repairing`] reads such a float through those locations and says
/// so, and [`decode`] declines it as non-IEEE (#2413). Nor are the bits the
/// format reserves as zero (7, 16-23) checked, as libhdf5 does not check them (NOTICE.md, ADR-0016).
fn check_float_fields(body: &[u8], bit_field: u32, size: u32) -> Result<(), FieldglassError> {
    if body.len() < 20 {
        return Err(FieldglassError::Parse(
            "floating-point datatype message has no layout properties".into(),
        ));
    }
    let damaged = |what: String| FieldglassError::Parse(format!("floating-point datatype: {what}"));
    let version = body[0] >> 4;
    if (bit_field >> 4) & 0x03 == 3 {
        return Err(damaged("mantissa normalization 3 is reserved".into()));
    }
    if version >= 3 && bit_field & 0x40 != 0 && bit_field & 0x01 == 0 {
        return Err(damaged(
            "byte-order bit 6 is set without bit 0, a combination the format reserves".into(),
        ));
    }
    let width = u64::from(size) * 8;
    let sign = u64::from((bit_field >> 8) & 0xff);
    if sign >= width {
        return Err(damaged(format!(
            "the sign bit at {sign} is outside a {width}-bit element"
        )));
    }
    // (name, location, size) of the exponent and of the mantissa; a field's
    // bits are `location ..= last`.
    let mut fields = [
        ("exponent", body[12], body[13]),
        ("mantissa", body[14], body[15]),
    ]
    .into_iter()
    .map(|(name, at, bits)| {
        let (at, bits) = (u64::from(at), u64::from(bits));
        if bits == 0 {
            return Err(damaged(format!("the {name} has no bits")));
        }
        if at + bits > width {
            let article = if name == "exponent" { "an" } else { "a" };
            return Err(damaged(format!(
                "{article} {name} of {bits} bits at bit {at} does not fit a {width}-bit element"
            )));
        }
        Ok((name, at, at + bits - 1))
    });
    let exponent = fields.next().expect("two fields")?;
    let mantissa = fields.next().expect("two fields")?;
    for (name, first, last) in [exponent, mantissa] {
        if (first..=last).contains(&sign) {
            return Err(damaged(format!(
                "the sign bit at {sign} is inside the {name} (bits {first} to {last})"
            )));
        }
    }
    if exponent.1 <= mantissa.2 && mantissa.1 <= exponent.2 {
        return Err(damaged(format!(
            "the exponent (bits {} to {}) and the mantissa (bits {} to {}) overlap",
            exponent.1, exponent.2, mantissa.1, mantissa.2
        )));
    }
    Ok(())
}

/// Refuse a floating-point layout other than IEEE 754 binary16 / binary32 /
/// binary64.
///
/// The message spells out the whole layout: byte order (bit 0, with bit 6 for
/// VAX order from version 3), mantissa normalization (bits 4-5) and sign position (bits 8-15)
/// in the bit field, then as properties the bit offset, bit precision,
/// exponent location and size, mantissa location and size, and exponent bias.
/// An element is read as an IEEE `f32` / `f64` bit pattern, which is right only
/// when every one of those matches IEEE. A type that differs in any of them (a
/// 24-bit float in a 32-bit container, another bias, VAX order) holds a number
/// this build would misread, so it is reported as not implemented instead. The
/// padding flags (bits 1-3) do not matter here: an IEEE layout fills its
/// container and has no internal gap.
///
/// With `repair`, the two faults [`decode_repairing`] reads past are set
/// aside before the comparison, and returned: a bit offset and precision
/// that run past the element are taken as offset 0 and the element's
/// width, and bit 6 before version 3 is ignored. A layout still not IEEE is
/// declined in the words of the message as written, as without `repair`.
///
/// Reference: HDF5 file format specification version 4.0, IV.A.3.d,
/// "Floating-Point Bit Field Description" and "Floating-Point Property
/// Description".
fn check_ieee_layout(
    body: &[u8],
    bit_field: u32,
    size: u32,
    repair: bool,
) -> Result<FloatRepairs, FieldglassError> {
    if body.len() < 20 {
        return Err(FieldglassError::Parse(
            "floating-point datatype message has no layout properties".into(),
        ));
    }
    let (sign, e_loc, e_size, m_size, bias) = match size {
        2 => (15, 10, 5, 10, 15),
        4 => (31, 23, 8, 23, 127),
        _ => (63, 52, 11, 52, 1023),
    };
    // Bits 6 and 0 together are VAX order from datatype message version 3;
    // bit 6 without bit 0 there is refused as damage before this. Before
    // version 3 bit 6 is not a byte-order bit, and libhdf5 ignores it; one
    // set there is declined, deliberately conservative, as a stray bit.
    let bit_6 = bit_field & 0x40 != 0;
    let version = body[0] >> 4;
    let defines_vax = version >= 3;
    let found = FloatLayout {
        vax_order: bit_6 && defines_vax,
        stray_bit_6: bit_6 && !defines_vax,
        normalization: (bit_field >> 4) & 0x03,
        sign: (bit_field >> 8) & 0xff,
        offset: read_uint_le(body, 8, 2)? as u32,
        precision: read_uint_le(body, 10, 2)? as u32,
        e_loc: u32::from(body[12]),
        e_size: u32::from(body[13]),
        m_loc: u32::from(body[14]),
        m_size: u32::from(body[15]),
        bias: read_uint_le(body, 16, 4)? as u32,
    };
    let ieee = FloatLayout {
        vax_order: false,
        stray_bit_6: false,
        normalization: 2, // implied leading 1
        sign,
        offset: 0,
        precision: size * 8,
        e_loc,
        e_size,
        m_loc: 0,
        m_size,
        bias,
    };
    // The bit offset and precision together, wider than either field, so a
    // crafted 65535 + 65535 cannot wrap.
    let width = size * 8;
    let bits_past = found.offset + found.precision > width;
    let mut repairs = FloatRepairs::default();
    let mut read = found.clone();
    if repair && bits_past {
        repairs.bits_past = Some((found.offset as u16, found.precision as u16));
        read.offset = 0;
        read.precision = width;
    }
    if repair && found.stray_bit_6 {
        repairs.stray_bit_6 = Some(version);
        read.stray_bit_6 = false;
    }
    if read == ieee {
        Ok(repairs)
    } else {
        Err(FieldglassError::UnsupportedSection(format!(
            "HDF5 floating-point datatype with a non-IEEE layout: {}",
            found.in_words(&ieee, size * 8)
        )))
    }
}

impl FloatLayout {
    /// This layout in words, beside the IEEE one it is not, for a refusal a
    /// user reads (#1855). What the float is comes first, since a page may
    /// show only the start: `"a float of 20 bits in a 32-bit element, with
    /// an exponent of 6 bits, a mantissa of 13 bits and exponent bias 31"`,
    /// not the struct's debug form.
    fn in_words(&self, ieee: &Self, bits: u32) -> String {
        let mut text = if self.precision == bits {
            format!("a {bits}-bit float")
        } else {
            format!(
                "a float of {} in a {bits}-bit element",
                counted(self.precision, "bit")
            )
        };
        if (self.e_size, self.m_size, self.bias) != (ieee.e_size, ieee.m_size, ieee.bias) {
            text.push_str(&format!(
                ", with an exponent of {}, a mantissa of {} and exponent bias {}",
                counted(self.e_size, "bit"),
                counted(self.m_size, "bit"),
                self.bias
            ));
        } else if (self.sign, self.offset, self.e_loc, self.m_loc)
            != (ieee.sign, ieee.offset, ieee.e_loc, ieee.m_loc)
        {
            text.push_str(", with its sign, exponent and mantissa in other places");
        }
        // IEEE's is 2, and the reserved 3 is refused as damage before a
        // layout is compared, so only 0 and 1 reach here.
        if self.normalization != ieee.normalization {
            text.push_str(if self.normalization == 0 {
                ", with an unnormalized mantissa"
            } else {
                ", with the mantissa's leading bit stored"
            });
        }
        if self.vax_order {
            text.push_str(", in VAX byte order");
        }
        if self.stray_bit_6 {
            text.push_str(", with bit 6 of its byte order set before version 3 defined it");
        }
        text
    }
}

/// The parts of a floating-point datatype message that decide how its bits
/// are read, gathered so a non-IEEE one can be compared and reported by what
/// differs.
#[derive(Debug, Clone, PartialEq, Eq)]
struct FloatLayout {
    vax_order: bool,
    stray_bit_6: bool,
    normalization: u32,
    sign: u32,
    offset: u32,
    precision: u32,
    e_loc: u32,
    e_size: u32,
    m_loc: u32,
    m_size: u32,
    bias: u32,
}

/// The spelling of an HDF5 datatype class code, for an error a user reads.
/// The three [`decode`] handles are named too, so this reads as the class
/// table from the format specification rather than as a list of failures.
///
/// Reference: HDF5 file format specification version 4.0, "Datatype
/// Message", Table: Datatype class (11, complex, is new in HDF5 2.0).
fn class_name(class: u8) -> &'static str {
    match class {
        CLASS_FIXED_POINT => "fixed-point",
        CLASS_FLOATING_POINT => "floating-point",
        2 => "time",
        CLASS_STRING => "string",
        4 => "bit field",
        5 => "opaque",
        6 => "compound",
        CLASS_REFERENCE => "reference",
        8 => "enumeration",
        CLASS_VARIABLE_LENGTH => "variable-length",
        10 => "array",
        11 => "complex",
        _ => "reserved",
    }
}

/// A datatype class outside the decoded subset. [`FieldglassError::UnsupportedSection`],
/// not [`FieldglassError::Parse`]: the message parsed fine and says something
/// this build does not implement, and the two are acted on differently — the
/// dimension-scale layer skips a dataset it cannot describe and reports it
/// (#550), where it reports a `Parse` as damage to that dataset (#2331).
fn unsupported_class(class: u8) -> FieldglassError {
    FieldglassError::UnsupportedSection(format!(
        "HDF5 datatype class {class} ({})",
        class_name(class)
    ))
}

/// Whether netCDF-C reads a dataset of the datatype `body` as a variable
/// (#2491), `committed` holding the datatype message of each committed
/// (named) datatype in the file.
///
/// netCDF-C 4.9.3 (`libhdf5/hdf5open.c`, `get_type_info2` and `read_type`)
/// reads a dataset of the fixed-point, floating-point, string, opaque,
/// compound, enumeration or variable-length class, and skips one of any
/// other class, such as a reference, an array, a bit field or a complex
/// number, as if it were not in the file. The parts of a compound, enum,
/// vlen or array are resolved through `get_netcdf_type`, which takes an
/// atomic type (a number or a string, fixed or variable-length) or a type
/// netCDF-C has already read, a committed datatype in practice. So a
/// compound member, a vlen base or an array member's base that is itself a
/// compound, enum, vlen sequence or opaque is read only when it equals a
/// committed datatype of the file, compared here in the form
/// [`committed_type`] gives, and one of any other class (a reference, a bit
/// field, a time) is never read. An array is read only as a compound member.
///
/// A datatype that does not parse, or nests past 32 levels, is `false`, as
/// is one in a newer version.
///
/// Checked against netCDF-C 4.9.3 (`tests/fixtures/NOTICE.md`). It lists a
/// dataset of each class above, a 24-bit integer and a non-IEEE float among
/// them, a vlen of a compound netCDF-C committed, and a compound with a
/// member of a vlen it committed. It skips a
/// reference, an array, a bit field, a vlen of references, and, made by
/// h5py with no committed type, a vlen of a compound, a compound with a
/// compound, an enum or a vlen member, and a vlen of an enum. It refuses a
/// whole file with a dataset of the time class. One registration rule is
/// not followed: netCDF-C reads a file's committed datatypes in order, so
/// one whose member is a committed datatype it has not read yet is skipped;
/// here every committed datatype counts.
pub(crate) fn netcdf_c_reads(body: &[u8], committed: &HashSet<Vec<u8>>) -> bool {
    read_by_netcdf_c(body, Some(committed), 0, Place::Dataset, &mut Vec::new()).is_some()
}

/// The native form of the datatype message at the start of `body`, for the
/// `committed` set [`netcdf_c_reads`] compares against, or `None` for one of
/// a class netCDF-C never reads, or that does not parse.
///
/// netCDF-C 4.9.3 (`nc4_rec_find_hdf_type`, `libhdf5/hdf5internal.c`) finds
/// a type among those it has read with `H5Tequal` on the native type of
/// each (`H5Tget_native_type`), and `read_type` takes a compound's members
/// and a vlen's base from the native type too. So two types that convert to
/// the same native type are one, and this form is what that conversion
/// keeps:
///
/// - a fixed-point type: its sign, and the native size its precision maps
///   to (1, 2, 4 or 8 bytes); a floating-point type: the native size its
///   size maps to (2, 4, 8 or more). Byte order and padding go. The sizes
///   are those of the oracle's machine, x86_64 with 64-bit `long` and a
///   16-byte `long double`, and its libhdf5 1.14.6, built with `_Float16`,
///   so that a float of 2 bytes or fewer is native half precision;
/// - a string: its padding, character set and size; an opaque: its size and
///   tag;
/// - a compound: each member's name and form, in index order. Its member
///   offsets and its size go, as the native compound lays the members out
///   again in that order. A version 1 member with an array shape is the
///   array of that shape;
/// - an enum: its base's form, and each member's name and value, the value
///   as a number, sorted by name as `H5T_cmp` sorts them;
/// - a vlen: whether it is a sequence or a string, and its base's form; an
///   array: its sizes and its base's form.
///
/// The message version goes with all of it: libhdf5 writes a committed
/// compound in version 3 and the same compound inside a vlen in version 1.
pub(crate) fn committed_type(body: &[u8]) -> Option<Vec<u8>> {
    let mut form = Vec::new();
    read_by_netcdf_c(body, None, 0, Place::Dataset, &mut form)?;
    Some(form)
}

/// Where a datatype sits, for [`read_by_netcdf_c`].
#[derive(Clone, Copy, PartialEq, Eq)]
enum Place {
    /// A dataset's own type, or a committed one.
    Dataset,
    /// A compound's member, which may also be an array.
    Member,
    /// Any other part: a vlen, enum or array base.
    Base,
}

/// The native size of a fixed-point type of `precision` bits, as
/// `H5Tget_native_type` picks it (`H5T__get_native_integer`): the smallest
/// of `char`, `short`, `int` and `long long` that holds it, and `long long`
/// for one wider than all of them.
fn native_integer_size(precision: u64) -> u8 {
    [1u8, 2, 4]
        .into_iter()
        .find(|&n| precision <= 8 * u64::from(n))
        .unwrap_or(8)
}

/// The length of the datatype message at the start of `body`, when netCDF-C
/// reads it ([`netcdf_c_reads`]) at `place`, `depth` how deep it is nested.
/// Its native form ([`committed_type`]) is added to `form`. With no
/// `committed` set, a user-defined part is not looked up.
fn read_by_netcdf_c(
    body: &[u8],
    committed: Option<&HashSet<Vec<u8>>>,
    depth: u8,
    place: Place,
    form: &mut Vec<u8>,
) -> Option<usize> {
    const NESTING: u8 = 32;
    if depth > NESTING {
        return None;
    }
    let class = class_of(body).ok()?;
    let version = body[0] >> 4;
    let bits = read_uint_le(body, 1, 3).ok()?;
    let size = read_uint_le(body, 4, 4).ok()?;
    // Past the 8-byte head, from `at`, each part's properties.
    let at = 8usize;
    // A name the format ends with a NUL, padded to 8 bytes before
    // version 3: the name, and its length with both.
    let name = |from: usize| -> Option<(&[u8], usize)> {
        let text = body.get(from..)?;
        let end = text.iter().position(|&b| b == 0)?;
        let len = if version < 3 {
            (end + 1).next_multiple_of(8)
        } else {
            end + 1
        };
        Some((&text[..end], len))
    };
    let named = |this: &mut Vec<u8>, text: &[u8]| {
        this.extend_from_slice(text);
        this.push(0);
    };
    let user = matches!(class, 5 | 6 | 8) || (class == CLASS_VARIABLE_LENGTH && bits & 0x0f == 0);
    let mut this = vec![class];
    let len = match class {
        CLASS_FIXED_POINT => {
            let precision = read_uint_le(body, at + 2, 2).ok()?;
            this.push(u8::from(bits & 0x08 != 0));
            this.push(native_integer_size(precision));
            at + 4
        }
        CLASS_FLOATING_POINT => {
            body.get(at..at + 12)?;
            this.push(match size {
                0..=2 => 2,
                3..=4 => 4,
                5..=8 => 8,
                _ => 16,
            });
            at + 12
        }
        CLASS_STRING => {
            this.push((bits & 0xff) as u8);
            this.extend_from_slice(&size.to_le_bytes()[..4]);
            at
        }
        5 => {
            // The tag, padded to its length in the bit field.
            let end = at + (bits & 0xff) as usize;
            let tag = body.get(at..end)?;
            let text = tag.iter().position(|&b| b == 0).unwrap_or(tag.len());
            this.extend_from_slice(&size.to_le_bytes()[..4]);
            named(&mut this, &tag[..text]);
            end
        }
        6 => {
            // The bytes a member's offset takes in version 3: as many as
            // the compound's size needs.
            let offset_len = if version < 3 {
                4
            } else {
                (1..4).find(|&n| size < 1 << (8 * n)).unwrap_or(4)
            };
            let count = bits & 0xffff;
            this.extend_from_slice(&count.to_le_bytes()[..2]);
            let mut next = at;
            for _ in 0..count {
                let (member, len) = name(next)?;
                named(&mut this, member);
                next += len + offset_len;
                // Version 1 gives each member an array shape of its own, a
                // rank and four sizes; a rank of 0 is a member of its type.
                if version == 1 {
                    let rank = *body.get(next)?;
                    if rank > 4 {
                        return None;
                    }
                    if rank > 0 {
                        let sizes = next + 12;
                        this.push(10);
                        this.push(rank);
                        this.extend_from_slice(body.get(sizes..sizes + 4 * usize::from(rank))?);
                    }
                    next += 28;
                }
                let member = body.get(next..)?;
                next += read_by_netcdf_c(member, committed, depth + 1, Place::Member, &mut this)?;
            }
            next
        }
        8 => {
            let base = body.get(at..)?;
            let base_len = read_by_netcdf_c(base, committed, depth + 1, Place::Base, &mut this)?;
            if class_of(base).ok()? != CLASS_FIXED_POINT {
                return None;
            }
            let value = read_uint_le(base, 4, 4).ok()? as usize;
            let big_endian = base[1] & 0x01 != 0;
            let signed = base[1] & 0x08 != 0;
            // The value's bits: `precision` of them, from `offset`.
            let offset = read_uint_le(base, 8, 2).ok()? as u32;
            let precision = read_uint_le(base, 10, 2).ok()? as u32;
            if !(1..=8).contains(&value) || precision == 0 || offset + precision > 8 * value as u32
            {
                return None;
            }
            let count = (bits & 0xffff) as usize;
            let mut names = Vec::new();
            let mut next = at + base_len;
            for _ in 0..count {
                let (member, len) = name(next)?;
                names.push(member);
                next += len;
            }
            let values = body.get(next..next.checked_add(count.checked_mul(value)?)?)?;
            // Each value as the number it is, in the native order: its
            // bits, sign-extended from the top one when it is signed.
            let number = |raw: &[u8]| {
                let mut n = raw.iter().rev().fold(0u64, |n, &b| (n << 8) | u64::from(b));
                if big_endian {
                    n = raw.iter().fold(0u64, |n, &b| (n << 8) | u64::from(b));
                }
                n >>= offset;
                let shift = 64 - precision;
                n = (n << shift) >> shift;
                if signed && shift > 0 {
                    n = (((n << shift) as i64) >> shift) as u64;
                }
                n
            };
            let mut members: Vec<(&[u8], u64)> = names
                .into_iter()
                .zip(values.chunks(value).map(number))
                .collect();
            members.sort();
            this.extend_from_slice(&(count as u16).to_le_bytes());
            for (member, value) in members {
                named(&mut this, member);
                this.extend_from_slice(&value.to_le_bytes());
            }
            next + values.len()
        }
        CLASS_VARIABLE_LENGTH => {
            // Whether a sequence or a string, and a string's padding and
            // character set.
            this.push((bits & 0xff) as u8);
            let base = body.get(at..)?;
            at + read_by_netcdf_c(base, committed, depth + 1, Place::Base, &mut this)?
        }
        10 if place == Place::Member => {
            let rank = *body.get(at)?;
            let sizes_at = if version < 3 { at + 4 } else { at + 1 };
            let dims = 4 * usize::from(rank);
            this.push(rank);
            this.extend_from_slice(body.get(sizes_at..sizes_at + dims)?);
            let next = sizes_at + if version < 3 { 2 * dims } else { dims };
            let base = body.get(next..)?;
            next + read_by_netcdf_c(base, committed, depth + 1, Place::Base, &mut this)?
        }
        _ => return None,
    };
    // A part of a user-defined type is read only as a type netCDF-C knows.
    if user && place != Place::Dataset && committed.is_some_and(|known| !known.contains(&this)) {
        return None;
    }
    form.extend_from_slice(&this);
    Some(len)
}

/// Why [`decode`] declines this datatype message body, as a code, or `None`
/// when it does not decline it as unimplemented (#1129).
///
/// A variable-length string is text, the `NC_STRING` netCDF-4 writes. Any other
/// type is named the way the refusal names it: a class (`"compound"`), or a
/// width or layout of a class this reader does decode in other widths.
pub(crate) fn unsupported_cause(body: &[u8]) -> Option<LeftOutCause> {
    if !matches!(decode(body), Err(FieldglassError::UnsupportedSection(_))) {
        return None;
    }
    // A datatype version this build does not know says nothing of the type:
    // `class_of` refuses it, so no dtype is named (the cause is
    // `LeftOutCause::Unsupported`).
    let class = class_of(body).ok()?;
    let bits = read_uint_le(body, 4, 4).ok()?.saturating_mul(8);
    let dtype = match class {
        CLASS_FLOATING_POINT if matches!(bits, 16 | 32 | 64) => {
            "non-IEEE floating-point".to_string()
        }
        CLASS_FLOATING_POINT => format!("{bits}-bit floating-point"),
        CLASS_FIXED_POINT => format!("{bits}-bit fixed-point"),
        CLASS_VARIABLE_LENGTH if decode_vlen(body).is_ok_and(|v| !v.is_sequence) => {
            return Some(LeftOutCause::Text);
        }
        other => class_name(other).to_string(),
    };
    Some(LeftOutCause::unsupported_dtype(dtype))
}

impl Datatype {
    /// The number of bytes one element is read from: the width of `nc_type`,
    /// or `None` for text.
    ///
    /// It is `nc_type` that decides how many bytes to take: [`Self::size`] is
    /// not consulted. `decode` derives `nc_type` from `size`, so the two agree
    /// for any datatype the parser produces — but a length check against
    /// `size` would not have bounded a read sized by `nc_type` if they ever
    /// came apart.
    fn read_width(&self) -> Option<usize> {
        Some(match self.nc_type {
            NcType::Char => return None,
            NcType::Byte | NcType::UByte => 1,
            NcType::Short | NcType::UShort | NcType::Float16 => 2,
            NcType::Int | NcType::UInt | NcType::Float => 4,
            NcType::Double | NcType::Int64 | NcType::UInt64 => 8,
        })
    }

    /// The value bits of the first element of `bytes`, widened to 64 bits.
    /// This is the one place an HDF5 numeric element is read, so every caller
    /// (dataset values, the fill value, attribute values) gets the same answer.
    ///
    /// The element is assembled in its byte order. For a fixed-point type the
    /// value is then the [`Self::bit_precision`] bits starting
    /// [`Self::bit_offset`] bits up: shifted down, masked (which drops the
    /// padding on both sides whether the padding flags say it holds zeros or
    /// ones), and, when signed, sign-extended from the precision's top bit.
    /// The result is the value as a two's-complement `i64` (signed) or a `u64`
    /// (unsigned). For a floating-point type it is the IEEE bit pattern,
    /// unchanged; [`decode`] refuses any float layout for which that is wrong.
    ///
    /// `None` for the string class, when `bytes` is shorter than an element,
    /// or for a fixed-point struct whose offset and precision do not describe
    /// bits inside a 64-bit value (the parser never produces one).
    ///
    /// Reference: HDF5 file format specification version 4.0, IV.A.3.d,
    /// "Fixed-Point Bit Field Description" (byte order, padding, signed) and
    /// "Fixed-Point Property Description" (bit offset, bit precision).
    pub(crate) fn element_bits(&self, bytes: &[u8]) -> Option<u64> {
        let width = self.read_width()?;
        let src = bytes.get(..width)?;
        let mut buf = [0u8; 8];
        let raw = if self.byte_order == Some(ByteOrder::BigEndian) {
            buf[8 - width..].copy_from_slice(src);
            u64::from_be_bytes(buf)
        } else {
            buf[..width].copy_from_slice(src);
            u64::from_le_bytes(buf)
        };
        if self.class != DatatypeClass::FixedPoint {
            return Some(raw);
        }
        let precision = u32::from(self.bit_precision);
        if precision == 0 {
            return None;
        }
        let shifted = raw.checked_shr(u32::from(self.bit_offset))?;
        if precision >= 64 {
            return Some(shifted);
        }
        let mask = (1u64 << precision) - 1;
        let value = shifted & mask;
        let negative = self.signed && (value >> (precision - 1)) & 1 == 1;
        Some(if negative { value | !mask } else { value })
    }

    /// Whether this is a fixed-point type whose value does not fill its
    /// container: a non-zero bit offset, or a precision short of `size` bytes.
    /// Only then does [`Self::element_bits`] do more than a plain read.
    pub(crate) fn is_packed(&self) -> bool {
        self.class == DatatypeClass::FixedPoint
            && (self.bit_offset != 0 || u64::from(self.bit_precision) != u64::from(self.size) * 8)
    }

    #[cfg(test)]
    /// Decode the first element from `bytes` into `f64`, honoring the byte
    /// order and a fixed-point type's bit offset and precision. Integer types
    /// widen (`i64` / `u64` may lose precision past 2^53, as elsewhere in the
    /// `f64` value pipeline). Returns `None` for the string class or when
    /// `bytes` is too short — a string holds text, not a number.
    ///
    /// A packed fixed-point type goes through [`Self::element_bits`]. Every
    /// other type (floats, and integers that fill their container, which is
    /// nearly every real file) takes a plain typed read instead: this runs once
    /// per element of a variable, and for those types the two agree bit for
    /// bit (`full_width_fast_path_agrees_with_element_bits` pins that). The
    /// dataset decode in this crate makes that choice once per variable
    /// (crate-private `is_packed`) and calls the matching reader directly.
    pub(crate) fn read_element_f64(&self, bytes: &[u8]) -> Option<f64> {
        if self.is_packed() {
            self.read_packed_f64(bytes)
        } else {
            self.read_full_width_f64(bytes)
        }
    }

    /// [`Self::read_element_f64`] for a packed fixed-point type: the value
    /// [`Self::element_bits`] extracts, as a signed or unsigned integer.
    pub(crate) fn read_packed_f64(&self, bytes: &[u8]) -> Option<f64> {
        let bits = self.element_bits(bytes)?;
        Some(if self.signed {
            bits as i64 as f64
        } else {
            bits as f64
        })
    }

    /// [`Self::read_element_f64`] for every type that is not packed: a plain
    /// typed read of the container in its byte order.
    pub(crate) fn read_full_width_f64(&self, bytes: &[u8]) -> Option<f64> {
        let big_endian = self.byte_order == Some(ByteOrder::BigEndian);
        macro_rules! read {
            ($ty:ty) => {{
                let buf = *bytes.first_chunk()?;
                if big_endian {
                    <$ty>::from_be_bytes(buf)
                } else {
                    <$ty>::from_le_bytes(buf)
                }
            }};
        }
        Some(match self.nc_type {
            NcType::Byte => (*bytes.first()? as i8) as f64,
            NcType::UByte => *bytes.first()? as f64,
            NcType::Char => return None,
            NcType::Short => read!(i16) as f64,
            NcType::UShort => read!(u16) as f64,
            NcType::Int => read!(i32) as f64,
            NcType::UInt => read!(u32) as f64,
            NcType::Float => read!(f32) as f64,
            NcType::Double => read!(f64),
            NcType::Int64 => read!(i64) as f64,
            NcType::UInt64 => read!(u64) as f64,
            NcType::Float16 => half_to_f64(read!(u16)),
        })
    }

    /// Rewrite `raw`, a run of elements as this datatype stores them, as
    /// big-endian elements of `nc_type`'s width that hold just the value: the
    /// form the classic decoders read. Each element goes through
    /// [`Self::element_bits`], so a fixed-point value is shifted, masked and
    /// sign-extended to fill its container. `None` for the string class or
    /// when `raw` ends in a partial element.
    pub(crate) fn to_classic_bytes(&self, raw: &[u8]) -> Option<Vec<u8>> {
        let width = self.read_width()?;
        if !raw.len().is_multiple_of(width) {
            return None;
        }
        let mut out = Vec::with_capacity(raw.len());
        for element in raw.chunks_exact(width) {
            let bits = self.element_bits(element)?;
            out.extend_from_slice(&bits.to_be_bytes()[8 - width..]);
        }
        Some(out)
    }
}

/// Bit 0 of a numeric class bit field selects byte order: 0 = little, 1 = big.
fn numeric_byte_order(bit_field: u32) -> ByteOrder {
    if bit_field & 0x01 != 0 {
        ByteOrder::BigEndian
    } else {
        ByteOrder::LittleEndian
    }
}

/// Map a fixed-point integer to the classic `NcType` by size and signedness.
fn fixed_point_nc_type(size: u32, signed: bool) -> Result<NcType, FieldglassError> {
    Ok(match (size, signed) {
        (1, true) => NcType::Byte,
        (1, false) => NcType::UByte,
        (2, true) => NcType::Short,
        (2, false) => NcType::UShort,
        (4, true) => NcType::Int,
        (4, false) => NcType::UInt,
        (8, true) => NcType::Int64,
        (8, false) => NcType::UInt64,
        (other, _) => {
            return Err(FieldglassError::UnsupportedSection(format!(
                "HDF5 fixed-point datatype of {other} bytes"
            )));
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every way into a datatype message refuses a version the same way
    /// (#1061): 0 is damage, and above 5 may be a newer edition. The four
    /// entry points share `class_of`'s check.
    #[test]
    fn every_datatype_entry_point_checks_the_version() {
        let with = |version: u8, class: u8| {
            let mut v = vec![(version << 4) | class, 0, 0, 0, 8, 0, 0, 0];
            v.extend_from_slice(&[0u8; 8]);
            v
        };
        for (class, name) in [
            (CLASS_REFERENCE, "reference"),
            (CLASS_VARIABLE_LENGTH, "vlen"),
        ] {
            for (version, damaged) in [(0u8, true), (6, false), (15, false)] {
                let body = with(version, class);
                let err = if class == CLASS_REFERENCE {
                    decode_reference(&body).unwrap_err()
                } else {
                    decode_vlen(&body).unwrap_err()
                };
                assert_eq!(
                    matches!(err, FieldglassError::Parse(_)),
                    damaged,
                    "{name} version {version}: {err:?}"
                );
            }
        }
        // A variable-length string of an unknown version is not taken for
        // text; `decode` then names the version.
        for version in [0u8, 6] {
            let mut body = with(version, CLASS_VARIABLE_LENGTH);
            body[1] = 0x01; // type 1: a string
            assert!(vlen_string_as_text(&body).is_none(), "version {version}");
            assert!(decode(&body).is_err(), "version {version}");
        }
        let mut body = with(1, CLASS_VARIABLE_LENGTH);
        body[1] = 0x01;
        assert!(vlen_string_as_text(&body).is_some());
    }

    /// Build a datatype message body: class+version, 3-byte bit field, size,
    /// then the properties libhdf5 writes for a full-width type of that class
    /// (offset 0, precision = the container; the IEEE layout for a float).
    fn datatype(class: u8, bit_field: u32, size: u32) -> Vec<u8> {
        let bit_field = match (class, size) {
            // A float's sign position and normalization live in the bit field.
            // One byte is an 8-bit float (E4M3), valid and not read.
            (CLASS_FLOATING_POINT, 1) => bit_field | (7 << 8) | 0x20,
            (CLASS_FLOATING_POINT, 2) => bit_field | (15 << 8) | 0x20,
            (CLASS_FLOATING_POINT, 4) => bit_field | (31 << 8) | 0x20,
            (CLASS_FLOATING_POINT, 8) => bit_field | (63 << 8) | 0x20,
            _ => bit_field,
        };
        let mut v = vec![(1 << 4) | class]; // version 1 in the high nibble
        v.extend_from_slice(&bit_field.to_le_bytes()[..3]);
        v.extend_from_slice(&size.to_le_bytes());
        let precision = (size * 8) as u16;
        match class {
            CLASS_FIXED_POINT => {
                v.extend_from_slice(&0u16.to_le_bytes());
                v.extend_from_slice(&precision.to_le_bytes());
            }
            CLASS_FLOATING_POINT => {
                let (e_loc, e_size, m_size, bias): (u8, u8, u8, u32) = match size {
                    1 => (3, 4, 3, 7),
                    2 => (10, 5, 10, 15),
                    4 => (23, 8, 23, 127),
                    _ => (52, 11, 52, 1023),
                };
                v.extend_from_slice(&0u16.to_le_bytes());
                v.extend_from_slice(&precision.to_le_bytes());
                v.extend_from_slice(&[e_loc, e_size, 0, m_size]);
                v.extend_from_slice(&bias.to_le_bytes());
            }
            _ => {}
        }
        v
    }

    /// A fixed-point message with an explicit bit offset and precision.
    fn fixed_point(bit_field: u32, size: u32, offset: u16, precision: u16) -> Vec<u8> {
        let mut v = datatype(CLASS_FIXED_POINT, bit_field, size);
        v[8..10].copy_from_slice(&offset.to_le_bytes());
        v[10..12].copy_from_slice(&precision.to_le_bytes());
        v
    }

    /// The motivating case (#795): a signed 16-bit value in a 32-bit
    /// little-endian container, zero-padded above, as libhdf5 writes -20.
    #[test]
    fn signed_precision_is_sign_extended_from_its_top_bit() {
        let dt = decode(&fixed_point(0x08, 4, 0, 16)).unwrap();
        assert_eq!((dt.bit_offset, dt.bit_precision), (0, 16));
        assert_eq!(dt.read_element_f64(&[0xec, 0xff, 0, 0]), Some(-20.0));
        assert_eq!(dt.read_element_f64(&[0xff, 0xff, 0, 0]), Some(-1.0));
        assert_eq!(dt.read_element_f64(&[0x2c, 0x01, 0, 0]), Some(300.0));
    }

    /// A non-zero offset shifts the value down; padding of ones on either side
    /// (the lo_pad / hi_pad flags, bits 1 and 2) is masked away.
    #[test]
    fn offset_and_padding_bits_are_dropped() {
        // 12 bits at offset 4, pad-with-ones below and above: -20 is
        // 0xfec << 4 with the low nibble and top 16 bits set.
        let dt = decode(&fixed_point(0x08 | 0x02 | 0x04, 4, 4, 12)).unwrap();
        assert_eq!(dt.read_element_f64(&[0xcf, 0xfe, 0xff, 0xff]), Some(-20.0));
        assert_eq!(dt.read_element_f64(&[0x5f, 0x00, 0xff, 0xff]), Some(5.0));
        // Unsigned: the same top bit is a magnitude, not a sign.
        let u = decode(&fixed_point(0x00, 4, 4, 12)).unwrap();
        assert_eq!(u.read_element_f64(&[0xc0, 0xfe, 0, 0]), Some(4076.0));
    }

    /// Byte order is applied before the shift: the bit offset counts from the
    /// value's least significant bit, wherever that byte sits.
    #[test]
    fn big_endian_offset_counts_from_the_least_significant_bit() {
        let dt = decode(&fixed_point(0x08 | 0x01, 4, 4, 12)).unwrap();
        assert_eq!(dt.read_element_f64(&[0, 0, 0xfe, 0xc0]), Some(-20.0));
    }

    /// The classic rewrite used for attribute values goes through the same
    /// extraction, so an attribute and a dataset of one type agree.
    #[test]
    fn classic_bytes_hold_the_extracted_value() {
        let dt = decode(&fixed_point(0x08, 4, 4, 12)).unwrap();
        let raw = [0xc0, 0xfe, 0, 0, 0x50, 0, 0, 0];
        assert_eq!(
            dt.to_classic_bytes(&raw).unwrap(),
            [(-20i32).to_be_bytes(), 5i32.to_be_bytes()].concat()
        );
        assert_eq!(dt.to_classic_bytes(&raw[..5]), None);
    }

    /// `read_element_f64` skips `element_bits` for every type that is not a
    /// packed integer. For each such type, in both byte orders, the two must
    /// give the same number, or the fast path is a second, different decoder.
    #[test]
    fn full_width_fast_path_agrees_with_element_bits() {
        let bytes: [u8; 8] = [0xec, 0xff, 0x7f, 0x80, 0x01, 0xfe, 0x3f, 0xc0];
        for order in [0x00, 0x01] {
            for (class, signed, size) in [
                (CLASS_FIXED_POINT, 0x08, 1),
                (CLASS_FIXED_POINT, 0x00, 1),
                (CLASS_FIXED_POINT, 0x08, 2),
                (CLASS_FIXED_POINT, 0x00, 2),
                (CLASS_FIXED_POINT, 0x08, 4),
                (CLASS_FIXED_POINT, 0x00, 4),
                (CLASS_FIXED_POINT, 0x08, 8),
                (CLASS_FIXED_POINT, 0x00, 8),
                (CLASS_FLOATING_POINT, 0x00, 2),
                (CLASS_FLOATING_POINT, 0x00, 4),
                (CLASS_FLOATING_POINT, 0x00, 8),
            ] {
                let dt = decode(&datatype(class, order | signed, size)).unwrap();
                assert!(!dt.is_packed());
                let bits = dt.element_bits(&bytes).unwrap();
                let via_bits = match dt.nc_type {
                    NcType::Float => f64::from(f32::from_bits(bits as u32)),
                    NcType::Float16 => half_to_f64(bits as u16),
                    NcType::Double => f64::from_bits(bits),
                    _ if dt.signed => bits as i64 as f64,
                    _ => bits as f64,
                };
                assert_eq!(
                    dt.read_element_f64(&bytes).map(f64::to_bits),
                    Some(via_bits.to_bits()),
                    "{:?} order {order}",
                    dt.nc_type
                );
            }
        }
    }

    /// A 64-bit container at full precision needs no mask, and a precision of
    /// 64 must not overflow the shift that builds one.
    #[test]
    fn full_width_int64_round_trips() {
        let dt = decode(&datatype(CLASS_FIXED_POINT, 0x08, 8)).unwrap();
        assert_eq!(dt.read_element_f64(&(-5i64).to_le_bytes()), Some(-5.0));
    }

    /// Offset + precision past the container, or a zero precision, is a
    /// malformed message, as libhdf5 also treats it; so is a message cut off
    /// before its properties.
    #[test]
    fn rejects_bits_outside_the_container() {
        for (offset, precision) in [(0u16, 0u16), (4, 29), (32, 1)] {
            assert!(
                matches!(
                    decode(&fixed_point(0x08, 4, offset, precision)).unwrap_err(),
                    FieldglassError::Parse(_)
                ),
                "offset {offset} precision {precision}"
            );
        }
        let whole = datatype(CLASS_FIXED_POINT, 0x08, 4);
        assert!(matches!(
            decode(&whole[..8]).unwrap_err(),
            FieldglassError::Parse(_)
        ));
        let float = datatype(CLASS_FLOATING_POINT, 0, 4);
        assert!(matches!(
            decode(&float[..12]).unwrap_err(),
            FieldglassError::Parse(_)
        ));
    }

    /// Any departure from the IEEE layout is refused rather than read as IEEE,
    /// and the refusal says what the float is in words (#1855).
    #[test]
    fn refuses_non_ieee_float_layouts() {
        let base = datatype(CLASS_FLOATING_POINT, 0, 4);
        // (what, byte index, new value); byte 1 is the bit field's low byte,
        // 0x20 = implied normalization.
        let variants = [
            (
                "precision 24",
                10,
                24,
                "a float of 24 bits in a 32-bit element",
            ),
            (
                "offset 8",
                8,
                8,
                "a 32-bit float, with its sign, exponent and mantissa in other places",
            ),
            (
                "bias 63",
                16,
                63,
                "a 32-bit float, with an exponent of 8 bits, a mantissa of 23 bits and \
                 exponent bias 63",
            ),
            (
                "exponent size 7",
                13,
                7,
                "a 32-bit float, with an exponent of 7 bits, a mantissa of 23 bits and \
                 exponent bias 127",
            ),
            (
                "bit 6 in a version-1 message",
                1,
                0x20 | 0x41,
                "a 32-bit float, with bit 6 of its byte order set before version 3 defined it",
            ),
            (
                "no normalization",
                1,
                0x00,
                "a 32-bit float, with an unnormalized mantissa",
            ),
        ];
        for (what, index, value, words) in variants {
            let mut body = base.clone();
            body[index] = value;
            match decode(&body).unwrap_err() {
                FieldglassError::UnsupportedSection(text) => assert_eq!(
                    text,
                    format!("HDF5 floating-point datatype with a non-IEEE layout: {words}"),
                    "{what}"
                ),
                other => panic!("{what}: {other}"),
            }
        }
        // VAX order is bits 6 and 0 together, from version 3.
        let mut vax = base.clone();
        vax[0] = 0x31;
        vax[1] = 0x20 | 0x41;
        match decode(&vax).unwrap_err() {
            FieldglassError::UnsupportedSection(text) => assert_eq!(
                text,
                "HDF5 floating-point datatype with a non-IEEE layout: a 32-bit float, in VAX \
                 byte order"
            ),
            other => panic!("VAX order: {other}"),
        }
        // Padding flags alone do not change how an IEEE element reads.
        let mut padded = base.clone();
        padded[1] |= 0x0e;
        assert!(decode(&padded).is_ok());
    }

    #[test]
    fn decodes_signed_little_endian_int() {
        let dt = decode(&datatype(CLASS_FIXED_POINT, 0x08, 4)).unwrap();
        assert_eq!(dt.class, DatatypeClass::FixedPoint);
        assert_eq!(dt.size, 4);
        assert!(dt.signed);
        assert_eq!(dt.byte_order, Some(ByteOrder::LittleEndian));
        assert_eq!(dt.nc_type, NcType::Int);
    }

    #[test]
    fn decodes_big_endian_signed_int() {
        // bit 0 set ⇒ big-endian; bit 3 set ⇒ signed.
        let dt = decode(&datatype(CLASS_FIXED_POINT, 0x09, 4)).unwrap();
        assert_eq!(dt.byte_order, Some(ByteOrder::BigEndian));
        assert_eq!(dt.nc_type, NcType::Int);
    }

    #[test]
    fn decodes_unsigned_byte() {
        let dt = decode(&datatype(CLASS_FIXED_POINT, 0x00, 1)).unwrap();
        assert!(!dt.signed);
        assert_eq!(dt.nc_type, NcType::UByte);
    }

    /// An IEEE half (NumPy's `f2`) is [`NcType::Float16`] and reads as the
    /// value it holds, in either byte order, through every reader: a dataset
    /// element, its element bits, and the classic bytes an attribute is
    /// rendered from.
    #[test]
    fn a_half_reads_as_the_value_it_holds() {
        for (order, one, tiny, neg_inf) in [
            (0x00, [0x00, 0x3c], [0x01, 0x00], [0x00, 0xfc]),
            (0x01, [0x3c, 0x00], [0x00, 0x01], [0xfc, 0x00]),
        ] {
            let dt = decode(&datatype(CLASS_FLOATING_POINT, order, 2)).unwrap();
            assert_eq!(
                (dt.nc_type, dt.size, dt.bit_precision),
                (NcType::Float16, 2, 16)
            );
            assert!(!dt.is_packed());
            assert_eq!(dt.read_element_f64(&one), Some(1.0));
            assert_eq!(dt.read_element_f64(&tiny), Some(2f64.powi(-24)));
            assert_eq!(dt.read_element_f64(&neg_inf), Some(f64::NEG_INFINITY));
            assert_eq!(dt.element_bits(&one), Some(0x3c00));
            let raw = [one, tiny].concat();
            assert_eq!(dt.to_classic_bytes(&raw).unwrap(), [0x3c, 0x00, 0x00, 0x01]);
            assert_eq!(dt.to_classic_bytes(&raw[..3]), None);
        }
    }

    /// A 16-bit float of another layout, such as bfloat16 (8-bit exponent,
    /// 7-bit mantissa, bias 127), is refused in words, not read as a half.
    #[test]
    fn a_16_bit_float_that_is_not_a_half_is_refused() {
        let mut body = datatype(CLASS_FLOATING_POINT, 0, 2);
        body[12..16].copy_from_slice(&[7, 8, 0, 7]);
        body[16..20].copy_from_slice(&127u32.to_le_bytes());
        match decode(&body).unwrap_err() {
            FieldglassError::UnsupportedSection(text) => assert_eq!(
                text,
                "HDF5 floating-point datatype with a non-IEEE layout: a 16-bit float, with an \
                 exponent of 8 bits, a mantissa of 7 bits and exponent bias 127"
            ),
            other => panic!("{other}"),
        }
        assert_eq!(
            unsupported_cause(&body),
            Some(LeftOutCause::unsupported_dtype("non-IEEE floating-point"))
        );
    }

    #[test]
    fn decodes_float_and_double() {
        assert_eq!(
            decode(&datatype(CLASS_FLOATING_POINT, 0x00, 4))
                .unwrap()
                .nc_type,
            NcType::Float
        );
        assert_eq!(
            decode(&datatype(CLASS_FLOATING_POINT, 0x00, 8))
                .unwrap()
                .nc_type,
            NcType::Double
        );
    }

    #[test]
    fn decodes_fixed_length_string() {
        let dt = decode(&datatype(CLASS_STRING, 0x00, 8)).unwrap();
        assert_eq!(dt.class, DatatypeClass::FixedLengthString);
        assert_eq!(dt.size, 8);
        assert_eq!(dt.byte_order, None);
        assert_eq!(dt.nc_type, NcType::Char);
    }

    #[test]
    fn reads_element_honoring_byte_order() {
        // Same 32-bit int, little- vs big-endian.
        let le = decode(&datatype(CLASS_FIXED_POINT, 0x08, 4)).unwrap();
        assert_eq!(le.read_element_f64(&[0x2A, 0, 0, 0]), Some(42.0));
        let be = decode(&datatype(CLASS_FIXED_POINT, 0x09, 4)).unwrap();
        assert_eq!(be.read_element_f64(&[0, 0, 0, 0x2A]), Some(42.0));
    }

    #[test]
    fn reads_float_and_rejects_short_or_string() {
        let f = decode(&datatype(CLASS_FLOATING_POINT, 0x00, 4)).unwrap();
        assert_eq!(f.read_element_f64(&1.5f32.to_le_bytes()), Some(1.5));
        // Too few bytes → None rather than panic.
        assert_eq!(f.read_element_f64(&[0, 0]), None);
        // Strings hold text, not a number.
        let s = decode(&datatype(CLASS_STRING, 0x00, 8)).unwrap();
        assert_eq!(s.read_element_f64(b"degC\0\0\0\0"), None);
    }

    /// `size` and `nc_type` are two spellings of one width, and `decode`
    /// derives the second from the first — but the struct's fields are public,
    /// so nothing in the type system makes them agree. The read is bounded by
    /// the width it actually uses, so a disagreement is a `None`, not a panic
    /// on a four-byte read into a two-byte slice.
    #[test]
    fn a_size_that_disagrees_with_the_type_yields_none_not_a_panic() {
        let mismatched = Datatype {
            class: DatatypeClass::FixedPoint,
            size: 2,
            signed: true,
            byte_order: Some(ByteOrder::LittleEndian),
            nc_type: NcType::Int, // four bytes wide, unlike `size`
            bit_offset: 0,
            bit_precision: 32,
            variable_length: false,
            first_element_only: false,
        };
        assert_eq!(mismatched.read_element_f64(&[0x2A, 0]), None);
        // Given the bytes `nc_type` asks for, it reads them.
        assert_eq!(mismatched.read_element_f64(&[0x2A, 0, 0, 0]), Some(42.0));
    }

    /// A class outside the decoded subset is `UnsupportedSection`, not `Parse`
    /// — the distinction the dimension-scale layer acts on (#550) — and the
    /// message names the class so a user can tell compound from vlen.
    #[test]
    fn rejects_unsupported_class_as_unsupported_not_malformed() {
        for (class, name) in [
            (5u8, "opaque"),
            (6, "compound"),
            (8, "enumeration"),
            (9, "variable-length"),
            (10, "array"),
            (11, "complex"),
        ] {
            let err = decode(&datatype(class, 0x00, 16)).unwrap_err();
            match err {
                FieldglassError::UnsupportedSection(msg) => {
                    assert!(
                        msg.contains(&format!("class {class} ({name})")),
                        "class {class}: {msg:?}"
                    );
                }
                other => panic!("class {class}: expected UnsupportedSection, got {other:?}"),
            }
        }
    }

    /// The format specification (version 4.0) defines classes 0 to 11 in a
    /// four-bit field. 12 to 15 name no datatype, so the message is damaged,
    /// not a valid type this reader leaves alone (#1061). Class 11, complex
    /// (HDF5 2.0), is valid and not read here.
    #[test]
    fn rejects_a_reserved_class_as_malformed() {
        for class in 12u8..=15 {
            let err = decode(&datatype(class, 0x00, 4)).unwrap_err();
            assert!(
                matches!(&err, FieldglassError::Parse(m) if m.contains(&format!("class {class}"))),
                "class {class}: {err:?}"
            );
            assert_eq!(unsupported_cause(&datatype(class, 0x00, 4)), None);
        }
    }

    /// A numeric class of a width with no `NcType` (a 16-bit half float, a
    /// 3-byte integer) is likewise not-implemented rather than malformed.
    #[test]
    fn rejects_unsupported_numeric_widths_as_unsupported() {
        assert!(matches!(
            decode(&datatype(CLASS_FLOATING_POINT, 0x00, 1)).unwrap_err(),
            FieldglassError::UnsupportedSection(_)
        ));
        assert!(matches!(
            decode(&datatype(CLASS_FIXED_POINT, 0x08, 3)).unwrap_err(),
            FieldglassError::UnsupportedSection(_)
        ));
    }

    /// Each refusal is named as a code: the width or the class, and a
    /// variable-length string as text (#1129). A type that decodes has none.
    #[test]
    fn an_unsupported_datatype_is_named_as_a_code() {
        let dtype = |d: &str| Some(LeftOutCause::unsupported_dtype(d));
        assert_eq!(
            unsupported_cause(&datatype(CLASS_FLOATING_POINT, 0x00, 1)),
            dtype("8-bit floating-point")
        );
        assert_eq!(
            unsupported_cause(&datatype(CLASS_FIXED_POINT, 0x08, 3)),
            dtype("24-bit fixed-point")
        );
        assert_eq!(
            unsupported_cause(&datatype(8, 0x00, 4)),
            dtype("enumeration")
        );
        // A vlen string (type nibble 1) over a one-byte string base type.
        let mut vlen_string = datatype(CLASS_VARIABLE_LENGTH, 0x01, 16);
        vlen_string.extend_from_slice(&datatype(CLASS_STRING, 0x00, 1));
        assert_eq!(unsupported_cause(&vlen_string), Some(LeftOutCause::Text));
        let mut vlen_sequence = datatype(CLASS_VARIABLE_LENGTH, 0x00, 16);
        vlen_sequence.extend_from_slice(&datatype(CLASS_FIXED_POINT, 0x08, 4));
        assert_eq!(unsupported_cause(&vlen_sequence), dtype("variable-length"));
        assert_eq!(
            unsupported_cause(&datatype(CLASS_FLOATING_POINT, 0x00, 4)),
            None
        );
    }

    /// Bytes of a datatype message body to set, as `(index, value)`.
    type Edits = &'static [(usize, u8)];

    /// A floating-point message whose fields break the format's own rules is
    /// damage, not a layout this build declines (#2399): a value the format
    /// reserves, or a sign, exponent or mantissa field that is empty, lies
    /// outside the element or overlaps another. libhdf5 2.0.0 refuses each
    /// of these when it decodes the message (`H5O__dtype_decode_helper`).
    #[test]
    fn a_float_layout_the_format_rules_out_is_damage() {
        let base = datatype(CLASS_FLOATING_POINT, 0, 4);
        let cases: [(&str, Edits, &str); 17] = [
            (
                "normalization 3",
                &[(1, 0x30)],
                "mantissa normalization 3 is reserved",
            ),
            (
                "bit 6 without bit 0, version 3",
                &[(0, 0x31), (1, 0x60)],
                "byte-order bit 6 is set without bit 0, a combination the format reserves",
            ),
            (
                "sign past the element",
                &[(2, 32)],
                "the sign bit at 32 is outside a 32-bit element",
            ),
            (
                "an element of no bytes",
                &[(4, 0)],
                "the sign bit at 31 is outside a 0-bit element",
            ),
            (
                "an f32 layout in one byte",
                &[(4, 1)],
                "the sign bit at 31 is outside a 8-bit element",
            ),
            ("no exponent", &[(13, 0)], "the exponent has no bits"),
            (
                "exponent past the element",
                &[(12, 32)],
                "an exponent of 8 bits at bit 32 does not fit a 32-bit element",
            ),
            (
                "exponent running off the element",
                &[(13, 10)],
                "an exponent of 10 bits at bit 23 does not fit a 32-bit element",
            ),
            ("no mantissa", &[(15, 0)], "the mantissa has no bits"),
            (
                "mantissa past the element",
                &[(14, 40)],
                "a mantissa of 23 bits at bit 40 does not fit a 32-bit element",
            ),
            (
                "mantissa running off the element",
                &[(14, 10)],
                "a mantissa of 23 bits at bit 10 does not fit a 32-bit element",
            ),
            (
                "sign inside the exponent",
                &[(2, 23)],
                "the sign bit at 23 is inside the exponent (bits 23 to 30)",
            ),
            (
                "sign inside the mantissa",
                &[(2, 0)],
                "the sign bit at 0 is inside the mantissa (bits 0 to 22)",
            ),
            (
                "exponent over the mantissa",
                &[(12, 22)],
                "the exponent (bits 22 to 29) and the mantissa (bits 0 to 22) overlap",
            ),
            (
                "mantissa over the exponent",
                &[(15, 24)],
                "the exponent (bits 23 to 30) and the mantissa (bits 0 to 23) overlap",
            ),
            (
                "mantissa above the exponent, on its top bit",
                &[(12, 0), (14, 7)],
                "the exponent (bits 0 to 7) and the mantissa (bits 7 to 29) overlap",
            ),
            (
                "mantissa over the sign",
                &[(14, 9)],
                "the sign bit at 31 is inside the mantissa (bits 9 to 31)",
            ),
        ];
        for (what, edits, message) in cases {
            let mut body = base.clone();
            for &(at, value) in edits {
                body[at] = value;
            }
            let err = decode(&body).unwrap_err();
            assert!(
                matches!(&err, FieldglassError::Parse(m)
                    if m == &format!("floating-point datatype: {message}")),
                "{what}: {err:?}"
            );
            assert_eq!(unsupported_cause(&body), None, "{what}");
            // Nothing the format rules out is read past (#2413).
            assert_eq!(
                decode_repairing(&body).unwrap_err().to_string(),
                err.to_string(),
                "{what}"
            );
        }
        // A wide element is held to the same rules: an f64 sign at 64.
        let mut body = datatype(CLASS_FLOATING_POINT, 0, 8);
        body[2] = 64;
        assert!(matches!(decode(&body), Err(FieldglassError::Parse(_))));
    }

    /// A floating-point message whose fields keep to the format's rules is a
    /// valid type, and one other than IEEE binary16/32/64 is declined, not
    /// called damaged (#2399). libhdf5 2.0.0 decodes every one of these.
    #[test]
    fn a_float_layout_inside_its_element_is_valid_and_not_read() {
        let base = datatype(CLASS_FLOATING_POINT, 0, 4);
        let cases: [(&str, Edits); 13] = [
            (
                "an 8-bit float",
                &[(4, 1), (10, 8), (2, 7), (12, 3), (13, 4), (15, 3)],
            ),
            ("an f32 layout in 5 bytes", &[(4, 5)]),
            ("an f32 layout in 258 bytes", &[(4, 2), (5, 1)]),
            ("precision 24", &[(10, 24)]),
            // The format puts the value "within the datatype", and libhdf5
            // does not check these two; see NOTICE.md.
            ("precision past the element", &[(10, 40)]),
            ("offset past the element", &[(9, 1)]),
            ("an exponent of 1 bit", &[(13, 1)]),
            ("a mantissa of 1 bit", &[(15, 1)]),
            ("another bias", &[(16, 63)]),
            ("no normalization", &[(1, 0x00)]),
            // VAX order is bits 6 and 0 together, from version 3.
            ("VAX order, version 3", &[(0, 0x31), (1, 0x61)]),
            // Before version 3, bit 6 was not a byte-order bit, and libhdf5
            // ignores it there.
            ("bit 6 without bit 0, version 1", &[(1, 0x60)]),
            ("bit 6 without bit 0, version 2", &[(0, 0x21), (1, 0x60)]),
        ];
        for (what, edits) in cases {
            let mut body = base.clone();
            for &(at, value) in edits {
                body[at] = value;
            }
            let err = decode(&body).unwrap_err();
            assert!(
                matches!(err, FieldglassError::UnsupportedSection(_)),
                "{what}: {err:?}"
            );
            assert!(
                matches!(
                    unsupported_cause(&body),
                    Some(LeftOutCause::UnsupportedDtype { .. })
                ),
                "{what}"
            );
        }
        // The bits the format reserves as zero (7, and 16 to 23) are not
        // checked, as libhdf5 does not: an IEEE f32 with them set still reads.
        let mut body = base.clone();
        body[1] |= 0x80;
        body[3] = 0xff;
        assert_eq!(decode(&body).unwrap().nc_type, NcType::Float);
    }

    /// A float whose bit offset and precision run past its element is read
    /// through its sign, exponent and mantissa locations, at offset 0 with
    /// the element's width, and says what it read past (#2413). The strict
    /// [`decode`] still declines it. h5py 3.16.0 (libhdf5 2.0.0) reads each
    /// of these to the IEEE value; NOTICE.md has the cases.
    #[test]
    fn a_float_whose_bits_run_past_its_element_reads_through_its_fields() {
        for (size, edits, stated) in [
            (4, &[(10, 40u16)][..], (0u16, 40u16)),
            (4, &[(8, 1)], (1, 32)),
            (4, &[(8, 200)], (200, 32)),
            (4, &[(8, 65535), (10, 65535)], (65535, 65535)),
            (4, &[(8, 16), (10, 24)], (16, 24)),
            (8, &[(8, 1)], (1, 64)),
            (2, &[(10, 17)], (0, 17)),
        ] {
            let mut body = datatype(CLASS_FLOATING_POINT, 0, size);
            for &(at, value) in edits {
                body[at..at + 2].copy_from_slice(&value.to_le_bytes());
            }
            let (dt, repairs) = decode_repairing(&body).expect("read past");
            assert_eq!(
                dt,
                decode(&datatype(CLASS_FLOATING_POINT, 0, size)).unwrap(),
                "{size} {stated:?}"
            );
            assert_eq!(
                repairs,
                FloatRepairs {
                    bits_past: Some(stated),
                    stray_bit_6: None
                },
                "{size} {stated:?}"
            );
            assert!(
                matches!(decode(&body), Err(FieldglassError::UnsupportedSection(_))),
                "{size} {stated:?}"
            );
        }
        // On the edge, offset + precision equal to the width, the two fields
        // are inside the element and the float is not IEEE: not read past.
        let mut body = datatype(CLASS_FLOATING_POINT, 0, 4);
        body[8] = 8;
        body[10] = 24;
        assert_eq!(
            decode_repairing(&body).unwrap_err().to_string(),
            decode(&body).unwrap_err().to_string()
        );
        // An IEEE float reads as written, with nothing read past.
        let ieee = datatype(CLASS_FLOATING_POINT, 0, 4);
        assert_eq!(
            decode_repairing(&ieee).unwrap(),
            (decode(&ieee).unwrap(), FloatRepairs::default())
        );
    }

    /// Byte-order bit 6 before datatype message version 3 is ignored, as
    /// libhdf5 2.0.0 ignores it, and the order is bit 0's (#2413). From
    /// version 3, bit 6 with bit 0 is VAX order, declined, and bit 6 alone is
    /// damage. Versions 1 and 2 both come before it: the version-2 case is
    /// what tells `version >= 3` from `version >= 2` (batch-6 review).
    #[test]
    fn byte_order_bit_6_before_version_3_is_ignored() {
        for (version, bits, order) in [
            (1u8, 0x60u8, ByteOrder::LittleEndian),
            (2, 0x60, ByteOrder::LittleEndian),
            (1, 0x61, ByteOrder::BigEndian),
            (2, 0x61, ByteOrder::BigEndian),
        ] {
            let mut body = datatype(CLASS_FLOATING_POINT, 0, 4);
            body[0] = (version << 4) | CLASS_FLOATING_POINT;
            body[1] = bits;
            let (dt, repairs) =
                decode_repairing(&body).unwrap_or_else(|e| panic!("{version} {bits:#x}: {e}"));
            assert_eq!(dt.byte_order, Some(order), "{version} {bits:#x}");
            assert_eq!(dt.nc_type, NcType::Float, "{version} {bits:#x}");
            assert_eq!(
                repairs,
                FloatRepairs {
                    bits_past: None,
                    stray_bit_6: Some(version)
                },
                "{version} {bits:#x}"
            );
            assert!(
                matches!(decode(&body), Err(FieldglassError::UnsupportedSection(_))),
                "{version} {bits:#x}"
            );
        }
        let mut v3 = datatype(CLASS_FLOATING_POINT, 0, 4);
        v3[0] = 0x31;
        v3[1] = 0x60;
        assert!(matches!(
            decode_repairing(&v3),
            Err(FieldglassError::Parse(_))
        ));
        v3[1] = 0x61;
        assert_eq!(
            decode_repairing(&v3).unwrap_err().to_string(),
            "unsupported: HDF5 floating-point datatype with a non-IEEE layout: a 32-bit \
             float, in VAX byte order"
        );
        // Both faults in one message are both read past.
        let mut both = datatype(CLASS_FLOATING_POINT, 0, 4);
        both[1] = 0x60;
        both[10] = 40;
        assert_eq!(
            decode_repairing(&both).unwrap().1,
            FloatRepairs {
                bits_past: Some((0, 40)),
                stray_bit_6: Some(1)
            }
        );
    }

    /// A float read past a fault that is also non-IEEE in another way is
    /// declined by [`decode_repairing`] in [`decode`]'s words, which describe
    /// the message as written, so `unsupported_cause` names it.
    #[test]
    fn a_float_non_ieee_past_its_repair_is_declined_as_written() {
        let mut body = datatype(CLASS_FLOATING_POINT, 0, 4);
        body[8] = 200;
        body[16] = 100;
        let err = decode_repairing(&body).unwrap_err();
        assert_eq!(err.to_string(), decode(&body).unwrap_err().to_string());
        assert!(matches!(err, FieldglassError::UnsupportedSection(_)));
        let mut body = datatype(CLASS_FLOATING_POINT, 0, 4);
        body[1] = 0x40;
        body[16] = 100;
        assert_eq!(
            decode_repairing(&body).unwrap_err().to_string(),
            decode(&body).unwrap_err().to_string()
        );
        // A precision of 0 does not run past the element: declined, as
        // before.
        let mut body = datatype(CLASS_FLOATING_POINT, 0, 4);
        body[10] = 0;
        assert!(matches!(
            decode_repairing(&body),
            Err(FieldglassError::UnsupportedSection(_))
        ));
    }

    /// A fixed-point element too small for its bits is damage whatever its
    /// size, and checked before the size is: a zero-byte or 3-byte element
    /// holding 32 bits is malformed, where a 3-byte element holding 16 is a
    /// valid width this build does not read (#2399).
    #[test]
    fn a_fixed_point_element_too_small_for_its_bits_is_damage() {
        for (size, precision, width) in [(0u32, 16u16, 0u32), (3, 32, 24), (1, 16, 8)] {
            let err = decode(&fixed_point(0x08, size, 0, precision)).unwrap_err();
            assert!(
                matches!(&err, FieldglassError::Parse(m) if m == &format!(
                    "fixed-point datatype: {precision} bits at offset 0 do not fit a \
                     {width}-bit element"
                )),
                "{size} {precision}: {err:?}"
            );
        }
        for (size, precision) in [(3u32, 16u16), (5, 16), (258, 16)] {
            let body = fixed_point(0x08, size, 0, precision);
            assert!(
                matches!(decode(&body), Err(FieldglassError::UnsupportedSection(_))),
                "{size} {precision}"
            );
            assert!(matches!(
                unsupported_cause(&body),
                Some(LeftOutCause::UnsupportedDtype { .. })
            ));
        }
    }

    #[test]
    fn rejects_truncated_body() {
        let err = decode(&[0x10, 0x00, 0x00]).unwrap_err();
        assert!(matches!(err, FieldglassError::Parse(_)));
    }

    /// Build a structural datatype head: class+version byte, 3-byte bit field,
    /// 4-byte size, then any class-specific tail.
    fn structural(class: u8, bit_field: u32, size: u32, tail: &[u8]) -> Vec<u8> {
        let mut v = vec![(1 << 4) | class];
        v.extend_from_slice(&bit_field.to_le_bytes()[..3]);
        v.extend_from_slice(&size.to_le_bytes());
        v.extend_from_slice(tail);
        v
    }

    #[test]
    fn decodes_object_reference() {
        let r = decode_reference(&structural(CLASS_REFERENCE, 0x00, 8, &[])).unwrap();
        assert_eq!(r.kind, ReferenceKind::Object);
        assert_eq!(r.size, 8);
    }

    #[test]
    fn rejects_region_reference_as_unsupported_kind() {
        let r = decode_reference(&structural(CLASS_REFERENCE, 0x01, 8, &[])).unwrap();
        assert_eq!(r.kind, ReferenceKind::DatasetRegion);
    }

    /// The revised references of HDF5 1.12 are valid and not read; a type
    /// past them is not a reference type at all (#1061).
    #[test]
    fn a_revised_reference_is_unsupported_and_an_undefined_one_is_corrupt() {
        for kind in 2..=4 {
            let err = decode_reference(&structural(CLASS_REFERENCE, kind, 8, &[])).unwrap_err();
            assert!(
                matches!(err, FieldglassError::UnsupportedSection(_)),
                "type {kind}: {err:?}"
            );
        }
        let err = decode_reference(&structural(CLASS_REFERENCE, 5, 8, &[])).unwrap_err();
        assert!(
            matches!(&err, FieldglassError::Parse(m)
                if m == "HDF5 reference type 5 is not one the format defines (0 to 4)"),
            "{err:?}"
        );
    }

    #[test]
    fn decodes_vlen_sequence_of_object_references() {
        // vlen sequence (type 0) whose base is an 8-byte object reference.
        let base = structural(CLASS_REFERENCE, 0x00, 8, &[]);
        let dt = decode_vlen(&structural(CLASS_VARIABLE_LENGTH, 0x00, 16, &base)).unwrap();
        assert!(dt.is_sequence);
        assert_eq!(
            dt.base,
            VlenBase::Reference(ReferenceDatatype {
                kind: ReferenceKind::Object,
                size: 8,
            })
        );
    }

    #[test]
    fn vlen_string_is_not_a_sequence() {
        // A vlen string (type 1) with a fixed-point base — not what DIMENSION_LIST
        // is, but the decoder should still classify it without error.
        let base = structural(CLASS_FIXED_POINT, 0x08, 1, &[]);
        let dt = decode_vlen(&structural(CLASS_VARIABLE_LENGTH, 0x01, 16, &base)).unwrap();
        assert!(!dt.is_sequence);
        assert_eq!(dt.base, VlenBase::Other(CLASS_FIXED_POINT));
    }

    /// A version 3 datatype message, which names compound members and
    /// enum values without padding.
    fn typed(class: u8, bit_field: u32, size: u32, tail: &[u8]) -> Vec<u8> {
        let mut v = structural(class, bit_field, size, tail);
        v[0] = (3 << 4) | class;
        v
    }

    fn int() -> Vec<u8> {
        structural(CLASS_FIXED_POINT, 0, 4, &[0, 0, 32, 0])
    }

    /// A compound of one member, `m` at offset 0, of type `member`.
    fn compound(member: &[u8]) -> Vec<u8> {
        let mut tail = b"m\0\0".to_vec();
        tail.extend_from_slice(member);
        typed(6, 1, 8, &tail)
    }

    fn vlen(base: &[u8]) -> Vec<u8> {
        structural(CLASS_VARIABLE_LENGTH, 0, 16, base)
    }

    /// netCDF-C reads a dataset of each class but time, bit field,
    /// reference, array and complex, and a part of one that is a number, a
    /// string or a user-defined type committed in the file (#2491). The
    /// fixtures `netcdf4_unlimited_left_out_variable.nc` and
    /// `netcdf4_unlimited_left_out_unread_list.nc` check the cases against
    /// netCDF-C itself.
    #[test]
    fn netcdf_c_reads_the_types_it_resolves() {
        let none = HashSet::new();
        let reads = |body: &[u8]| netcdf_c_reads(body, &none);
        let float = structural(CLASS_FLOATING_POINT, 0, 4, &[0; 12]);
        let string = structural(CLASS_STRING, 0, 1, &[]);
        let opaque = structural(5, 8, 4, b"tag\0\0\0\0\0");
        let mut enum_tail = structural(CLASS_FIXED_POINT, 0, 1, &[0, 0, 8, 0]);
        enum_tail.extend_from_slice(b"a\0\x00");
        let enumeration = typed(8, 1, 1, &enum_tail);
        let reference = structural(CLASS_REFERENCE, 0, 8, &[]);
        let bit_field = structural(4, 0, 1, &[0; 4]);
        let mut array_tail = vec![1, 2, 0, 0, 0];
        array_tail.extend_from_slice(&int());
        let array = typed(10, 0, 8, &array_tail);
        for (name, body, read) in [
            ("int", int(), true),
            ("float", float.clone(), true),
            ("time", structural(2, 0, 4, &[0; 2]), false),
            ("string", string.clone(), true),
            ("bit field", bit_field.clone(), false),
            ("opaque", opaque.clone(), true),
            ("enum", enumeration.clone(), true),
            ("reference", reference.clone(), false),
            ("array", array.clone(), false),
            ("complex", structural(11, 0, 8, &[]), false),
            ("flat compound", compound(&int()), true),
            ("compound of an array", compound(&array), true),
            ("compound of a vlen string", compound(&vlen_str()), true),
            ("compound of a reference", compound(&reference), false),
            ("compound of a bit field", compound(&bit_field), false),
            ("compound of a compound", compound(&compound(&int())), false),
            ("compound of an enum", compound(&enumeration), false),
            ("compound of an opaque", compound(&opaque), false),
            ("compound of a vlen", compound(&vlen(&int())), false),
            ("vlen of an int", vlen(&int()), true),
            ("vlen of a string", vlen(&string), true),
            ("vlen of a reference", vlen(&reference), false),
            ("vlen of a bit field", vlen(&bit_field), false),
            ("vlen of an array", vlen(&array), false),
            ("vlen of a compound", vlen(&compound(&int())), false),
            ("vlen of an enum", vlen(&enumeration), false),
            ("vlen of a vlen", vlen(&vlen(&int())), false),
            ("vlen cut short", vlen(&[]), false),
            (
                "newer version",
                vec![(6 << 4) | 6, 0, 0, 0, 4, 0, 0, 0],
                false,
            ),
        ] {
            assert_eq!(reads(&body), read, "{name}");
        }

        // A part that is a committed type is read; the set holds each one in
        // its native form, as netCDF-C compares them (`H5Tequal` on the
        // native types). Bytes after it, its version and its padding do not
        // change that.
        let pair = compound(&int());
        let mut stored = pair.clone();
        stored.extend_from_slice(&[0xaa; 4]);
        let form = |body: &[u8]| committed_type(body).expect("read");
        // A version 1 member of no shape is a member of its type; one with
        // a shape is an array of that shape.
        let version_1 = |rank: u8| {
            let mut tail = b"m\0\0\0\0\0\0\0\0\0\0\0".to_vec();
            let mut shape = [0u8; 28];
            shape[0] = rank;
            shape[12] = 2;
            tail.extend_from_slice(&shape);
            tail.extend_from_slice(&int());
            structural(6, 1, 8, &tail)
        };
        let mut array_tail = vec![1, 2, 0, 0, 0];
        array_tail.extend_from_slice(&int());
        let array = typed(10, 0, 8, &array_tail);
        assert_eq!(form(&version_1(0)), form(&pair));
        assert_eq!(form(&version_1(1)), form(&compound(&array)));
        assert_ne!(form(&version_1(1)), form(&pair));
        // Byte order goes, and a precision keeps its native size.
        let big = structural(CLASS_FIXED_POINT, 0x01, 4, &[0, 0, 32, 0]);
        let int24 = structural(CLASS_FIXED_POINT, 0, 3, &[0, 0, 24, 0]);
        let int64 = structural(CLASS_FIXED_POINT, 0, 8, &[0, 0, 64, 0]);
        let unsigned = structural(CLASS_FIXED_POINT, 0, 4, &[0, 0, 32, 0]);
        let signed = structural(CLASS_FIXED_POINT, 0x08, 4, &[0, 0, 32, 0]);
        assert_eq!(form(&compound(&big)), form(&pair));
        assert_eq!(form(&compound(&int24)), form(&pair));
        assert_ne!(form(&compound(&int64)), form(&pair));
        assert_ne!(form(&compound(&signed)), form(&compound(&unsigned)));
        let float_be = structural(CLASS_FLOATING_POINT, 0x01, 4, &[0; 12]);
        assert_eq!(form(&compound(&float_be)), form(&compound(&float)));
        // Member offsets and the compound's size go; the members' order
        // stays, as the native compound lays them out again in it.
        let two = |size: u32, first: &[u8], second: &[u8]| {
            let mut tail = first.to_vec();
            tail.extend_from_slice(&int());
            tail.extend_from_slice(second);
            tail.extend_from_slice(&int());
            typed(6, 2, size, &tail)
        };
        let ab = form(&two(8, b"a\0\0", b"b\0\x04"));
        assert_eq!(ab, form(&two(8, b"a\0\x04", b"b\0\0")));
        assert_eq!(ab, form(&two(12, b"a\0\0", b"b\0\x08")));
        assert_ne!(ab, form(&two(8, b"b\0\x04", b"a\0\0")));
        // An enum's members are sorted by name, and its values compared as
        // numbers.
        let flags = |base: &[u8], members: &[(&[u8], &[u8])]| {
            let mut tail = base.to_vec();
            for (name, _) in members {
                tail.extend_from_slice(name);
                tail.push(0);
            }
            for (_, value) in members {
                tail.extend_from_slice(value);
            }
            typed(8, members.len() as u32, base[4] as u32, &tail)
        };
        let short = structural(CLASS_FIXED_POINT, 0, 2, &[0, 0, 16, 0]);
        let short_be = structural(CLASS_FIXED_POINT, 0x01, 2, &[0, 0, 16, 0]);
        let on_off = form(&flags(&short, &[(b"off", &[0, 0]), (b"on", &[1, 0])]));
        assert_eq!(
            on_off,
            form(&flags(&short, &[(b"on", &[1, 0]), (b"off", &[0, 0])]))
        );
        assert_eq!(
            on_off,
            form(&flags(&short_be, &[(b"off", &[0, 0]), (b"on", &[0, 1])]))
        );
        assert_ne!(
            on_off,
            form(&flags(&short, &[(b"off", &[1, 0]), (b"on", &[0, 0])]))
        );
        // An opaque's tag is cut at its NUL, whatever its padding.
        assert_eq!(
            form(&compound(&opaque)),
            form(&compound(&structural(
                5,
                16,
                4,
                b"tag\0\0\0\0\0\0\0\0\0\0\0\0\0"
            )))
        );
        assert_ne!(
            form(&compound(&opaque)),
            form(&compound(&structural(5, 8, 4, b"gat\0\0\0\0\0")))
        );
        // A float's native size: half precision for 2 bytes or fewer, and
        // `long double` for more than 8.
        let float_of = |size: u32| structural(CLASS_FLOATING_POINT, 0, size, &[0; 12]);
        assert_ne!(form(&compound(&float_of(2))), form(&compound(&float)));
        assert_eq!(form(&compound(&float_of(1))), form(&compound(&float_of(2))));
        assert_eq!(form(&compound(&float_of(3))), form(&compound(&float)));
        assert_ne!(form(&compound(&float_of(8))), form(&compound(&float)));
        assert_eq!(
            form(&compound(&float_of(10))),
            form(&compound(&float_of(16)))
        );
        // An integer wider than `long long` is one.
        let int128 = structural(CLASS_FIXED_POINT, 0, 16, &[0, 0, 128, 0]);
        assert_eq!(form(&compound(&int128)), form(&compound(&int64)));
        // An enum value is its precision's bits from its offset, signed from
        // the top one: -1 in 24 bits is -1 in 32.
        let int_of = |bits: u32, size: u32, offset: u8, precision: u8| {
            structural(CLASS_FIXED_POINT, bits, size, &[offset, 0, precision, 0])
        };
        let minus_one = |base: &[u8], raw: &[u8]| form(&flags(base, &[(b"m", raw)]));
        assert_eq!(
            minus_one(&int_of(0x08, 3, 0, 24), &[0xff; 3]),
            minus_one(&int_of(0x08, 4, 0, 32), &[0xff; 4])
        );
        assert_ne!(
            minus_one(&int_of(0, 3, 0, 24), &[0xff; 3]),
            minus_one(&int_of(0, 4, 0, 32), &[0xff; 4])
        );
        assert_eq!(
            minus_one(&int_of(0, 2, 8, 8), &[0xaa, 0x01]),
            minus_one(&int_of(0, 1, 0, 8), &[0x01])
        );
        // Padding bits above an unsigned value's precision are not its.
        assert_eq!(
            minus_one(&int_of(0, 2, 0, 8), &[0x01, 0xaa]),
            minus_one(&int_of(0, 1, 0, 8), &[0x01])
        );
        // A base whose bits do not fit its size does not read.
        assert_eq!(
            committed_type(&flags(&int_of(0, 1, 4, 8), &[(b"m", &[1])])),
            None
        );
        let committed: HashSet<Vec<u8>> = [
            committed_type(&stored).unwrap(),
            committed_type(&enumeration).unwrap(),
        ]
        .into();
        assert!(netcdf_c_reads(&vlen(&pair), &committed));
        assert!(netcdf_c_reads(&compound(&enumeration), &committed));
        assert!(netcdf_c_reads(&compound(&pair), &committed));
        // Another compound is not that one.
        assert!(!netcdf_c_reads(&vlen(&compound(&float)), &committed));
        // A committed type netCDF-C reads no type of is never one.
        assert_eq!(committed_type(&reference), None);
        assert_eq!(committed_type(&compound(&reference)), None);

        // Measuring a committed type, which looks no part up, nests only
        // so deep.
        let nested = |levels: usize| (0..levels).fold(int(), |inner, _| compound(&inner));
        assert!(committed_type(&nested(32)).is_some());
        assert_eq!(committed_type(&nested(33)), None);
    }

    fn vlen_str() -> Vec<u8> {
        structural(
            CLASS_VARIABLE_LENGTH,
            1,
            16,
            &structural(CLASS_FIXED_POINT, 0, 1, &[0, 0, 8, 0]),
        )
    }

    #[test]
    fn class_of_reads_low_nibble() {
        assert_eq!(class_of(&[(2 << 4) | CLASS_VARIABLE_LENGTH]).unwrap(), 9);
        assert!(class_of(&[]).is_err());
    }
}
